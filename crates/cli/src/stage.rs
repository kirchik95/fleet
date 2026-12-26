//! The launch schema travels on stdin of a dedicated SSH command only. Both sides
//! use the same admission lock, slot rules and runner template during a rolling upgrade.
use anyhow::{Context, Result, ensure};
use fleet_core::monitor::daemon::protocol::validate_id;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::BTreeMap;
use std::io::Read;

pub(crate) const MAX_BYTES: usize = 1024 * 1024;

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Stage {
    pub meta: Value,
    pub command: String,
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
                ("helpers", supervise() + &artifacts()),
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
pub fn nonce(bytes: usize) -> Result<String> {
    let mut random = vec![0u8; bytes];
    std::fs::File::open("/dev/urandom")?.read_exact(&mut random)?;
    Ok(random.into_iter().map(|b| format!("{b:02x}")).collect())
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
