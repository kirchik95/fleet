//! Worker-side Fleet agent. Only monitoring goes through the socket.
//! Job helpers run as independent processes with their own lifetime.
mod monitor;
mod runtime;
mod service;

use anyhow::{Context, Result, bail, ensure};
use std::process::ExitCode;

const VERSION: &str = env!("CARGO_PKG_VERSION");
const PROTOCOL: &str = "1";

#[tokio::main(flavor = "current_thread")]
async fn main() -> Result<ExitCode> {
    let args: Vec<_> = std::env::args().skip(1).collect();
    let args: Vec<_> = args.iter().map(String::as_str).collect();
    match args.as_slice() {
        ["--version"] => println!("fleet-agent {VERSION}"),
        ["protocol"] => println!("{PROTOCOL}"),
        ["supervise", limit, pgid, command] => {
            let seconds = limit.parse::<u64>().context("Invalid time limit")?;
            return runtime::supervise(seconds, pgid, command).await;
        }
        ["artifacts", path] => {
            let files = runtime::artifacts(path.as_ref())?;
            println!("{}", serde_json::to_string(&files)?);
        }
        ["stream", version] => {
            ensure!(*version == PROTOCOL, "Unsupported Fleet protocol");
            service::Agent::new()?.relay().await?;
        }
        ["serve"] => service::Agent::new()?.serve().await?,
        [action @ ("start" | "stop" | "status" | "restart")] => {
            let info = service::Agent::new()?.control(action).await?;
            println!("{info}");
        }
        _ => bail!("Usage: fleet-agent start | stop | restart | status | serve | --version"),
    }
    Ok(ExitCode::SUCCESS)
}
