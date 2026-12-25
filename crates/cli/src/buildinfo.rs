//! What this executable was built from. `--version` stays the bare version,
//! because the install scripts compare that line.
use serde_json::{Value, json};

/// A release build passes its commit in `FLEET_BUILD_COMMIT`. Other builds have none.
fn commit() -> Option<&'static str> {
    option_env!("FLEET_BUILD_COMMIT")
        .map(str::trim)
        .filter(|commit| !commit.is_empty())
}

/// The platform as the agent directories of a release name it, such as `macos-arm64`.
fn platform() -> String {
    let arch = match std::env::consts::ARCH {
        "aarch64" => "arm64",
        other => other,
    };
    format!("{}-{arch}", std::env::consts::OS)
}

pub fn report() -> Value {
    json!({"version": env!("CARGO_PKG_VERSION"), "commit": commit(), "platform": platform()})
}
