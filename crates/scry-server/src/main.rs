//! `scry-server`: the headless server for remote hosts (client-server.md 6). Locally the app runs
//! the same library as `scry --server-daemon`.
//!
//! - `--daemon`: serve on the socket until stopped or idle
//! - `--stdio`: what `ssh` runs: connect to the daemon (starting it) and relay stdin/stdout
//! - `--listen tailscale [--port N]`: relay this machine's own Tailscale user to the daemon
//! - `install-service [--port N]` / `uninstall-service`: run the listener at login

use std::path::PathBuf;
use std::process::ExitCode;

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let option = |name: &str| args.iter().position(|a| a == name).and_then(|i| args.get(i + 1)).cloned();
    let socket = option("--socket").map(PathBuf::from);
    let port = match option("--port").map(|p| p.parse::<u16>()) {
        None => scry_server::tailscale::DEFAULT_PORT,
        Some(Ok(port)) => port,
        Some(Err(_)) => {
            eprintln!("scry-server: --port takes a port number");
            return ExitCode::FAILURE;
        }
    };
    let report = |result: Result<String, String>| match result {
        Ok(message) => {
            println!("{message}");
            ExitCode::SUCCESS
        }
        Err(e) => {
            eprintln!("scry-server: {e}");
            ExitCode::FAILURE
        }
    };
    match args.first().map(String::as_str) {
        Some("--version") => {
            println!("scry-server {} (protocol {})", scry_proto::VERSION, scry_proto::PROTOCOL_VERSION);
            ExitCode::SUCCESS
        }
        Some("--listen") => {
            if args.get(1).map(String::as_str) != Some("tailscale") {
                eprintln!("scry-server: --listen takes `tailscale`");
                return ExitCode::FAILURE;
            }
            let Some(socket) = socket.or_else(scry_server::socket_path) else {
                eprintln!("scry-server: no socket path (set HOME or pass --socket)");
                return ExitCode::FAILURE;
            };
            report(scry_server::tailscale::run_listener(port, &socket).map(|()| String::new()))
        }
        Some("install-service") => report(scry_server::tailscale::install_service(port)),
        Some("uninstall-service") => report(scry_server::tailscale::uninstall_service()),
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
            eprintln!("usage: scry-server --daemon | --stdio [--socket PATH] | --listen tailscale [--port N] | install-service [--port N] | uninstall-service | --version");
            ExitCode::FAILURE
        }
    }
}
