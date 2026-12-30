//! The only operations allowed on the shared, read-only SSH connection.
//! Version 1 observers continue to use blank heartbeats and snapshot frames.
use anyhow::{Result, ensure};
use serde::{Deserialize, Serialize};
use serde_json::Value;

pub mod wire;

pub const MAX_FRAME: u64 = 2 * 1024 * 1024;
pub const MAX_REQUEST: u64 = 4096;
pub const MAX_PENDING: usize = 16;
pub const MAX_WAIT_MS: u64 = 1000;

pub fn validate_id(id: &str) -> Result<()> {
    ensure!(
        id.len() <= 128
            && id.as_bytes().first().is_some_and(u8::is_ascii_alphanumeric)
            && id
                .bytes()
                .all(|c| c.is_ascii_alphanumeric() || b"._-".contains(&c)),
        "Invalid job_id: {id:?}"
    );
    Ok(())
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RequestFrame {
    pub seq: u64,
    pub query: ReadQuery,
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ResponseFrame {
    pub seq: u64,
    pub reply: ReadReply,
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "snake_case", deny_unknown_fields)]
pub enum ReadQuery {
    Jobs { history: usize },
    Exists { id: String },
    Tail { id: String, lines: u64 },
    Manifest { id: String },
    Files { id: String },
    Watch(WatchRequest),
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WatchRequest {
    pub id: String,
    pub stream: bool,
    pub offset: u64,
    pub start_tail: u64,
    pub tail: u64,
    pub wait_ms: u64,
    pub final_window: bool,
}

impl ReadQuery {
    pub fn validate(&self) -> Result<()> {
        match self {
            Self::Jobs { history } => ensure!(*history <= 512, "History too large"),
            Self::Watch(WatchRequest { id, wait_ms, .. }) => {
                validate_id(id)?;
                ensure!(*wait_ms <= MAX_WAIT_MS, "Watch window too long");
            }
            Self::Tail { id, .. }
            | Self::Manifest { id }
            | Self::Files { id }
            | Self::Exists { id } => validate_id(id)?,
        }
        Ok(())
    }
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FileInfo {
    pub mode: u32,
    pub mtime: u64,
    pub nsec: u32,
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum ReadReply {
    Jobs {
        active: Vec<Value>,
        history: Vec<Value>,
        now: i64,
    },
    Exists {
        found: bool,
    },
    Tail {
        base64: String,
    },
    Manifest {
        job: Value,
    },
    /// The manifest, the attributes of its files and their contents, all in one order.
    Files {
        job: Value,
        files: Vec<FileInfo>,
        base64: String,
    },
    Progress {
        job: Option<Value>,
        base64: String,
        offset: u64,
        elapsed_s: Option<i64>,
    },
    Unavailable,
}

impl ReadReply {
    pub fn available(&self) -> bool {
        !matches!(self, Self::Unavailable)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn restrict_read_requests() {
        for input in [
            r#"{"op":"run","command":"true"}"#,
            r#"{"op":"tail","id":"a","lines":1,"path":"/tmp/test"}"#,
            r#"{"op":"manifest","id":"../x"}"#,
            r#"{"op":"files","id":"../x"}"#,
            r#"{"op":"files","id":"a","path":"b"}"#,
            r#"{"op":"jobs","history":999999}"#,
        ] {
            assert!(!serde_json::from_str::<ReadQuery>(input).is_ok_and(|q| q.validate().is_ok()));
        }
    }
}
