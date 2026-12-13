//! Optional encoding for one SSH line. Never shares a dictionary across frames.
use super::MAX_FRAME;
use anyhow::{Result, bail, ensure};
use base64::{Engine, engine::general_purpose::STANDARD};
use miniz_oxide::{deflate::compress_to_vec_zlib, inflate::decompress_to_vec_zlib_with_limit};
use std::io::Write;

const PREFIX: &[u8] = b"z1:";
const MIN_BYTES: usize = 2048;

/// The caller supplies one complete unframed JSON value, without its newline.
pub fn send(out: &mut impl Write, json: &[u8], compress: bool) -> Result<()> {
    ensure!(json.len() < MAX_FRAME as usize, "Oversized observation");
    if compress && json.len() >= MIN_BYTES {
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

pub(crate) fn decode(line: Vec<u8>) -> Result<Vec<u8>> {
    ensure!(line.len() < MAX_FRAME as usize, "Oversized agent frame");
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

    fn line(input: &[u8], compress: bool) -> Vec<u8> {
        let mut output = Vec::new();
        send(&mut output, input, compress).unwrap();
        assert_eq!(output.pop(), Some(b'\n'));
        assert!(!output.contains(&b'\n'));
        output
    }

    #[test]
    fn preserve_plain_small_and_incompressible_lines() {
        assert_eq!(line(b"{}", true), b"{}");
        let message = "test".repeat(1500);
        assert_eq!(line(message.as_bytes(), false), message.as_bytes());
        let mut seed = 41_u32;
        let random: Vec<_> = (0..4096)
            .map(|_| {
                seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
                (seed >> 24).max(11) as u8
            })
            .collect();
        assert_eq!(line(&random, true), random);
    }

    #[test]
    fn individual_frames_round_trip_and_bound_expansion() {
        let message = "worker linux · сборка\t".repeat(500);
        let bytes = line(message.as_bytes(), true);
        assert!(bytes.starts_with(PREFIX));
        assert_eq!(decode(bytes).unwrap(), message.as_bytes());
        assert!(decode(b"z1:??".to_vec()).is_err());
        assert!(decode(b"z1:YWJj".to_vec()).is_err());
        let too_big = vec![b'x'; MAX_FRAME as usize];
        let packed = compress_to_vec_zlib(&too_big, 1);
        assert!(decode(format!("z1:{}", STANDARD.encode(packed)).into_bytes()).is_err());
        assert!(send(&mut Vec::new(), &too_big, true).is_err());
    }
}
