//! The NAFTX Code daemon.

use std::process::ExitCode;

use naftx_protocol::discovery;
use naftx_protocol::server;

const USAGE: &str = "usage: naftxd [--port <port>] [--managed]";

struct Options {
    port: u16,
    /// Passed by clients that start the daemon themselves: stop with the apps.
    managed: bool,
}

fn parse(args: &[String]) -> Option<Options> {
    let mut options = Options {
        port: discovery::default_port(),
        managed: false,
    };
    let mut args = args.iter();
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--managed" => options.managed = true,
            "--port" => options.port = args.next()?.parse().ok()?,
            _ => return None,
        }
    }
    Some(options)
}

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let Some(options) = parse(&args) else {
        eprintln!("{USAGE}");
        return ExitCode::from(2);
    };
    let Some(home) = discovery::home_dir() else {
        eprintln!("naftxd: could not determine a home directory; set NAFTX_HOME");
        return ExitCode::FAILURE;
    };
    match server::run_blocking(&home, options.port, options.managed) {
        Ok(()) => ExitCode::SUCCESS,
        Err(err) => {
            eprintln!("naftxd: {err}");
            ExitCode::FAILURE
        }
    }
}
