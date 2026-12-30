//! Serialize snapshots and replies on one SSH stream. No job control is exposed here.
use crate::reads;
use anyhow::{Result, ensure};
use base64::{Engine, engine::general_purpose::STANDARD};
use fleet_core::monitor::daemon::protocol::{
    MAX_FRAME, MAX_PENDING, MAX_REQUEST, ReadReply, RequestFrame, ResponseFrame, wire,
};
use std::io::{BufRead, Read, Write};
use std::path::PathBuf;
use std::time::Duration;
use tokio::io::{AsyncBufReadExt, AsyncReadExt, BufReader};
use tokio::net::UnixStream;
use tokio::sync::mpsc;
use tokio::task::JoinSet;
use tokio::time::{Instant, sleep};

fn input(enabled: bool) -> mpsc::Receiver<Option<RequestFrame>> {
    let (tx, rx) = mpsc::channel(MAX_PENDING);
    // A blocking stdin read must never hold up runtime shutdown on SSH disconnect.
    std::thread::spawn(move || {
        let mut stdin = std::io::stdin().lock();
        loop {
            let mut line = Vec::new();
            if Read::by_ref(&mut stdin)
                .take(MAX_REQUEST)
                .read_until(b'\n', &mut line)
                .is_err()
                || line.pop() != Some(b'\n')
            {
                break;
            }
            let request = if line.is_empty() {
                None
            } else if enabled && let Ok(request) = serde_json::from_slice(&line) {
                Some(request)
            } else {
                break;
            };
            if tx.blocking_send(request).is_err() {
                break;
            }
        }
    });
    rx
}

fn respond(out: &mut impl Write, mut frame: ResponseFrame, codec: wire::Compression) -> Result<()> {
    let mut bytes = serde_json::to_vec(&frame)?;
    if bytes.len() as u64 >= MAX_FRAME {
        frame.reply = ReadReply::Unavailable;
        bytes = serde_json::to_vec(&frame)?;
    }
    wire::send(out, &bytes, codec)?;
    out.flush()?;
    Ok(())
}

pub async fn run(socket: UnixStream, state: PathBuf) -> Result<()> {
    let enabled = std::env::var("FLEET_READ_RPC").as_deref() == Ok("1");
    let codec = if !enabled || std::env::var("FLEET_WIRE_ZLIB").as_deref() != Ok("1") {
        wire::Compression::Plain
    } else if std::env::var("FLEET_WIRE_LZ4").as_deref() == Ok("1") {
        wire::Compression::Adaptive
    } else {
        wire::Compression::Zlib
    };
    let mut rx = input(enabled);
    let mut tails = (codec == wire::Compression::Adaptive
        && std::env::var("FLEET_WIRE_TAIL").as_deref() == Ok("1"))
    .then(wire::TailEncoder::default);
    let files = tails.is_some() && std::env::var("FLEET_WIRE_FILES").as_deref() == Ok("1");
    let mut stream = BufReader::new(socket);
    let mut out = std::io::stdout().lock();
    if enabled {
        out.write_all(if files {
            b"{\"rpc\":1,\"stage\":1,\"files\":1}\n"
        } else {
            b"{\"rpc\":1,\"stage\":1}\n"
        })?;
        out.flush()?;
    }
    let mut pending = JoinSet::new();
    let heartbeat = Duration::from_secs(40);
    let deadline = sleep(heartbeat);
    tokio::pin!(deadline);
    let mut frame = Vec::new();
    loop {
        // read_until retains a partial snapshot across select iterations.
        let mut reader = (&mut stream).take(MAX_FRAME - frame.len() as u64);
        tokio::select! {
            _ = &mut deadline => break,
            request = rx.recv() => match request {
                None => break,
                Some(None) => deadline.as_mut().reset(Instant::now() + heartbeat),
                Some(Some(RequestFrame {seq, query})) => {
                    if pending.len() >= MAX_PENDING || query.validate().is_err() {
                        respond(&mut out, ResponseFrame {seq, reply:ReadReply::Unavailable}, codec)?;
                        continue;
                    }
                    let state = state.clone();
                    pending.spawn_blocking(move || {
                        (seq, reads::answer(&state, query))
                    });
                }
            },
            Some(result) = pending.join_next(), if !pending.is_empty() => {
                let (seq, answer) = result?;
                let reply = match answer {
                    Ok(reads::Answer::Tail(data)) => {
                        if let Some(encoder) = &mut tails && data.len() >= wire::MIN_BINARY_TAIL {
                            encoder.send(&mut out, seq, data)?;
                            out.flush()?;
                            continue;
                        }
                        ReadReply::Tail { base64: STANDARD.encode(data) }
                    }
                    Ok(reads::Answer::Files(packed)) if files => {
                        wire::send_files(&mut out, seq, &packed)?;
                        out.flush()?;
                        continue;
                    }
                    Ok(reads::Answer::Files(_)) => ReadReply::Unavailable,
                    Ok(reads::Answer::Reply(reply)) => reply,
                    Err(_) => ReadReply::Unavailable,
                };
                respond(&mut out, ResponseFrame { seq, reply }, codec)?;
            }
            n = reader.read_until(b'\n', &mut frame) => {
                if n? == 0 { break; }
                ensure!(frame.pop() == Some(b'\n'), "Incomplete snapshot");
                wire::send(&mut out, &frame, codec)?;
                out.flush()?;
                frame.clear();
            }
        }
    }
    Ok(())
}
