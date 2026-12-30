//! One SSH process that runs `worker/watch.sh`.
use crate::client::{capture, text};
use anyhow::Result;
use std::process::{ExitStatus, Output, Stdio};
use std::time::Duration;
use tokio::{
    io::AsyncReadExt,
    process::{Child, ChildStderr, ChildStdout, Command},
    time::{Instant, timeout},
};

/// How long a replaced connection can take to end on its own.
const LEFTOVER: Duration = Duration::from_secs(if cfg!(test) { 1 } else { 20 });

pub(super) enum Event {
    /// New bytes in `output`.
    Output,
    /// A control line of the script without its prefix.
    Frame(String),
    End(ExitStatus),
}

/// Ends SSH when Fleet drops it, unless other sessions can depend on this process.
struct Process {
    child: Child,
    keep: bool,
}

impl Drop for Process {
    fn drop(&mut self) {
        if !self.keep {
            // It fails only if the process has already ended.
            let _ = self.child.start_kill();
        }
    }
}

pub(super) struct Attempt {
    process: Process,
    stdout: Option<ChildStdout>,
    stderr: Option<ChildStderr>,
    control: Vec<u8>,
    pub output: Vec<u8>,
    pub frames: Vec<String>,
    /// Messages of SSH itself.
    pub errors: Vec<String>,
    /// Uses a connection that no other SSH process shares.
    pub own: bool,
    pub window: Window,
    pub deadline: Instant,
    /// The script reads its last answer and stays silent until then.
    pub last: bool,
}

/// The time that a script has. A replacement gets the rest of it.
#[derive(Clone, Copy)]
pub(super) struct Window {
    pub end: Instant,
    /// The wait of the user ends together with this window.
    pub is_final: bool,
}

impl Attempt {
    pub fn spawn(mut ssh: Command, own: bool, window: Window, limit: Duration) -> Result<Self> {
        ssh.stdout(Stdio::piped()).stderr(Stdio::piped());
        // `Process` ends it.
        let mut child = ssh.kill_on_drop(false).spawn()?;
        Ok(Self {
            stdout: child.stdout.take(),
            stderr: child.stderr.take(),
            process: Process { child, keep: false },
            control: Vec::new(),
            output: Vec::new(),
            frames: Vec::new(),
            errors: Vec::new(),
            own,
            window,
            deadline: Instant::now() + limit,
            last: false,
        })
    }

    /// Keeps the frames with results. The others only show that the script is alive.
    pub fn take(&mut self, frame: String) {
        match frame.as_str() {
            "UP" => {}
            "LAST" => self.last = true,
            _ => self.frames.push(frame),
        }
    }

    /// Reads and drops the rest of the output. Otherwise SSH could block on it for ever. A process
    /// that does not end in time is ended, except for one that other sessions can share. `check`
    /// asks SSH about that.
    pub async fn discard(mut self, check: Option<Command>) {
        if self.own {
            // Let it log in or fail. After many logins that were cut off, `sshd` refuses all
            // new connections from this computer for a while.
            let _ = timeout(LEFTOVER, self.next()).await;
            return;
        }
        // Without `ControlPersist` this process can be the shared connection itself.
        self.process.keep = true;
        if let Some(check) = check
            && let Ok(answer) = capture(check, None, 5).await
            && let Some(pid) = self.process.child.id()
        {
            self.process.keep = !is_replaceable(&answer, pid);
        }
        if timeout(LEFTOVER, self.drain()).await.is_err() && self.process.keep {
            // It ends after the last session, or when its keepalive fails.
            self.drain().await;
        }
    }

    async fn drain(&mut self) {
        while let Ok(Event::Output | Event::Frame(_)) = self.next().await {
            self.output.clear();
            self.errors.clear();
        }
    }

    /// Dropping the future loses nothing: unread data stays in the pipes or in the buffers.
    pub async fn next(&mut self) -> std::io::Result<Event> {
        loop {
            while let Some(end) = memchr::memchr(b'\n', &self.control) {
                let line: Vec<u8> = self.control.drain(..=end).collect();
                let line = text(&line);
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
                status = self.process.child.wait(), if self.stdout.is_none() && self.stderr.is_none() => {
                    return Ok(Event::End(status?));
                }
            }
        }
    }
}

/// Whether SSH clearly says that no other session depends on process `pid`. A wrapper can refuse
/// `-O` or hide the message.
fn is_replaceable(check: &Output, pid: u32) -> bool {
    let report = text(&check.stdout) + "\n" + &text(&check.stderr);
    if !check.status.success() {
        return report.contains("No ControlPath specified for");
    }
    // Master running (pid=123)
    let master = report.split_once("Master running (pid=");
    let master = master.and_then(|(_, rest)| rest.split_once(')')?.0.parse::<u32>().ok());
    master.is_some_and(|master| master != pid)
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

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn a_replaced_connection_ends_in_time_unless_others_can_share_it() {
        let none = "echo 'No ControlPath specified for \"-O\" command' >&2; exit 255";
        for (own, check, ends) in [
            (true, None, true),
            (false, Some(none), true),
            (false, Some("echo 'Master running (pid=1)' >&2"), true),
            (false, Some("echo \"Master running (pid=$PID)\" >&2"), false),
            (
                false,
                Some("echo 'unknown option -- O' >&2; exit 255"),
                false,
            ),
            (false, Some("exit 0"), false),
            (false, None, false),
        ] {
            let mut ssh = Command::new("sh");
            // More bytes than a pipe holds.
            ssh.args(["-c", "sleep 0.2; head -c 300000 /dev/zero; exec sleep 60"]);
            let window = Window {
                end: Instant::now(),
                is_final: false,
            };
            let attempt = Attempt::spawn(ssh, own, window, LEFTOVER).unwrap();
            let pid = attempt.process.child.id().unwrap();
            let check = check.map(|script| {
                let mut check = Command::new("sh");
                check.args(["-c", script]).env("PID", pid.to_string());
                check
            });
            let done = timeout(Duration::from_secs(3), attempt.discard(check)).await;
            assert_eq!(done.is_ok(), ends, "{check:?}", check = (own, pid));
            // SAFETY: signal 0 only checks the process that this test has started.
            let alive = || unsafe { libc::kill(pid as i32, 0) } == 0;
            // tokio reaps an ended process a moment later.
            for _ in 0..20 {
                if ends && alive() {
                    tokio::time::sleep(Duration::from_millis(50)).await;
                }
            }
            assert_eq!(alive(), !ends);
            if !ends {
                // SAFETY: the process is alive and belongs to this test.
                unsafe { libc::kill(pid as i32, libc::SIGKILL) };
            }
        }
    }
}
