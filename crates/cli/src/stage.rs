//! The launch schema travels on stdin of a dedicated SSH command only. Both sides
//! use the same admission lock, slot rules and runner template during a rolling upgrade.
use anyhow::{Context, Result, ensure};
use fleet_core::monitor::daemon::protocol::validate_id;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::BTreeMap;
use std::io::Read;

pub(crate) const MAX_BYTES: usize = 1024 * 1024;

/// Two builds with the same version can still ship different launch templates.
pub(crate) fn exclusive_capability() -> String {
    use sha2::{Digest, Sha256};
    let mut digest = Sha256::new();
    for template in [
        include_str!("worker/stage.sh"),
        include_str!("worker/runner.sh"),
        include_str!("worker/supervise.sh"),
        include_str!("worker/artifacts.sh"),
        include_str!("worker/cargo.sh"),
        include_str!("worker/yarn.sh"),
    ] {
        digest.update(template.as_bytes());
        digest.update([0]);
    }
    format!(
        "fleet-agent {} stage 1 exclusive {}",
        env!("CARGO_PKG_VERSION"),
        hex(digest.finalize())
    )
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Stage {
    pub meta: Value,
    pub command: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub capture_excludes: Option<Vec<String>>,
    pub max_jobs: u32,
    pub force: bool,
    pub detach: bool,
    pub work: String,
    pub remove: bool,
    pub cache: bool,
    pub timeout: u64,
    pub env: BTreeMap<String, String>,
}

impl Stage {
    /// Only the version-checked helper may take the entire worker on the compact path.
    /// Force, named reservations and capture keep the bundled admission script.
    pub fn compact_exclusive(&self) -> bool {
        self.meta["exclusive"] == true
            && !self.force
            && self.meta.get("locks").is_none()
            && self.capture_excludes.is_none()
            && self.meta["capture_changes"] != true
    }

    fn environment(&self) -> Result<String> {
        let mut lines = String::new();
        if self.cache {
            for (key, dir) in [
                ("BUNDLE_PATH", "bundle"),
                ("npm_config_cache", "npm"),
                ("UV_CACHE_DIR", "uv"),
                ("PIP_CACHE_DIR", "pip"),
            ] {
                lines.push_str(&format!("mkdir -p \"$HOME/fleet-cache/{dir}\"\nexport {key}=\"${{{key}:-$HOME/fleet-cache/{dir}}}\"\n"));
            }
        }
        Ok(lines + &self.exports("")?)
    }

    /// Export lines for the profile variables with this prefix.
    fn exports(&self, prefix: &str) -> Result<String> {
        let mut lines = String::new();
        for (k, v) in self.env.iter().filter(|(k, _)| k.starts_with(prefix)) {
            validate_env(k, v)?;
            lines.push_str(&format!("export {k}={}\n", quote(v)));
        }
        Ok(lines)
    }

    /// The job's shell text. The cache leases are a part of it, so `fleet kill` and the time limit cover them.
    fn job(&self) -> String {
        if !self.cache {
            return self.command.clone();
        }
        let mut job = include_str!("worker/yarn.sh").to_owned();
        if self.remove {
            let project = slug(self.meta["project"].as_str().unwrap_or("default"), 80);
            job.push_str(include_str!("worker/cargo.sh"));
            job.push_str(&format!("__fleet_cargo {project}\n"));
        }
        job + &self.command
    }

    pub fn render(&self) -> Result<String> {
        let meta = &self.meta;
        let id = meta["id"].as_str().context("Missing job ID")?;
        validate_id(id)?;
        let locks = match meta.get("locks") {
            None => String::new(),
            Some(raw) => {
                let names: Vec<String> =
                    serde_json::from_value(raw.clone()).context("Invalid locks list")?;
                ensure!(!names.is_empty(), "Empty locks list");
                validate_locks(&names)?;
                names.join(" ")
            }
        };
        let exclusive = u8::from(
            meta["exclusive"]
                .as_bool()
                .context("Missing exclusive flag")?,
        )
        .to_string();
        let force = u8::from(self.force).to_string();
        // Save the original directories before exporting any profile variables.
        let supervisor = if let Some(excludes) = &self.capture_excludes {
            ensure!(
                meta["capture_changes"] == true && !self.work.is_empty(),
                "Missing capture metadata"
            );
            format!(
                r#"readonly __fleet_work="$WORK_DIR" __fleet_out="$OUT_DIR"
fl_supervise() {{
  "$__fleet_agent" capture-changes "$__fleet_work" "$__fleet_out" {} "$@"
}}
"#,
                quote(&serde_json::to_string(excludes)?)
            )
        } else {
            supervise()
        };
        let wrapper = expand(
            include_str!("worker/runner.sh"),
            &[
                ("q_job_id", quote(id)),
                ("q_locks", quote(&locks)),
                ("excl_flag", exclusive.clone()),
                ("force_flag", force.clone()),
                ("q_work", quote(&self.work)),
                ("rm_flag", u8::from(self.remove).to_string()),
                ("limit_s", self.timeout.to_string()),
                ("q_meta", quote(&meta.to_string())),
                ("q_cwd", quote(meta["cwd"].as_str().unwrap_or(""))),
                ("env_block", self.environment()?),
                // Cleanup removes the job's containers, so it needs the same Docker.
                ("docker_env", self.exports("DOCKER_")?),
                ("q_cmd", quote(&self.job())),
                ("helpers", supervisor + &artifacts()),
            ],
        )?;
        let mut reserve = meta.clone();
        reserve["pending"] = true.into();
        let runner = format!("\"$LDIR/{id}.run.sh\"");
        let mut stage = expand(
            include_str!("worker/stage.sh"),
            &[
                ("force_flag", force),
                ("excl_flag", exclusive),
                ("max_jobs", self.max_jobs.max(1).to_string()),
                ("q_job_id", quote(id)),
                ("q_locks", quote(&locks)),
                ("q_reserve_meta", quote(&reserve.to_string())),
                ("remote_out", format!("\"$STATE/out/{id}\"")),
                ("remote_starting", format!("\"$JDIR/{id}.starting\"")),
                ("remote_runner", runner),
                ("eof_tok", format!("__FLEET_EOF_{}__", nonce(16)?)),
                ("wrapper", wrapper),
            ],
        )?;
        if self.detach {
            stage.push_str(&detach(id));
        }
        Ok(stage)
    }
}

// A regular background shell inherits ignored SIGINT and SIGQUIT. Bash job control
// keeps the default handlers for workers running without a native supervisor.
pub(crate) fn detach(id: &str) -> String {
    let script = r#"set -m; ( trap "" HUP; exec /bin/sh "$1" ) </dev/null >/dev/null 2>&1 &"#;
    format!(
        "/bin/bash -c {} fleet-detach \"$HOME/.local/state/fleet/logs/{id}.run.sh\"\n",
        quote(script)
    )
}

// Single pass. A placeholder-like value inside a user command is literal.
fn expand(template: &str, values: &[(&str, String)]) -> Result<String> {
    let mut s = String::new();
    for (i, piece) in template.split("@@").enumerate() {
        if i % 2 == 0 {
            s.push_str(piece)
        } else {
            let (_, value) = values
                .iter()
                .find(|(k, _)| *k == piece)
                .with_context(|| format!("Missing field {piece}"))?;
            s.push_str(value);
        }
    }
    Ok(s)
}

pub fn quote(s: &str) -> String {
    format!("'{}'", s.replace('\'', "'\"'\"'"))
}
pub(crate) fn hex(bytes: impl AsRef<[u8]>) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let bytes = bytes.as_ref();
    let mut out = String::with_capacity(bytes.len() * 2);
    for &b in bytes {
        out.push(HEX[(b >> 4) as usize] as char);
        out.push(HEX[(b & 0x0f) as usize] as char);
    }
    out
}
pub fn nonce(bytes: usize) -> Result<String> {
    let mut random = vec![0u8; bytes];
    std::fs::File::open("/dev/urandom")?.read_exact(&mut random)?;
    Ok(hex(random))
}

pub(crate) fn validate_env(key: &str, value: &str) -> Result<()> {
    ensure!(
        key.as_bytes()
            .first()
            .is_some_and(|c| c.is_ascii_alphabetic() || *c == b'_')
            && key.bytes().all(|c| c.is_ascii_alphanumeric() || c == b'_'),
        "Invalid env key"
    );
    ensure!(!value.contains('\0'), "NUL in env");
    Ok(())
}

// Validate the full set again because the agent can receive a Stage from another client.
pub(crate) fn validate_locks(names: &[String]) -> Result<()> {
    ensure!(
        fleet_core::monitor::valid_locks(names),
        "Use up to 16 unique resource locks matching [a-z0-9][a-z0-9._-]{{0,63}}"
    );
    Ok(())
}

pub(crate) fn slug(s: &str, limit: usize) -> String {
    // The worker also derives a cache name from the project. Keep regex out of its launch path.
    let mut cleaned = String::new();
    let mut separator = false;
    for c in s.chars() {
        if c.is_ascii_alphanumeric() || matches!(c, '_' | '-') {
            if separator {
                cleaned.push('-');
            }
            cleaned.push(c);
            separator = false;
        } else {
            separator = true;
        }
    }
    let slug = cleaned.trim_matches('-');
    if slug.is_empty() {
        "job".into()
    } else {
        slug.chars().take(limit).collect()
    }
}

/// A stopped monitor still provides local job helpers. There is no job RPC on its socket.
fn helper(name: &str, fallback: &str) -> String {
    // Find the agent before the project can change HOME.
    format!(
        r#"__fleet_agent="$HOME/.local/share/fleet/agent/fleet-agent"
fl_{name}() {{
  if [ -x "$__fleet_agent" ]; then
    "$__fleet_agent" {name} "$@"
  else
    /bin/bash -c {} fleet-{name} "$@"
  fi
}}
"#,
        quote(fallback)
    )
}

pub fn supervise() -> String {
    helper("supervise", include_str!("worker/supervise.sh"))
}
pub fn artifacts() -> String {
    helper("artifacts", include_str!("worker/artifacts.sh"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use std::process::Command;

    // Bash reports on a finished child as soon as it waits for another one. The slow `printf`
    // makes that happen before the supervisor waits for the job.
    #[test]
    fn the_fallback_supervisor_keeps_the_reports_of_bash_out_of_the_log() {
        let dir = tempfile::tempdir().unwrap();
        let slow = dir.path().join("slow");
        std::fs::write(
            &slow,
            "printf() { /bin/sleep 0.3; builtin printf \"$@\"; }\n",
        )
        .unwrap();
        let group = dir.path().join("group");
        let run = |limit: &str, group: &std::path::Path, command: &str| {
            let output = Command::new("/bin/bash")
                .args(["-c", include_str!("worker/supervise.sh"), "fleet", limit])
                .arg(group)
                .arg(command)
                .env("BASH_ENV", &slow)
                .output()
                .unwrap();
            let text = |bytes| String::from_utf8(bytes).unwrap();
            (
                output.status.code(),
                text(output.stdout),
                text(output.stderr),
            )
        };
        let ok = |code: i32, out: &str, err: &str| (Some(code), out.into(), err.into());
        for limit in ["0", "60"] {
            let command = "echo out; echo err >&2; exit 3";
            assert_eq!(run(limit, &group, command), ok(3, "out\n", "err\n"));
        }
        assert_eq!(
            run("1", &group, "sleep 30"),
            ok(124, "", "[fleet] timeout after 1 s\n")
        );
        assert_eq!(
            run("0", &dir.path().join("none/group"), "sleep 30"),
            ok(125, "", "[fleet] cannot record the process group\n")
        );
    }

    // A process that outlives the job can still replace its results.
    #[test]
    fn the_fallback_list_of_files_never_waits_for_a_replaced_file() {
        use sha2::{Digest, Sha256};
        let home = tempfile::tempdir().unwrap();
        let program = |name: &str, script: &str| {
            let file = home.path().join(name);
            std::fs::write(&file, format!("#!/bin/sh\n{script}\n")).unwrap();
            let mode = std::os::unix::fs::PermissionsExt::from_mode(0o755);
            std::fs::set_permissions(&file, mode).unwrap();
        };
        let bytes = b"\xc3\xa9\r\n\xff";
        let list = |change: &str, (key, value): (&str, &str)| {
            let out = home.path().join("out");
            let _ = std::fs::remove_dir_all(&out);
            std::fs::create_dir(&out).unwrap();
            for i in 0..9 {
                std::fs::write(out.join(format!("f{i}")), "old").unwrap();
            }
            std::fs::write(out.join("\u{e9}"), bytes).unwrap();
            std::fs::write(out.join("edge"), vec![1; 1 << 20]).unwrap();
            std::fs::write(out.join("large \\ \"\t\n"), vec![1; (1 << 20) + 1]).unwrap();
            // The change comes between the list and the first file.
            program(
                "find",
                &format!("/usr/bin/find \"$@\" > ../list\n{change}\ncat ../list"),
            );
            let mut child = Command::new("/bin/bash")
                .args(["-c", include_str!("worker/artifacts.sh"), "fleet"])
                .arg(&out)
                .env("PATH", format!("{}:/usr/bin:/bin", home.path().display()))
                .env(key, value)
                .stdout(std::process::Stdio::piped())
                .spawn()
                .unwrap();
            for _ in 0..600 {
                if child.try_wait().unwrap().is_some() {
                    let output = child.wait_with_output().unwrap();
                    return output.status.success().then(|| {
                        let mut files: Vec<Value> = serde_json::from_slice(&output.stdout).unwrap();
                        files.sort_by_key(|file| file["path"].as_str().unwrap().to_owned());
                        files
                    });
                }
                std::thread::sleep(std::time::Duration::from_millis(100));
            }
            // A writer that leaves ends every process that waits for the pipe.
            let mut pipe = std::fs::File::options();
            drop(pipe.read(true).write(true).open(out.join("f5")));
            panic!("The list waits after: {change}");
        };
        // Without perl the script reads one file after another.
        for perl in [true, false] {
            if !perl {
                program("perl", "exit 1");
            }
            for (change, text, env) in [
                (":", "old", ("PERL_UNICODE", "D")),
                (":", "old", ("PERL_UNICODE", "SDA")),
                (":", "old", ("PERL5OPT", "-CSD")),
                (":", "old", ("PERLIO", ":crlf")),
                ("echo newer > f5", "newer\n", ("LANG", "en_US.UTF-8")),
            ] {
                let files = list(change, env).unwrap();
                assert_eq!(files.len(), 12);
                for (path, data) in [
                    ("edge", vec![1; 1 << 20]),
                    ("f5", text.into()),
                    ("f8", "old".into()),
                    ("\u{e9}", bytes.to_vec()),
                    ("large \\ \"\t\n", vec![1; (1 << 20) + 1]),
                ] {
                    let sum = hex(Sha256::digest(&data));
                    let file = json!({"path":path,"size":data.len(),"sha256":sum});
                    assert!(files.contains(&file), "{perl} {change} {env:?} {file}");
                }
            }
            for change in [
                "rm f5",
                "rm f5; mkfifo f5",
                "rm f5; mkfifo pipe; ln -s pipe f5",
                "rm f5; ln -s f1 f5",
                "rm f5; ln -s /dev/zero f5",
            ] {
                assert!(list(change, ("LANG", "C")).is_none(), "{perl} {change}");
            }
        }
    }

    // The client names every one-off copy. The runner still refuses another name,
    // so a wrong launch description cannot remove a lasting copy.
    #[test]
    fn the_runner_removes_only_a_directory_with_the_name_of_a_one_off_copy() {
        let home = tempfile::tempdir().unwrap();
        let state = home.path().join(".local/state/fleet");
        for (id, name, removed) in [
            ("a", "repo-123456-0a1b", true),
            ("b", "repo", false),
            ("c", "repo-123456-0A1B", false),
            ("d", "repo-12345-0a1b", false),
        ] {
            let copy = home.path().join("fleet-work").join(name);
            std::fs::create_dir_all(&copy).unwrap();
            let stage = Stage {
                capture_excludes: None,
                meta: json!({"id": id, "exclusive": false}),
                command: "true".into(),
                max_jobs: 4,
                force: false,
                detach: false,
                work: format!("~/fleet-work/{name}"),
                remove: true,
                cache: false,
                timeout: 0,
                env: BTreeMap::new(),
            };
            let sh = |args: &[&str]| {
                let out = Command::new("/bin/sh")
                    .env_clear()
                    .env("HOME", home.path())
                    .env("PATH", "/usr/bin:/bin")
                    .args(args)
                    .output()
                    .unwrap();
                assert!(out.status.success(), "{id} {out:?}");
            };
            sh(&["-c", &stage.render().unwrap()]);
            let runner = state.join(format!("logs/{id}.run.sh"));
            sh(&[runner.to_str().unwrap()]);
            assert_eq!(copy.exists(), !removed, "{name}");
            let log = std::fs::read_to_string(state.join(format!("logs/{id}.log"))).unwrap();
            assert_eq!(log.contains("[fleet] Kept "), !removed, "{name} {log}");
        }
    }

    /// With some versions of mkdir two callers can both create one directory.
    /// The body stands in for such a program.
    fn fake_mkdir(bin: &std::path::Path, body: &str) {
        std::fs::create_dir_all(bin).unwrap();
        let file = bin.join("mkdir");
        std::fs::write(&file, format!("#!/bin/sh\n{body}\nexit 0\n")).unwrap();
        std::fs::set_permissions(&file, std::os::unix::fs::PermissionsExt::from_mode(0o755))
            .unwrap();
    }

    #[test]
    fn only_one_job_takes_the_main_yarn_cache() {
        use std::io::{BufRead, BufReader};
        let home = tempfile::tempdir().unwrap();
        let bin = home.path().join("bin");
        fake_mkdir(&bin, "/bin/mkdir \"$@\" 2>/dev/null");
        std::fs::write(home.path().join("yarn.lock"), "").unwrap();
        // Each job holds its cache until its input ends.
        let script = format!(
            "{}\necho \"$YARN_CACHE_FOLDER\"\nread -r _\n",
            include_str!("worker/yarn.sh")
        );
        let mut jobs = [0, 1].map(|_| {
            let mut job = Command::new("/bin/sh")
                .env_clear()
                .env("PATH", format!("{}:/usr/bin:/bin", bin.display()))
                .env("FLEET_OUT", home.path().join(".local/state/fleet/out/job"))
                .current_dir(home.path())
                .args(["-c", &script])
                .stdin(std::process::Stdio::piped())
                .stdout(std::process::Stdio::piped())
                .spawn()
                .unwrap();
            let mut cache = String::new();
            BufReader::new(job.stdout.take().unwrap())
                .read_line(&mut cache)
                .unwrap();
            (job, cache)
        });
        for (job, _) in &mut jobs {
            drop(job.stdin.take());
            job.wait().unwrap();
        }
        assert!(jobs[0].1.ends_with("/fleet-cache/yarn\n"), "{jobs:?}");
        assert_ne!(jobs[0].1, jobs[1].1);
        assert!(jobs[1].1.contains("/fleet-cache/yarn-"), "{jobs:?}");
    }

    #[test]
    fn only_one_job_builds_an_image() {
        let home = tempfile::tempdir().unwrap();
        let bin = home.path().join("bin");
        fake_mkdir(&bin, "/bin/mkdir \"$@\" 2>/dev/null");
        let docker = bin.join("docker");
        // A build lasts until the test allows it to finish.
        let fake = r#"#!/bin/sh
cd "$HOME" || exit 1
case "$1" in
  image) test -f built ;;
  build) echo build >> builds; until [ -f go ]; do sleep 0.05; done; : > built ;;
esac
"#;
        std::fs::write(&docker, fake).unwrap();
        std::fs::set_permissions(&docker, std::os::unix::fs::PermissionsExt::from_mode(0o755))
            .unwrap();
        std::fs::write(home.path().join("Dockerfile"), "FROM scratch\n").unwrap();
        let script = format!(
            "{}\n__fleet_image app Dockerfile",
            include_str!("worker/image.sh")
        );
        let read = |name: &str| std::fs::read_to_string(home.path().join(name)).unwrap_or_default();
        let start = |log: &str| {
            Command::new("/bin/sh")
                .env_clear()
                .env("HOME", home.path())
                .env("PATH", format!("{}:/usr/bin:/bin", bin.display()))
                .env("FLEET_OUT", home.path().join(".local/state/fleet/out/job"))
                .current_dir(home.path())
                .args(["-c", &script])
                .stdout(std::process::Stdio::null())
                .stderr(std::fs::File::create(home.path().join(log)).unwrap())
                .spawn()
                .unwrap()
        };
        let until = |ready: &dyn Fn() -> bool| {
            let end = std::time::Instant::now() + std::time::Duration::from_secs(20);
            while !ready() && std::time::Instant::now() < end {
                std::thread::sleep(std::time::Duration::from_millis(20));
            }
        };
        let mut first = start("first");
        until(&|| read("builds") == "build\n");
        let mut second = start("second");
        until(&|| read("second").contains("waiting") || read("builds") == "build\nbuild\n");
        std::fs::write(home.path().join("go"), "").unwrap();
        assert!(first.wait().unwrap().success(), "{}", read("first"));
        assert!(second.wait().unwrap().success(), "{}", read("second"));
        assert_eq!(read("builds"), "build\n", "{}", read("second"));
        let images = home.path().join(".local/state/fleet/images");
        assert_eq!(std::fs::read_dir(images).unwrap().count(), 1);
    }

    #[test]
    fn a_runner_does_not_take_the_exclusive_lock_of_another_job() {
        for taken in [false, true] {
            let home = tempfile::tempdir().unwrap();
            let state = home.path().join(".local/state/fleet");
            let lock = state.join("exclusive.lock");
            let stage = Stage {
                capture_excludes: None,
                meta: json!({"id": "a", "exclusive": true}),
                command: "touch \"$HOME/ran\"".into(),
                max_jobs: 4,
                force: false,
                detach: false,
                work: String::new(),
                remove: false,
                cache: false,
                timeout: 0,
                env: BTreeMap::new(),
            };
            let sh = |args: &[&str]| {
                Command::new("/bin/sh")
                    .env_clear()
                    .env("HOME", home.path())
                    .env("PATH", "/usr/bin:/bin")
                    .args(args)
                    .output()
                    .unwrap()
            };
            assert!(sh(&["-c", &stage.render().unwrap()]).status.success());
            // The reservation is gone, so the runner has to take the lock itself.
            std::fs::remove_dir_all(&lock).unwrap();
            if taken {
                // Another runner creates the same directory at the same moment.
                fake_mkdir(
                    &home.path().join(".local/share/mise/shims"),
                    r#"/bin/mkdir "$@" || exit
case "$1" in *exclusive.lock) echo b > "$1/job_id"; echo b > "$1/claim" ;; esac"#,
                );
            }
            let run = sh(&[state.join("logs/a.run.sh").to_str().unwrap()]);
            assert_eq!(
                run.status.code(),
                Some(if taken { 75 } else { 0 }),
                "{run:?}"
            );
            assert_eq!(home.path().join("ran").exists(), !taken);
            let owner = std::fs::read_to_string(lock.join("job_id")).ok();
            assert_eq!(owner.as_deref(), taken.then_some("b\n"));
        }
    }

    #[test]
    fn resource_names_are_unambiguous_shell_words() {
        validate_locks(&["db-2".into(), "0.redis_v1".into(), "x".repeat(64)]).unwrap();
        for bad in ["", "-db", ".db", "Db", "db x", "db\nx", "db*", "db/path"] {
            assert!(validate_locks(&[bad.into()]).is_err());
        }
        assert!(validate_locks(&["x".repeat(65)]).is_err());
        assert!(validate_locks(&["db".into(), "db".into()]).is_err());
        assert!(validate_locks(&(0..17).map(|i| i.to_string()).collect::<Vec<_>>()).is_err());
    }

    fn parses(shell: &str, name: &str, text: &str) {
        let out = Command::new(shell)
            .args(["-n", "-c", text])
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "{name}: {}",
            String::from_utf8_lossy(&out.stderr)
        );
    }

    // ShellCheck in CI reads the templates. This test reads what a worker receives:
    // the admission script, and the runner that travels inside it as quoted text.
    #[test]
    fn worker_scripts_have_valid_syntax() {
        let stage = Stage {
            capture_excludes: None,
            meta: json!({"id": "job", "exclusive": true, "locks": ["db"], "cwd": "~/x y",
                "project": "it's"}),
            command: "echo 'a b' \"$HOME\" @@q_cmd@@".into(),
            max_jobs: 2,
            force: true,
            detach: true,
            work: "~/fleet-work/x-000000-0000".into(),
            remove: true,
            cache: true,
            timeout: 5,
            env: BTreeMap::from([("DOCKER_HOST".into(), "it's".into())]),
        };
        let script = stage.render().unwrap();
        parses("/bin/sh", "stage.sh", &script);
        let mut lines = script.lines();
        let end = lines
            .find_map(|l| l.split_once("<<'").map(|(_, t)| t.trim_end_matches('\'')))
            .unwrap();
        let runner: Vec<_> = lines.take_while(|l| *l != end).collect();
        assert!(runner.iter().any(|l| l.contains("@@q_cmd@@")));
        assert!(runner.len() > 100);
        parses("/bin/sh", "runner.sh", &runner.join("\n"));

        parses(
            "/bin/bash",
            "supervise.sh",
            include_str!("worker/supervise.sh"),
        );
        parses(
            "/bin/bash",
            "artifacts.sh",
            include_str!("worker/artifacts.sh"),
        );
        for (name, text) in [
            ("base_apply.sh", include_str!("worker/base_apply.sh")),
            ("base_restore.sh", include_str!("worker/base_restore.sh")),
            ("base_seed.sh", include_str!("worker/base_seed.sh")),
            ("cargo.sh", include_str!("worker/cargo.sh")),
            (
                "cleanup_isolated.sh",
                include_str!("worker/cleanup_isolated.sh"),
            ),
            ("configure.sh", include_str!("worker/configure.sh")),
            ("directory.sh", include_str!("worker/directory.sh")),
            ("doctor.sh", include_str!("worker/doctor.sh")),
            ("exec.sh", include_str!("worker/exec.sh")),
            ("gc.sh", include_str!("worker/gc.sh")),
            ("image.sh", include_str!("worker/image.sh")),
            ("install-agent.sh", include_str!("worker/install-agent.sh")),
            ("kill.sh", include_str!("worker/kill.sh")),
            ("manifest.sh", include_str!("worker/manifest.sh")),
            ("prune.sh", include_str!("worker/prune.sh")),
            ("storage.sh", include_str!("worker/storage.sh")),
            ("toolchain.sh", include_str!("worker/toolchain.sh")),
            ("update-agent.sh", include_str!("worker/update-agent.sh")),
            ("watch.sh", include_str!("worker/watch.sh")),
            ("yarn.sh", include_str!("worker/yarn.sh")),
            ("probe.sh", include_str!("../../core/src/monitor/probe.sh")),
        ] {
            // The other modules fill these with one quoted word or a number.
            let filled: String = text
                .split("@@")
                .enumerate()
                .map(|(i, piece)| if i % 2 == 0 { piece } else { "0" })
                .collect();
            parses("/bin/sh", name, &filled);
        }
    }

    #[test]
    fn pending_resources_are_atomic_and_expire_with_the_start_marker() {
        let home = tempfile::tempdir().unwrap();
        let jobs = home.path().join(".local/state/fleet/jobs");
        // Stage only, without starting a runner. Exercise the gap before Rex
        // or the SSH fallback has claimed the marker.
        let reserve = |id: &str, locks: &[&str], force| {
            let stage = Stage {
                capture_excludes: None,
                meta: json!({"id": id, "exclusive": false, "locks": locks}),
                command: "true".into(),
                max_jobs: 4,
                force,
                detach: false,
                work: String::new(),
                remove: false,
                cache: false,
                timeout: 0,
                env: BTreeMap::new(),
            };
            Command::new("/bin/sh")
                .env_clear()
                .env("HOME", home.path())
                .env("PATH", "/usr/bin:/bin")
                .arg("-c")
                .arg(stage.render().unwrap())
                .output()
                .unwrap()
        };
        assert!(reserve("first", &["db", "cache"], false).status.success());
        let clash = reserve("other", &["db2", "cache"], true);
        assert_eq!(clash.status.code(), Some(75));
        assert!(String::from_utf8_lossy(&clash.stderr).contains("FLEET_LOCKED: resource cache"));
        assert!(!jobs.join("other.locks").exists());
        assert!(reserve("second", &["db2"], false).status.success());
        std::fs::write(jobs.join("first.starting"), "0").unwrap();
        assert!(reserve("third", &["db"], false).status.success());
        assert!(!jobs.join("first.locks").exists());
        assert!(!jobs.join("first.starting").exists());
    }
}
