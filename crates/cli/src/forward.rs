//! A foreground preview owns its loopback listener and a dedicated SSH session.
//! OpenSSH listens on a private Unix socket, so no TCP port is ever handed off
//! between processes. Only a verified job can receive traffic.
use crate::client::{Client, Writer, quote, validate_id, value};
use anyhow::{Context, Result, bail, ensure};
use clap::{Arg, ArgAction, Command, value_parser};
use fleet_core::hosts_config::validate_ssh_target;
use serde_json::{Value, json};
use std::io::Read;
use std::net::Ipv4Addr;
use std::os::unix::fs::{FileTypeExt, PermissionsExt};
use std::path::Path;
use std::process::Stdio;
use std::time::Duration;
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::net::{TcpListener, UnixStream};
use tokio::process::Child;
use tokio::signal::unix::{SignalKind, signal};
use tokio::task::JoinSet;
use tokio::time::timeout;

pub fn command() -> Command {
    Command::new("forward")
        .about("Open a loopback tunnel for a running job launched from this computer")
        .after_help("With --json, connected means the SSH tunnel is open. Fleet does not probe the service.")
        .arg(Arg::new("host").value_name("HOST").required(true))
        .arg(Arg::new("job").value_name("JOB_ID").required(true))
        .arg(
            Arg::new("port")
                .value_name("PORT")
                .required(true)
                .value_parser(value_parser!(u16).range(1..))
                .help("Service port on 127.0.0.1 of the worker"),
        )
        .arg(
            Arg::new("local-port")
                .long("local-port")
                .value_name("N")
                .value_parser(value_parser!(u16).range(1..))
                .help("Listen on this 127.0.0.1 port (default: choose a free port)"),
        )
        .arg(
            Arg::new("close-on-stdin")
                .long("close-on-stdin")
                .action(ArgAction::SetTrue)
                .hide(true),
        )
}

// A job may finish while a browser keeps connections alive. Send an explicit
// end marker instead of relying on the SSH process to exit with open channels.
// The client supplies the PID only after checking the metadata. No SSH agent
// or other Fleet processes need to be running on the worker.
fn watch(id: &str) -> String {
    let script = format!(
        r#"state="$HOME/.local/state/fleet"
file="$state/jobs/{id}.json"
job=$(cat "$file" 2>/dev/null) || {{ echo missing; exit; }}
printf '%s\n' "$job"
IFS= read -r pid || exit
while [ ! -f "$state/results/{id}.json" ] && [ ! -f "$state/jobs/{id}.stopped" ] &&
      kill -0 "$pid" 2>/dev/null && [ "$(cat "$file" 2>/dev/null)" = "$job" ]; do
  echo running || exit
  sleep 1
done
echo finished"#
    );
    format!("sh -c {}", quote(&script))
}

pub async fn run(c: &mut Client<'_>, out: Writer<'_>) -> Result<u8> {
    let host = c.host(value(c.a, "host"))?;
    validate_ssh_target(&host.ssh)?;
    let id = value(c.a, "job");
    validate_id(id)?;
    let port = *c.a.get_one::<u16>("port").unwrap();
    c.extra = json!({"host":host.name,"job_id":id,"remote_port":port});
    let launch = crate::jobs::entries(c)?
        .into_iter()
        .rev()
        .find(|row| {
            row["host"] == host.name
                && row["ssh"] == host.ssh
                && row["id"] == id
                && row["caller"].is_string()
                && row["session"].is_string()
                && row["joined"] != true
        })
        .context("Only the computer that launched this job can forward its port")?;

    c.stage = "forward";
    let local = c.a.get_one::<u16>("local-port").copied().unwrap_or(0);
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, local))
        .await
        .with_context(|| format!("Cannot bind 127.0.0.1:{local}. Choose a free --local-port"))?;
    let local = listener.local_addr()?.port();
    c.extra["local_port"] = local.into();
    let mut int = signal(SignalKind::interrupt())?;
    let mut term = signal(SignalKind::terminate())?;
    let mut hup = signal(SignalKind::hangup())?;
    let managed = c.a.get_flag("close-on-stdin");
    let (closed, mut parent) = tokio::sync::oneshot::channel();
    if managed {
        // The app keeps this pipe open. EOF also works when the app crashes.
        std::thread::Builder::new().spawn(move || {
            let _ = std::io::stdin().read_exact(&mut [0]);
            let _ = closed.send(());
        })?;
    }

    // Keep the socket name below the macOS length limit. A private directory
    // also keeps another local process from replacing the SSH endpoint.
    let dir = tempfile::Builder::new()
        .prefix("fleet-forward-")
        .permissions(std::fs::Permissions::from_mode(0o700))
        .tempdir_in("/tmp")?;
    let socket = dir.path().join("ssh");
    let mut ssh = tokio::process::Command::new(c.path("ssh").context("Missing SSH client")?)
        .args([
            "-T",
            "-S",
            "none",
            "-o",
            "ControlMaster=no",
            "-o",
            "ControlPersist=no",
            "-o",
            "BatchMode=yes",
            "-o",
            "ConnectTimeout=5",
            "-o",
            "ExitOnForwardFailure=yes",
            "-o",
            "ServerAliveInterval=5",
            "-o",
            "ServerAliveCountMax=2",
            "-o",
            "GatewayPorts=no",
            "-L",
        ])
        .arg(format!("{}:127.0.0.1:{port}", socket.display()))
        .arg(&host.ssh)
        .arg(watch(id))
        .kill_on_drop(true)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .context("Cannot start SSH for the preview")?;
    let result = tokio::select! {
        biased;
        _ = int.recv() => Ok(130),
        _ = term.recv() => Ok(143),
        _ = hup.recv() => Ok(129),
        _ = &mut parent, if managed => Ok(0),
        result = serve(c, out, &mut ssh, &socket, listener, &launch) => result.map(|()| 0),
    };
    // Kill and reap only this SSH child, including on an output error or a
    // dropped connection. It never shares a control socket with another client.
    let _ = ssh.start_kill();
    ssh.wait().await?;
    let code = result?;
    c.extra["ok"] = true.into();
    c.extra["status"] = "closed".into();
    c.emit(out, &c.extra, "Tunnel closed")?;
    Ok(code)
}

async fn serve(
    c: &Client<'_>,
    out: Writer<'_>,
    ssh: &mut Child,
    socket: &Path,
    listener: TcpListener,
    launch: &Value,
) -> Result<()> {
    let mut reader = BufReader::new(ssh.stdout.take().unwrap());
    let mut record = String::new();
    timeout(
        Duration::from_secs(12),
        (&mut reader).take(64 * 1024).read_line(&mut record),
    )
    .await
    .context("SSH timed out opening the preview")??;
    ensure!(!record.is_empty(), "SSH failed to open the preview");
    ensure!(record.trim() != "missing", "Job is not running");
    let job: Value = serde_json::from_str(&record).context("Invalid worker job record")?;
    ensure!(
        job["id"] == launch["id"]
            && job["session"] == launch["session"]
            && job["caller"] == launch["caller"]
            && job["exit_code"].is_null(),
        "Job no longer matches the local launch"
    );
    let pid = job["pid"]
        .as_u64()
        .filter(|n| (2..=i32::MAX as u64).contains(n))
        .context("Missing job process ID")?;
    ssh.stdin
        .take()
        .unwrap()
        .write_all(format!("{pid}\n").as_bytes())
        .await?;
    ensure!(running(&mut reader).await?, "Job is not running");
    ensure!(
        socket.symlink_metadata()?.file_type().is_socket(),
        "SSH did not create its forwarding socket"
    );

    let url = format!("http://{}/", listener.local_addr()?);
    let mut data = c.extra.clone();
    data["ok"] = true.into();
    data["status"] = "connected".into();
    data["url"] = json!(url);
    c.emit(
        out,
        &data,
        format!(
            "SSH tunnel open at {url} · The service may not be ready yet. Ctrl-C closes the tunnel."
        ),
    )?;
    out.flush()?;
    // Check liveness independently of HTTP traffic. Dropping the JoinSet
    // closes in-flight requests and persistent WebSockets along with the port.
    let monitor = async {
        while running(&mut reader).await? {}
        Ok(())
    };
    tokio::pin!(monitor);
    let mut connections = JoinSet::new();
    loop {
        tokio::select! {
            biased;
            result = &mut monitor => return result,
            _ = connections.join_next(), if !connections.is_empty() => (),
            stream = listener.accept(), if connections.len() < 64 => {
                let (mut client, _) = stream?;
                let mut remote = timeout(Duration::from_secs(2), UnixStream::connect(socket))
                    .await.context("SSH forwarding socket timed out")?
                    .context("Lost the SSH forwarding socket")?;
                connections.spawn(async move {
                    // Browsers routinely cancel requests or close idle sockets.
                    let _ = tokio::io::copy_bidirectional(&mut client, &mut remote).await;
                });
            }
        }
    }
}

async fn running(reader: &mut BufReader<tokio::process::ChildStdout>) -> Result<bool> {
    let mut line = String::new();
    timeout(
        Duration::from_secs(10),
        reader.take(16).read_line(&mut line),
    )
    .await
    .context("SSH timed out. Repeat fleet forward to reconnect")??;
    match line.as_str() {
        "running\n" => Ok(true),
        "finished\n" => Ok(false),
        _ => bail!("Lost SSH connection. Repeat fleet forward to reconnect"),
    }
}
