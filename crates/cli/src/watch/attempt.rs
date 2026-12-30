//! One SSH process that runs `worker/watch.sh`.
use anyhow::Result;
use std::process::{ExitStatus, Stdio};
use std::time::Duration;
use tokio::{
    io::AsyncReadExt,
    process::{Child, ChildStderr, ChildStdout, Command},
    time::Instant,
};

pub(super) enum Event {
    /// New bytes in `output`.
    Output,
    /// A control line of the script without its prefix.
    Frame(String),
    End(ExitStatus),
}

pub(super) struct Attempt {
    child: Child,
    stdout: Option<ChildStdout>,
    stderr: Option<ChildStderr>,
    control: Vec<u8>,
    pub output: Vec<u8>,
    pub frames: Vec<String>,
    /// Messages of SSH itself.
    pub errors: Vec<String>,
    /// Uses a connection that no other SSH process shares.
    pub own: bool,
    pub final_chunk: bool,
    pub deadline: Instant,
}

impl Attempt {
    pub fn spawn(mut ssh: Command, own: bool, final_chunk: bool, limit: Duration) -> Result<Self> {
        let mut child = ssh.stdout(Stdio::piped()).stderr(Stdio::piped()).spawn()?;
        Ok(Self {
            stdout: child.stdout.take(),
            stderr: child.stderr.take(),
            child,
            control: Vec::new(),
            output: Vec::new(),
            frames: Vec::new(),
            errors: Vec::new(),
            own,
            final_chunk,
            deadline: Instant::now() + limit,
        })
    }

    /// Dropping the future loses nothing: unread data stays in the pipes or in the buffers.
    pub async fn next(&mut self) -> std::io::Result<Event> {
        loop {
            while let Some(end) = memchr::memchr(b'\n', &self.control) {
                let line: Vec<u8> = self.control.drain(..=end).collect();
                let line = crate::client::text(&line);
                match line.strip_prefix("__FLEET__ ") {
                    Some(frame) => return Ok(Event::Frame(frame.into())),
                    None => self.errors.push(line),
                }
            }
            self.output.reserve(16384);
            tokio::select! {
                count = read(&mut self.stdout, &mut self.output), if self.stdout.is_some() => {
                    if count? > 0 {
                        return Ok(Event::Output);
                    }
                    self.stdout = None;
                }
                count = read(&mut self.stderr, &mut self.control), if self.stderr.is_some() => {
                    if count? == 0 {
                        self.stderr = None;
                        if !self.control.is_empty() {
                            self.control.push(b'\n');
                        }
                    }
                }
                status = self.child.wait(), if self.stdout.is_none() && self.stderr.is_none() => {
                    return Ok(Event::End(status?));
                }
            }
        }
    }
}

async fn read(
    pipe: &mut Option<impl AsyncReadExt + Unpin>,
    data: &mut Vec<u8>,
) -> std::io::Result<usize> {
    pipe.as_mut().unwrap().read_buf(data).await
}

/// The next event of an attempt that may be absent.
pub(super) async fn next(attempt: &mut Option<Attempt>) -> std::io::Result<Event> {
    match attempt {
        Some(attempt) => attempt.next().await,
        None => std::future::pending().await,
    }
}
