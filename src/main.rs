mod bwrap;
mod cli;
mod commands;
mod config;
mod definitions;
mod etc;
mod mounts;
mod sandbox;
mod state;
mod uid;

use std::os::unix::process::ExitStatusExt;
use std::process::ExitStatus;

use anyhow::Result;
use cli::Cli;
use config::Tables;
use sandbox::Host;

fn run() -> Result<ExitStatus> {
    let host = Host::detect()?;
    let Tables {
        mut mounts,
        state,
        commands,
    } = host.config_tables()?;
    let cli = Cli::parse(&commands::resolve(commands)?);
    mounts.extend(cli.mounts);
    sandbox::run(host, mounts, state, cli.command)
}

fn main() {
    let status = match run() {
        Ok(s) => s,
        Err(e) => {
            eprintln!("yolo: {e:#}");
            std::process::exit(1);
        }
    };

    // Match bash convention: signal-killed processes exit with 128 + signal number
    std::process::exit(
        status
            .code()
            .unwrap_or_else(|| status.signal().map_or(1, |s| 128 + s)),
    );
}
