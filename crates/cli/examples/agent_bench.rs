//! Repeatable CLI benchmark. Supply a directory containing fleet and fleet-agent.
//! The executable doubles as a metered, local SSH transport in a private worker home.
use anyhow::{Context, Result, ensure};
use serde_json::{Value, json};
use std::fs::{self, OpenOptions};
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::thread;
use std::time::{Duration, Instant};

fn count(dir: &Path, kind: &str, size: usize) -> Result<()> {
    let line = format!("{kind} {size}\n");
    OpenOptions::new()
        .create(true)
        .append(true)
        .open(dir.join("traffic"))?
        .write_all(line.as_bytes())?;
    Ok(())
}

fn pipe(dir: &Path, mut from: impl Read, mut to: impl Write) -> Result<()> {
    let mut buffer = [0; 16384];
    loop {
        let n = from.read(&mut buffer)?;
        if n == 0 {
            return Ok(());
        }
        count(dir, "bytes", n)?;
        to.write_all(&buffer[..n])?;
        to.flush()?;
    }
}

fn transport(root: PathBuf) -> Result<()> {
    let args: Vec<_> = std::env::args().collect();
    ensure!(
        args.len() >= 3 && args[args.len() - 2] == "bench",
        "unexpected SSH target"
    );
    let script = args.last().unwrap();
    count(&root, "ssh", script.len())?;
    let home = root.join("worker");
    let mut child = Command::new("/bin/sh")
        .args(["-c", script])
        .current_dir(&home)
        .env("HOME", &home)
        .env_remove("FLEET_BENCH_SSH")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()?;
    if script.ends_with(" stream 1") {
        fs::write(root.join("relay.pid"), child.id().to_string())?;
    }
    let input = child.stdin.take().unwrap();
    let dir = root.clone();
    thread::spawn(move || {
        let _ = pipe(&dir, io::stdin().lock(), input);
    });
    let err = child.stderr.take().unwrap();
    let dir = root.clone();
    let errors = thread::spawn(move || pipe(&dir, err, io::stderr().lock()));
    pipe(&root, child.stdout.take().unwrap(), io::stdout().lock())?;
    errors.join().unwrap()?;
    std::process::exit(child.wait()?.code().unwrap_or(1))
}

struct Fixture {
    tmp: tempfile::TempDir,
    cli: PathBuf,
}

impl Fixture {
    fn new(bin: &Path) -> Result<Self> {
        let tmp = tempfile::Builder::new()
            .prefix("fb-")
            .tempdir_in(Path::new("/tmp").canonicalize()?)?;
        let root = tmp.path();
        let home = root.join("worker");
        let target = home.join(".local/share/fleet/agent");
        fs::create_dir_all(&target)?;
        fs::copy(bin.join("fleet-agent"), target.join("fleet-agent"))?;
        fs::write(
            root.join("hosts.json"),
            r#"[{"name":"bench","ssh":"bench","max_jobs":2}]"#,
        )?;
        let state = home.join(".local/state/fleet");
        for name in ["jobs", "results", "logs", "out/sample"] {
            fs::create_dir_all(state.join(name))?;
        }
        let job = json!({"id":"sample","label":"build","cmd":"cargo test","started_at":100,"finished_at":101,"exit_code":0,"duration_s":1,"artifacts":[]});
        fs::write(state.join("results/sample.json"), job.to_string())?;
        fs::write(state.join("logs/sample.log"), "line\n".repeat(4096))?;
        let mut history = String::new();
        for n in 0..12 {
            let mut item = job.clone();
            item["id"] = json!(format!("old-{n}"));
            history.push_str(&format!("{item}\n"));
        }
        fs::write(state.join("history.jsonl"), history)?;
        Ok(Self {
            tmp,
            cli: bin.join("fleet"),
        })
    }

    fn call(&self, args: &[&str]) -> Result<Vec<u8>> {
        let home = self.tmp.path();
        let output = Command::new(&self.cli)
            .args(args)
            .current_dir(home)
            .env_clear()
            .env("HOME", home)
            .env("PATH", "/usr/bin:/bin:/usr/sbin:/sbin")
            .env("FLEET_CONFIG", home.join("hosts.json"))
            .env("FLEET_STATE_DIR", home.join("state"))
            .env("FLEET_SESSION", "agent-bench")
            .env("FLEET_BENCH_SSH", home)
            .env("FLEET_SSH", std::env::current_exe()?)
            .env("DOCKER_HOST", "unix:///nonexistent-benchmark.sock")
            .output()?;
        ensure!(output.status.success(), "{args:?} {output:?}");
        Ok(output.stdout)
    }

    fn json(&self, args: &[&str]) -> Result<Value> {
        Ok(serde_json::from_slice(&self.call(args)?)?)
    }

    fn measure(&self, args: &[&str], runs: usize) -> Result<Value> {
        let warm = self.call(args)?;
        if args[0] == "logs" {
            ensure!(warm == "line\n".repeat(20).as_bytes());
        } else {
            let data: Value = serde_json::from_slice(&warm)?;
            ensure!(data["ok"] == true);
            match args[0] {
                "jobs" => ensure!(
                    data["hosts"][0]["history"]
                        .as_array()
                        .is_some_and(|h| h.len() == 3)
                ),
                "wait" => ensure!(data["status"] == "finished"),
                "status" => ensure!(data["hosts"][0]["transport"] == "daemon"),
                "pull" => ensure!(data["files"] == 0),
                _ => {}
            }
        }
        let path = self.tmp.path().join("traffic");
        let offset = fs::metadata(&path)?.len() as usize;
        let mut samples = Vec::new();
        let cpu = child_cpu_ms()?;
        for _ in 0..runs {
            let now = Instant::now();
            let output = self.call(args)?;
            samples.push(now.elapsed().as_micros() as u64);
            if args[0] == "logs" {
                ensure!(output == warm, "inconsistent log output");
            } else {
                let data: Value = serde_json::from_slice(&output)?;
                ensure!(data["ok"] == true, "failed benchmark call");
                if args[0] == "jobs" {
                    ensure!(
                        data["hosts"][0]["history"]
                            .as_array()
                            .is_some_and(|r| r.len() == 3),
                        "missing jobs"
                    );
                }
            }
        }
        let cpu = child_cpu_ms()? - cpu;
        let mut bytes = 0;
        let mut calls = 0;
        for row in fs::read_to_string(path)?[offset..].lines() {
            let (kind, n) = row.split_once(' ').context("meter")?;
            bytes += n.parse::<u64>()?;
            calls += u32::from(kind == "ssh");
        }
        samples.sort_unstable();
        Ok(
            json!({"p50_us":samples[(runs-1)/2],"p95_us":samples[(runs*95).div_ceil(100)-1],
          "client_cpu_ms":cpu,"ssh_calls":calls,"payload_bytes":bytes}),
        )
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = self.call(&["daemon", "stop"]);
        let _ = self.call(&["agent", "stop", "bench"]);
    }
}

fn child_cpu_ms() -> Result<f64> {
    let mut stats = std::mem::MaybeUninit::uninit();
    // SAFETY: getrusage initializes the struct on success.
    let stats = unsafe {
        ensure!(libc::getrusage(libc::RUSAGE_CHILDREN, stats.as_mut_ptr()) == 0);
        stats.assume_init()
    };
    Ok([stats.ru_utime, stats.ru_stime]
        .iter()
        .map(|t| t.tv_sec as f64 * 1000. + t.tv_usec as f64 / 1000.)
        .sum())
}

fn rss_kib(pid: u64) -> Result<u64> {
    let out = Command::new("ps")
        .args(["-o", "rss=", "-p", &pid.to_string()])
        .output()?;
    Ok(String::from_utf8(out.stdout)?.trim().parse()?)
}

fn main() -> Result<()> {
    if let Some(dir) = std::env::var_os("FLEET_BENCH_SSH") {
        return transport(dir.into());
    }
    let bin = PathBuf::from(
        std::env::args_os()
            .nth(1)
            .context("usage: agent_bench BIN_DIR [runs]")?,
    )
    .canonicalize()?;
    let runs = std::env::args()
        .nth(2)
        .unwrap_or_else(|| "20".into())
        .parse::<usize>()?;
    ensure!((1..=1000).contains(&runs));
    let f = Fixture::new(&bin)?;
    let agent = f.json(&["agent", "start", "bench", "--json"])?;
    let daemon = f.json(&["daemon", "start", "--json"])?;
    let start = Instant::now();
    while f.json(&["daemon", "status", "--json"])?["workers"][0]["connected"] != true {
        ensure!(
            start.elapsed() < Duration::from_secs(12),
            "daemon did not connect"
        );
        thread::sleep(Duration::from_millis(50));
    }
    let mut report = json!({"version":daemon["version"],"runs":runs});
    for args in [
        &["status", "bench", "--json"][..],
        &["jobs", "bench", "--history", "3", "--json"],
        &["logs", "bench", "sample", "-n", "20"],
        &["wait", "bench", "sample", "--json"],
        &["pull", "bench", "sample", "--json"],
        &[
            "run",
            "--host",
            "bench",
            "--no-profile",
            "--no-rex",
            "--json",
            "--",
            "true",
        ],
    ] {
        report[args[0]] = f.measure(args, runs)?;
    }
    let status = f.json(&["daemon", "status", "--json"])?;
    let worker = &status["workers"][0];
    ensure!(
        worker["connected"] == true && worker["retries"] == 0,
        "observer disconnected during benchmark: {worker}"
    );
    report["rpc_requests"] = worker["rpc_requests"].clone();
    report["rx_bytes"] = worker["rx_bytes"].clone();
    report["saved_bytes"] = worker["saved_bytes"].clone();
    report["agent_version"] = agent["version"].clone();
    let relay = fs::read_to_string(f.tmp.path().join("relay.pid"))?.parse::<u64>()?;
    report["relay_rss_kib"] = json!(rss_kib(relay)?);
    report["daemon_rss_kib"] = json!(rss_kib(daemon["pid"].as_u64().context("daemon pid")?)?);
    report["agent_rss_kib"] = json!(rss_kib(agent["pid"].as_u64().context("agent pid")?)?);
    println!("{}", serde_json::to_string_pretty(&report)?);
    Ok(())
}
