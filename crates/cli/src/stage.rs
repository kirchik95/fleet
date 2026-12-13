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
        let mut lines = Vec::new();
        if self.cache {
            let project = slug(self.meta["project"].as_str().unwrap_or("default"), 80);
            for (key, dir) in [
                ("BUNDLE_PATH", "bundle"),
                ("npm_config_cache", "npm"),
                ("YARN_CACHE_FOLDER", "yarn"),
                ("UV_CACHE_DIR", "uv"),
                ("PIP_CACHE_DIR", "pip"),
                ("CARGO_TARGET_DIR", &format!("cargo-target/{project}")),
            ] {
                lines.push(format!("mkdir -p \"$HOME/fleet-cache/{dir}\"\nexport {key}=\"${{{key}:-$HOME/fleet-cache/{dir}}}\""));
            }
        }
        for (k, v) in &self.env {
            validate_env(k, v)?;
            lines.push(format!("export {k}={}", quote(v)));
        }
        Ok(lines.join("\n"))
    }

    pub fn render(&self) -> Result<String> {
        let meta = &self.meta;
        let id = meta["id"].as_str().context("Missing job ID")?;
        validate_id(id)?;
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
                ("excl_flag", exclusive.clone()),
                ("force_flag", force.clone()),
                ("q_work", quote(&self.work)),
                ("rm_flag", u8::from(self.remove).to_string()),
                ("limit_s", self.timeout.to_string()),
                ("q_meta", quote(&meta.to_string())),
                ("q_cwd", quote(meta["cwd"].as_str().unwrap_or(""))),
                ("env_block", self.environment()?),
                ("q_cmd", quote(&self.command)),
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
    format!(
        r#"fl_{name}() {{
  if [ -x "$HOME/.local/share/fleet/agent/fleet-agent" ]; then
    "$HOME/.local/share/fleet/agent/fleet-agent" {name} "$@"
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
