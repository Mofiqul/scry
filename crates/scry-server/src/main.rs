//! `scry-server`: the headless server for remote hosts (client-server.md 6). Locally the app runs
//! the same library as `scry --server-daemon`.
//!
//! - `--daemon`: serve on the socket until stopped or idle
//! - `--stdio`: what `ssh` runs: connect to the daemon (starting it) and relay stdin/stdout

use std::path::PathBuf;
use std::process::ExitCode;

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let socket = args.iter().position(|a| a == "--socket").and_then(|i| args.get(i + 1)).map(PathBuf::from);
    match args.first().map(String::as_str) {
        Some("--version") => {
            println!("scry-server {} (protocol {})", scry_proto::VERSION, scry_proto::PROTOCOL_VERSION);
            ExitCode::SUCCESS
        }
        Some("--stdio") => {
            let Some(socket) = socket.or_else(scry_server::socket_path) else {
                eprintln!("scry-server: no socket path (set HOME or pass --socket)");
                return ExitCode::FAILURE;
            };
            match scry_server::run_stdio(&socket) {
                Ok(()) => ExitCode::SUCCESS,
                Err(e) => {
                    eprintln!("scry-server: {e}");
                    ExitCode::FAILURE
                }
            }
        }
        Some("--daemon") => {
            let Some(socket) = socket.or_else(scry_server::socket_path) else {
                eprintln!("scry-server: no socket path (set HOME or pass --socket)");
                return ExitCode::FAILURE;
            };
            match scry_server::run_daemon(&socket) {
                Ok(()) => ExitCode::SUCCESS,
                Err(e) => {
                    eprintln!("scry-server: {e}");
                    ExitCode::FAILURE
                }
            }
        }
        _ => {
            eprintln!("usage: scry-server --daemon | --stdio [--socket PATH] | --version");
            ExitCode::FAILURE
        }
    }
}
