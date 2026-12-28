use super::{CLI, DEMO, Pool, eventually, executable};
use serde_json::{Value, json};
use std::fs;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::os::unix::net::UnixListener;
use std::process::{Child, ChildStdout, Stdio};
use std::time::Duration;

const FORWARD: &[&str] = &["forward", "w1", "preview", "5173"];

fn fixture() -> Pool {
    let p = Pool::new();
    fs::create_dir_all(p.state().join("jobs")).unwrap();
    fs::create_dir_all(p.root().join("state")).unwrap();
    let job =
        json!({"id":"preview", "session":"creator", "caller":"user", "pid":std::process::id()});
    fs::write(p.state().join("jobs/preview.json"), job.to_string()).unwrap();
    record(&p, false);
    // The test stands in for OpenSSH's private Unix listener. The SSH command
    // itself still runs the actual worker script in the fake worker's home.
    executable(
        &p.root().join("ssh"),
        r#"#!/bin/sh
set -eu
printf '%s\n' "$@" > "$FLEET_FAKE_ROOT/args"
while [ $# -gt 0 ]; do
  case "$1" in
    -S) test "$2" = none; shift 2 ;;
    -o) shift 2 ;;
    -T) shift ;;
    -L) socket="${2%:127.0.0.1:5173}"; test "$2" != "$socket"; shift 2 ;;
    *) break ;;
  esac
done
test "$1" = w1
export HOME="$FLEET_FAKE_ROOT/w1"
if [ -n "${TEST_WAIT_FOR_SOCKET:-}" ]; then
  printf '%s\n' "$socket" > "$FLEET_FAKE_ROOT/socket"
  n=0
  until [ -S "$socket" ]; do
    n=$((n+1))
    [ "$n" -lt 200 ] || exit 255
    sleep 0.05
  done
fi
if [ -n "${TEST_LOST:-}" ]; then
  cat "$HOME/.local/state/fleet/jobs/preview.json"
  echo
  read -r pid
  echo running
  exit 255
fi
exec /bin/sh -c "exec $2"
"#,
    );
    p
}

fn record(p: &Pool, joined: bool) {
    let row = json!({"host":"w1", "ssh":"w1", "id":"preview", "session":"creator",
        "caller":"user", "config":p.root().join("hosts.json"), "joined":joined});
    fs::write(p.root().join("state/client-jobs.jsonl"), row.to_string()).unwrap();
}

#[test]
fn forward_rejects_bad_ports_and_foreign_jobs_before_contacting_the_worker() {
    let p = fixture();
    for bad in ["0", "65536", "127.0.0.1:80"] {
        p.raw(&["forward", "w1", "preview", bad], 2);
        p.raw(&[FORWARD, &["--local-port", bad]].concat(), 2);
    }
    let output = p.cmd(DEMO).args(FORWARD).output().unwrap();
    assert_eq!(output.status.code(), Some(2));
    p.get(&["forward", "w1", "../x", "80"], 1);
    p.get(&["forward", "w1", "unknown", "80"], 1);
    p.catalog(json!([{"name":"w1","ssh":"replacement"}]));
    p.get(FORWARD, 1);
    p.catalog(json!([{"name":"w1","ssh":"w1"}]));
    record(&p, true);
    p.get(FORWARD, 1);
    record(&p, false);
    let busy = TcpListener::bind("127.0.0.1:0").unwrap();
    let occupied = busy.local_addr().unwrap().port().to_string();
    let failure = p.get(&[FORWARD, &["--local-port", &occupied]].concat(), 1);
    assert!(failure["error"].as_str().unwrap().contains(&occupied));
    assert!(!p.root().join("workers/args").exists());
    assert!(busy.local_addr().is_ok());
}

#[test]
fn forward_rechecks_the_current_job_before_showing_an_address() {
    let p = fixture();
    let path = p.state().join("jobs/preview.json");
    for job in [
        json!({"id":"other","session":"creator","caller":"user","pid":std::process::id()}),
        json!({"id":"preview","session":"someone-else","caller":"user","pid":std::process::id()}),
        json!({"id":"preview","session":"creator","caller":"user","pid":0}),
    ] {
        fs::write(&path, job.to_string()).unwrap();
        let reply = p.get(FORWARD, 1);
        assert!(reply.get("url").is_none());
        assert_eq!(reply["stage"], "forward");
    }
    fs::remove_file(path).unwrap();
    let reply = p.get(FORWARD, 1);
    assert!(reply["error"].as_str().unwrap().contains("not running"));
}

struct Tunnel {
    cli: Child,
    reader: BufReader<ChildStdout>,
    bridge: UnixListener,
    address: String,
}

impl Tunnel {
    fn start(p: &Pool, lost: bool, flags: &[&str]) -> (Child, UnixListener) {
        let cli = p
            .cmd(CLI)
            .args(FORWARD)
            .arg("--close-on-stdin")
            .args(flags)
            .env("TEST_WAIT_FOR_SOCKET", "1")
            .env("TEST_LOST", if lost { "1" } else { "" })
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        let path = p.root().join("workers/socket");
        let socket = eventually(|| fs::read_to_string(&path).ok().filter(|s| s.ends_with('\n')));
        fs::remove_file(path).unwrap();
        let bridge = UnixListener::bind(socket.trim()).unwrap();
        bridge.set_nonblocking(true).unwrap();
        (cli, bridge)
    }

    fn open(p: &Pool, lost: bool) -> Self {
        let (mut cli, bridge) = Self::start(p, lost, &["--json"]);
        let mut reader = BufReader::new(cli.stdout.take().unwrap());
        let mut line = String::new();
        reader.read_line(&mut line).unwrap();
        let first: Value = serde_json::from_str(&line).unwrap();
        assert_eq!(first["host"], "w1");
        assert_eq!(first["job_id"], "preview");
        assert_eq!(first["status"], "connected");
        assert_eq!(first["remote_port"], 5173);
        let address = format!("127.0.0.1:{}", first["local_port"]);
        assert_eq!(first["url"], format!("http://{address}/"));
        let args = fs::read_to_string(p.root().join("workers/args")).unwrap();
        assert!(args.contains("-S\nnone\n"));
        assert!(args.contains("ExitOnForwardFailure=yes"));
        assert!(args.contains("GatewayPorts=no"));
        Self {
            cli,
            reader,
            bridge,
            address,
        }
    }

    fn finish(mut self, code: i32) {
        let status = eventually(|| self.cli.try_wait().unwrap());
        assert_eq!(status.code(), Some(code));
        let mut line = String::new();
        self.reader.read_line(&mut line).unwrap();
        let end: Value = serde_json::from_str(&line).unwrap();
        if code == 1 {
            assert_eq!(end["ok"], false);
            assert!(end["error"].as_str().unwrap().contains("reconnect"));
        } else {
            assert_eq!(end["status"], "closed");
        }
        assert!(
            !self
                .bridge
                .local_addr()
                .unwrap()
                .as_pathname()
                .unwrap()
                .exists()
        );
        assert!(TcpStream::connect(&self.address).is_err());
    }
}

#[test]
fn opening_a_tunnel_reports_no_service_readiness_and_sends_no_probe() {
    let p = fixture();
    let (mut cli, bridge) = Tunnel::start(&p, false, &[]);
    let mut reader = BufReader::new(cli.stdout.take().unwrap());
    let mut message = String::new();
    reader.read_line(&mut message).unwrap();
    assert!(message.starts_with("SSH tunnel open at http://127.0.0.1:"));
    assert!(message.contains("service may not be ready yet"));
    assert_eq!(
        bridge.accept().unwrap_err().kind(),
        std::io::ErrorKind::WouldBlock
    );
    drop(cli.stdin.take());
    assert!(eventually(|| cli.try_wait().unwrap()).success());
}

#[test]
fn a_service_can_start_after_the_first_browser_connection_fails() {
    let p = fixture();
    let tunnel = Tunnel::open(&p, false);
    let limit = Some(Duration::from_secs(3));
    let mut first = TcpStream::connect(&tunnel.address).unwrap();
    first.set_read_timeout(limit).unwrap();
    // OpenSSH closes this channel when the worker refuses the connection.
    drop(eventually(|| tunnel.bridge.accept().ok()));
    assert_eq!(first.read(&mut [0]).unwrap(), 0);
    drop(first);

    let mut retry = TcpStream::connect(&tunnel.address).unwrap();
    retry.set_read_timeout(limit).unwrap();
    let (mut worker, _) = eventually(|| tunnel.bridge.accept().ok());
    worker.set_nonblocking(false).unwrap();
    worker.write_all(b"ready").unwrap();
    let mut reply = [0; 5];
    retry.read_exact(&mut reply).unwrap();
    assert_eq!(&reply, b"ready");
    fs::remove_file(p.state().join("jobs/preview.json")).unwrap();
    tunnel.finish(0);
}

#[test]
fn job_completion_closes_the_tunnel_even_with_an_open_request() {
    let p = fixture();
    let tunnel = Tunnel::open(&p, false);
    let mut browser = TcpStream::connect(&tunnel.address).unwrap();
    let (mut worker, _) = eventually(|| tunnel.bridge.accept().ok());
    // macOS can inherit the listener's nonblocking mode on an accepted socket.
    // Use blocking reads with a timeout on both sides of the test.
    worker.set_nonblocking(false).unwrap();
    let limit = Some(Duration::from_secs(3));
    browser.set_read_timeout(limit).unwrap();
    worker.set_read_timeout(limit).unwrap();
    let mut bytes = [0; 3];
    browser.write_all(b"GET").unwrap();
    worker.read_exact(&mut bytes).unwrap();
    assert_eq!(&bytes, b"GET");
    worker.write_all(b"200").unwrap();
    browser.read_exact(&mut bytes).unwrap();
    assert_eq!(&bytes, b"200");
    fs::remove_file(p.state().join("jobs/preview.json")).unwrap();
    tunnel.finish(0);
    assert_eq!(browser.read(&mut bytes).unwrap(), 0);
}

#[test]
fn reconnect_and_cancel_leave_the_service_and_other_tunnels_running() {
    let p = fixture();
    Tunnel::open(&p, true).finish(1);
    let mut first = Tunnel::open(&p, false);
    let second = Tunnel::open(&p, false);
    drop(first.cli.stdin.take()); // The Mac app closed the preview.
    first.finish(0);
    assert!(TcpStream::connect(&second.address).is_ok());
    // SAFETY: this direct child has not been reaped. The PID is still reserved.
    assert_eq!(
        unsafe { libc::kill(second.cli.id() as i32, libc::SIGINT) },
        0
    );
    second.finish(130);
    assert!(p.state().join("jobs/preview.json").exists());
}
