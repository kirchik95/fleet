//! Independent SSH frames. Older peers only use JSON lines or zlib in Base64.
use super::super::read_line;
use super::{MAX_FRAME, ReadReply, ResponseFrame};
use anyhow::{Context, Result, bail, ensure};
use base64::{Engine, engine::general_purpose::STANDARD};
use lz4_flex::block;
use miniz_oxide::{deflate::compress_to_vec_zlib, inflate::decompress_to_vec_zlib_with_limit};
use std::io::Write;
use tokio::io::{AsyncBufRead, AsyncReadExt};

const PREFIX: &[u8] = b"z1:";
const MIN_BYTES: usize = 2048;
const LARGE_FRAME: usize = 8192;
pub const MAX_TAIL: usize = 256 * 1024;
pub const MIN_BINARY_TAIL: usize = MIN_BYTES;
/// All files of one job. Snapshots wait while such a frame is on the way.
pub const MAX_FILES: usize = 128 * 1024;
/// The files and the JSON line in front of them.
const MAX_FILES_BLOCK: usize = 4 * MAX_FILES;

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Compression {
    Plain,
    Zlib,
    Adaptive,
}

/// One entry per SSH stream. The worker always reads the file again, including
/// after a same-size rewrite. Only identical bytes can reuse compressed data.
#[derive(Default)]
pub struct TailEncoder {
    last: Vec<u8>,
    packed: Vec<u8>,
}

impl TailEncoder {
    pub fn send(&mut self, out: &mut impl Write, seq: u64, data: Vec<u8>) -> Result<()> {
        if self.last != data {
            self.packed = block::compress_prepend_size(&data);
            self.last = data;
        }
        writeln!(out, "t1:{seq}:{}", self.packed.len())?;
        out.write_all(&self.packed)?;
        Ok(())
    }
}

/// One JSON line with the reply and then the contents of the files, without Base64.
pub fn pack_files(reply: &ReadReply, contents: &[u8]) -> Result<Vec<u8>> {
    let mut data = serde_json::to_vec(reply)?;
    data.push(b'\n');
    data.extend_from_slice(contents);
    ensure!(data.len() <= MAX_FILES_BLOCK, "Too much file data");
    Ok(block::compress_prepend_size(&data))
}

pub fn send_files(out: &mut impl Write, seq: u64, packed: &[u8]) -> Result<()> {
    writeln!(out, "f1:{seq}:{}", packed.len())?;
    out.write_all(packed)?;
    Ok(())
}

fn unpack_files(data: &[u8]) -> Result<ReadReply> {
    let end = data
        .iter()
        .position(|b| *b == b'\n')
        .context("Missing file header")?;
    let mut reply = serde_json::from_slice(&data[..end])?;
    match &mut reply {
        ReadReply::Files { base64, .. } => *base64 = STANDARD.encode(&data[end + 1..]),
        _ => bail!("Unexpected reply in a file frame"),
    }
    Ok(reply)
}

/// The caller supplies one complete unframed JSON value, without its newline.
pub fn send(out: &mut impl Write, json: &[u8], codec: Compression) -> Result<()> {
    if codec == Compression::Adaptive && json.len() >= LARGE_FRAME {
        // A byte count lets us send the block directly, including embedded newlines.
        let packed = block::compress_prepend_size(json);
        let mut frame = format!("l1:{}\n", packed.len()).into_bytes();
        if frame.len() + packed.len() <= json.len() {
            frame.extend_from_slice(&packed);
            out.write_all(&frame)?;
            return Ok(());
        }
    } else if codec != Compression::Plain && json.len() >= MIN_BYTES {
        let packed = compress_to_vec_zlib(json, 1);
        let encoded_len = PREFIX.len() + 4 * packed.len().div_ceil(3);
        if encoded_len < json.len() {
            let mut line = Vec::with_capacity(encoded_len + 1);
            line.extend_from_slice(PREFIX);
            line.resize(encoded_len, 0);
            STANDARD.encode_slice(packed, &mut line[PREFIX.len()..])?;
            line.push(b'\n');
            out.write_all(&line)?;
            return Ok(());
        }
    }
    out.write_all(json)?;
    out.write_all(b"\n")?;
    Ok(())
}

#[derive(Debug)]
pub(crate) enum Payload {
    Json(Vec<u8>),
    Reply(ResponseFrame),
}

pub(crate) struct Received {
    pub payload: Payload,
    pub bytes: usize,
    pub saved: usize,
}

fn number(bytes: &[u8]) -> Result<u64> {
    ensure!(
        bytes.len() <= 20 && bytes.iter().all(u8::is_ascii_digit),
        "Invalid frame header"
    );
    Ok(std::str::from_utf8(bytes)?.parse()?)
}

/// The sequence number and the length from the header of a binary reply.
fn sequence(fields: &[u8]) -> Result<(u64, &[u8])> {
    let mut parts = fields.splitn(2, |&b| b == b':');
    let seq = number(parts.next().unwrap())?;
    Ok((seq, parts.next().context("Missing block length")?))
}

async fn read_block(
    input: &mut (impl AsyncBufRead + Unpin),
    length: &[u8],
    header: usize,
    limit: usize,
) -> Result<(Vec<u8>, usize)> {
    ensure!(length.len() <= 10, "Invalid LZ4 length");
    let count = usize::try_from(number(length)?)?;
    ensure!(
        header < MAX_FRAME as usize && (5..=MAX_FRAME as usize - header).contains(&count),
        "Invalid LZ4 frame size"
    );
    let mut packed = vec![0; count];
    input.read_exact(&mut packed).await?;
    let (size, compressed) = block::uncompressed_size(&packed)?;
    ensure!((1..=limit).contains(&size), "Invalid expanded frame size");
    let mut data = vec![0; size];
    ensure!(
        block::decompress_into(compressed, &mut data)? == size,
        "Incomplete LZ4 frame"
    );
    Ok((data, header + count))
}

/// Read a complete frame under the caller's single deadline. Count framing bytes too.
pub(crate) async fn receive(input: &mut (impl AsyncBufRead + Unpin)) -> Result<Received> {
    let line = read_line(input, MAX_FRAME).await?;
    let header = line.len() + 1;
    if let Some(fields) = line.strip_prefix(b"t1:") {
        let (seq, length) = sequence(fields)?;
        let (data, bytes) = read_block(input, length, header, MAX_TAIL).await?;
        // Keep the local daemon API and counters relative to the same JSON reply.
        let mut frame = ResponseFrame {
            seq,
            reply: ReadReply::Tail {
                base64: String::new(),
            },
        };
        let envelope = serde_json::to_vec(&frame)?.len() + 1;
        let base64 = STANDARD.encode(data);
        let saved = (envelope + base64.len()).saturating_sub(bytes);
        frame.reply = ReadReply::Tail { base64 };
        return Ok(Received {
            payload: Payload::Reply(frame),
            bytes,
            saved,
        });
    }
    if let Some(fields) = line.strip_prefix(b"f1:") {
        let (seq, length) = sequence(fields)?;
        let (data, bytes) = read_block(input, length, header, MAX_FILES_BLOCK).await?;
        let reply = unpack_files(&data)?;
        let frame = ResponseFrame { seq, reply };
        return Ok(Received {
            saved: (serde_json::to_vec(&frame)?.len() + 1).saturating_sub(bytes),
            payload: Payload::Reply(frame),
            bytes,
        });
    }
    let (json, bytes) = if let Some(length) = line.strip_prefix(b"l1:") {
        read_block(input, length, header, MAX_FRAME as usize - 1).await?
    } else {
        (decode_line(line)?, header)
    };
    Ok(Received {
        saved: (json.len() + 1).saturating_sub(bytes),
        payload: Payload::Json(json),
        bytes,
    })
}

fn decode_line(line: Vec<u8>) -> Result<Vec<u8>> {
    let Some(encoded) = line.strip_prefix(PREFIX) else {
        return Ok(line);
    };
    let packed = STANDARD.decode(encoded)?;
    match decompress_to_vec_zlib_with_limit(&packed, MAX_FRAME as usize - 1) {
        Ok(bytes) => Ok(bytes),
        Err(_) => bail!("Corrupt or oversized compressed agent frame"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn line(input: &[u8], codec: Compression) -> Vec<u8> {
        let mut output = Vec::new();
        send(&mut output, input, codec).unwrap();
        assert_eq!(output.pop(), Some(b'\n'));
        assert!(!output.contains(&b'\n'));
        output
    }

    #[test]
    fn incompressible_lines_stay_as_they_are() {
        let mut seed = 41_u32;
        let random: Vec<_> = (0..16384)
            .map(|_| {
                seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
                (seed >> 24).max(11) as u8
            })
            .collect();
        assert_eq!(line(&random, Compression::Adaptive), random);
        assert_eq!(line(&random, Compression::Zlib), random);
    }

    #[test]
    fn damaged_and_oversized_frames_are_rejected() {
        assert!(decode_line(b"z1:??".to_vec()).is_err());
        assert!(decode_line(b"z1:YWJj".to_vec()).is_err());
        let too_big = vec![b'x'; MAX_FRAME as usize];
        let packed = compress_to_vec_zlib(&too_big, 1);
        assert!(decode_line(format!("z1:{}", STANDARD.encode(packed)).into_bytes()).is_err());
    }

    #[tokio::test]
    async fn mixed_frames_preserve_boundaries_and_byte_counts() {
        let large = "log output / журнал ".repeat(5000);
        let small = "worker".repeat(600);
        let frames = [
            (large.as_bytes(), Compression::Adaptive, b"l1:".as_slice()),
            (b"{}", Compression::Adaptive, b"{}"),
            (small.as_bytes(), Compression::Adaptive, b"z1:"),
            (large.as_bytes(), Compression::Zlib, b"z1:"),
            (large.as_bytes(), Compression::Plain, b"log"),
        ];
        let mut bytes = vec![];
        let mut sizes = vec![];
        for (message, codec, prefix) in frames {
            let start = bytes.len();
            send(&mut bytes, message, codec).unwrap();
            assert!(bytes[start..].starts_with(prefix));
            sizes.push(bytes.len() - start);
        }
        let mut input = tokio::io::BufReader::with_capacity(3, &bytes[..]);
        for ((message, _, _), expected) in frames.into_iter().zip(sizes) {
            let frame = receive(&mut input).await.unwrap();
            let Payload::Json(decoded) = frame.payload else {
                panic!("expected JSON")
            };
            assert_eq!(decoded, message);
            assert_eq!(frame.bytes, expected);
        }
        assert!(receive(&mut input).await.is_err());
    }

    #[tokio::test]
    async fn binary_tails_preserve_sequences_and_same_size_edits() {
        let mut encoder = TailEncoder::default();
        let mut stream = Vec::new();
        let mut log = b"\0\xffabc\n".repeat(1200);
        let original = log.clone();
        encoder.send(&mut stream, 1, log.clone()).unwrap();
        encoder.send(&mut stream, 21, log.clone()).unwrap();
        log[100] = 88;
        encoder.send(&mut stream, u64::MAX, log.clone()).unwrap();
        encoder.send(&mut stream, 5, vec![7; MAX_TAIL]).unwrap();
        send(&mut stream, b"{}", Compression::Adaptive).unwrap();
        let mut input = tokio::io::BufReader::with_capacity(2, &stream[..]);
        let mut total = 0;
        for (seq, raw) in [
            (1, &original),
            (21, &original),
            (u64::MAX, &log),
            (5, &vec![7; MAX_TAIL]),
        ] {
            let frame = receive(&mut input).await.unwrap();
            let Payload::Reply(response) = frame.payload else {
                panic!("expected binary reply")
            };
            assert_eq!(
                frame.bytes + frame.saved,
                serde_json::to_vec(&response).unwrap().len() + 1
            );
            total += frame.bytes;
            assert_eq!(response.seq, seq);
            let ReadReply::Tail { base64 } = response.reply else {
                panic!("expected tail")
            };
            assert_eq!(&STANDARD.decode(base64).unwrap(), raw);
        }
        assert_eq!(
            total + receive(&mut input).await.unwrap().bytes,
            stream.len()
        );
        assert!(receive(&mut input).await.is_err());
    }

    #[tokio::test]
    async fn file_frames_keep_binary_contents_and_reject_other_replies() {
        let reply = |base64: &str| ReadReply::Files {
            job: serde_json::json!({"id":"job","cmd":"a\nb"}),
            files: vec![],
            base64: base64.into(),
        };
        let contents = b"\n\0\xff\n".repeat(MAX_FILES / 4);
        let mut stream = Vec::new();
        for data in [&contents[..], b""] {
            let packed = pack_files(&reply(""), data).unwrap();
            send_files(&mut stream, 7, &packed).unwrap();
        }
        send(&mut stream, b"{}", Compression::Adaptive).unwrap();
        let mut input = &stream[..];
        for data in [&contents[..], b""] {
            let left = input.len();
            let frame = receive(&mut input).await.unwrap();
            assert_eq!(frame.bytes, left - input.len());
            let Payload::Reply(response) = frame.payload else {
                panic!("expected files")
            };
            assert_eq!(response.seq, 7);
            let expected = reply(&STANDARD.encode(data));
            assert_eq!(
                serde_json::to_value(response.reply).unwrap(),
                serde_json::to_value(expected).unwrap()
            );
        }
        assert!(receive(&mut input).await.is_ok());
        assert!(pack_files(&reply(""), &vec![0; MAX_FILES_BLOCK]).is_err());
        for data in [&b"{}"[..], b"no line", b"{\"kind\":\"unavailable\"}\nabc"] {
            let mut stream = Vec::new();
            send_files(&mut stream, 1, &block::compress_prepend_size(data)).unwrap();
            assert!(receive(&mut &stream[..]).await.is_err());
        }
    }

    #[tokio::test]
    async fn reject_invalid_lengths_and_truncated_blocks() {
        for data in [
            "l1:\n",
            "l1:-1\n",
            "l1:0\n",
            "l1:2097152\n",
            "l1:99999999999999999999999\n",
            "l1:29\nabc",
            "t1:0\n",
            "t1:-1:5\n12345",
            "t1:1:0\n",
            "t1:3:8\nabc",
            "t1:18446744073709551616:8\n12345678",
            "f1:1\n",
            "f1:1:9\nabc",
        ] {
            assert!(receive(&mut data.as_bytes()).await.is_err());
        }
        let mut packed = block::compress_prepend_size(b"test");
        let oversize = block::compress_prepend_size(&vec![0; MAX_TAIL + 1]);
        let mut frame = format!("t1:1:{}\n", oversize.len()).into_bytes();
        frame.extend_from_slice(&oversize);
        assert!(receive(&mut frame.as_slice()).await.is_err());
        for size in [0, 3, 5, MAX_FRAME as u32, u32::MAX] {
            packed[..4].copy_from_slice(&size.to_le_bytes());
            let mut frame = format!("l1:{}\n", packed.len()).into_bytes();
            frame.extend_from_slice(&packed);
            assert!(receive(&mut frame.as_slice()).await.is_err());
        }
    }
}
