//! The NAFTX Code daemon.

use std::process::ExitCode;

use naftx_protocol::discovery;
use naftx_protocol::server;

const USAGE: &str = "usage: naftxd [--port <port>]";

fn parse_port(args: &[String]) -> Option<u16> {
    match args {
        [] => Some(discovery::default_port()),
        [flag, port] if flag == "--port" => port.parse().ok(),
        _ => None,
    }
}

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let Some(port) = parse_port(&args) else {
        eprintln!("{USAGE}");
        return ExitCode::from(2);
    };
    let Some(home) = discovery::home_dir() else {
        eprintln!("naftxd: could not determine a home directory; set NAFTX_HOME");
        return ExitCode::FAILURE;
    };
    match server::run_blocking(&home, port) {
        Ok(()) => ExitCode::SUCCESS,
        Err(err) => {
            eprintln!("naftxd: {err}");
            ExitCode::FAILURE
        }
    }
}
