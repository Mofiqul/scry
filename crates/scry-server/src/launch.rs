//! Reaching a server on another machine (client-server.md 6.2): the client side of `ssh`. Checks
//! the host for the matching `scry-server`, uploads it if it's missing, then runs it with
//! `--stdio` and hands back the byte streams, positioned just after the greeting.
//!
//! Lives here rather than in the app so it can be tested against the real binary, with a local
//! shell standing in for `ssh`.

use std::io::{BufRead, BufReader, Read, Write};
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};
use std::sync::{Arc, Mutex};

use scry_proto::{PROTOCOL_VERSION, STDIO_GREETING, VERSION};

/// How commands reach the other machine.
#[derive(Debug, Clone)]
pub enum Transport {
    /// `ssh` to a destination (`host`, `user@host`, an SSH config alias), with any extra `ssh`
    /// options (the app passes none: the user's SSH config decides; tests name a key).
    Ssh { destination: String, options: Vec<String> },
    /// A local `/bin/sh` with extra environment (tests stand it in for `ssh`).
    Shell { env: Vec<(String, String)> },
}

impl Transport {
    /// A command running the POSIX shell `script` on the machine.
    fn command(&self, script: &str) -> Command {
        match self {
            Transport::Ssh { destination, options } => {
                let mut command = Command::new("ssh");
                // No prompts (there's no terminal to answer them in); `--` so a destination can't
                // pass as an option. The remote login shell may not be POSIX, so `sh -c` it.
                command
                    .args(["-T", "-o", "BatchMode=yes", "-o", "ConnectTimeout=15"])
                    // A dead link is noticed in about 45 seconds (client-server.md 6A.2).
                    .args(["-o", "ServerAliveInterval=15", "-o", "ServerAliveCountMax=3"])
                    .args(options)
                    .args(["--", destination])
                    .arg(format!("sh -c {}", quote(script)));
                command
            }
            Transport::Shell { env } => {
                let mut command = Command::new("/bin/sh");
                command.arg("-c").arg(script).envs(env.iter().map(|(k, v)| (k, v)));
                command
            }
        }
    }

    fn describe(&self) -> &str {
        match self {
            Transport::Ssh { destination, .. } => destination,
            Transport::Shell { .. } => "this machine",
        }
    }
}

/// The running `scry-server --stdio`: read and write the protocol through these. Killing the
/// child ends the connection; the host's daemon keeps running.
pub struct Launched {
    pub reader: Box<dyn Read + Send>,
    pub writer: Box<dyn Write + Send>,
    pub child: Child,
}

/// The server binary's file name on the host: one per version and protocol, so a different Scry
/// never runs a mismatched server.
pub fn binary_name() -> String {
    format!("scry-server-{VERSION}-p{PROTOCOL_VERSION}")
}

/// The Rust target to upload for a host's `uname -sm`.
pub fn target_for_uname(uname: &str) -> Option<&'static str> {
    match uname.split_whitespace().collect::<Vec<_>>().as_slice() {
        ["Linux", "x86_64" | "amd64"] => Some("x86_64-unknown-linux-gnu"),
        ["Darwin", "arm64" | "aarch64"] => Some("aarch64-apple-darwin"),
        ["Darwin", "x86_64"] => Some("x86_64-apple-darwin"),
        _ => None,
    }
}

/// This build's own target (a host like this one can run the `scry-server` built beside it).
pub fn own_target() -> Option<&'static str> {
    if cfg!(all(target_os = "macos", target_arch = "aarch64")) {
        Some("aarch64-apple-darwin")
    } else if cfg!(all(target_os = "macos", target_arch = "x86_64")) {
        Some("x86_64-apple-darwin")
    } else if cfg!(all(target_os = "linux", target_arch = "x86_64")) {
        Some("x86_64-unknown-linux-gnu")
    } else {
        None
    }
}

/// Starts the server on the machine behind `transport`, uploading it first if needed:
/// `find_binary` gives the local `scry-server` for a target. `progress` hears what's happening.
pub fn launch(transport: &Transport, find_binary: impl Fn(&str) -> Option<PathBuf>, progress: impl Fn(&str)) -> Result<Launched, String> {
    let host = transport.describe().to_string();
    let path = format!("\"$HOME/.scry/bin/{}\"", binary_name());

    progress(&format!("Connecting to {host}…"));
    // The leading newline ends anything the host's shell startup printed without one (like the
    // OSC 133 prompt marks of some distros' vte.sh), so the answer starts a line of its own.
    let probe = format!("echo; if [ -x {path} ]; then echo present; else echo missing; uname -sm; fi");
    let output = transport.command(&probe).stdin(Stdio::null()).output().map_err(|e| format!("Couldn't run ssh: {e}"))?;
    if !output.status.success() {
        return Err(format!("Couldn't connect to {host}: {}", String::from_utf8_lossy(&output.stderr).trim()));
    }
    let stdout = String::from_utf8_lossy(&output.stdout);
    // A login banner may come first; the answer is in the last lines.
    let lines: Vec<&str> = stdout.lines().map(str::trim).filter(|l| !l.is_empty()).collect();
    if !lines.contains(&"present") {
        let uname = lines.last().copied().unwrap_or_default();
        let target = target_for_uname(uname).ok_or_else(|| format!("Scry's server doesn't run on {host} ({uname})"))?;
        let binary = find_binary(target).ok_or_else(|| format!("This build of Scry doesn't include the server for {target}, which {host} needs"))?;
        progress(&format!("Installing the Scry server on {host}…"));
        upload(transport, &binary, &path).map_err(|e| format!("Couldn't install the Scry server on {host}: {e}"))?;
    }

    progress(&format!("Starting the Scry server on {host}…"));
    // In a login shell, so the daemon it starts has the user's PATH (language servers, claude).
    let inner = format!("exec {path} --stdio");
    let run = format!("exec \"${{SHELL:-/bin/sh}}\" -lc {}", quote(&inner));
    let mut child = transport
        .command(&run)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| format!("Couldn't run ssh: {e}"))?;
    let errors = Arc::new(Mutex::new(String::new()));
    if let Some(mut stderr) = child.stderr.take() {
        let errors = errors.clone();
        std::thread::spawn(move || {
            let mut text = String::new();
            let _ = stderr.read_to_string(&mut text);
            errors.lock().unwrap().push_str(&text);
        });
    }
    let writer = child.stdin.take().expect("piped stdin");
    let mut reader = BufReader::new(child.stdout.take().expect("piped stdout"));
    let mut skipped = 0;
    loop {
        let mut line = Vec::new();
        let n = reader.read_until(b'\n', &mut line).unwrap_or(0);
        if n == 0 || skipped > 1024 * 1024 {
            let _ = child.kill();
            let _ = child.wait();
            let errors = errors.lock().unwrap().trim().to_string();
            return Err(format!("The Scry server on {host} didn't start{}", if errors.is_empty() { String::new() } else { format!(": {errors}") }));
        }
        // Shell startup output may come before it on the same line (see the probe above).
        if line.ends_with(STDIO_GREETING) {
            break;
        }
        skipped += n;
    }
    Ok(Launched { reader: Box::new(reader), writer: Box::new(writer), child })
}

/// Copies `binary` to `path` on the host: to a temporary name, then renamed, so a cut-off upload
/// never leaves a broken server behind.
fn upload(transport: &Transport, binary: &std::path::Path, path: &str) -> Result<(), String> {
    let script = format!("mkdir -p \"$HOME/.scry/bin\" && t={path}.$$ && cat > \"$t\" && chmod 755 \"$t\" && mv \"$t\" {path}");
    let mut child = transport
        .command(&script)
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| e.to_string())?;
    let mut file = std::fs::File::open(binary).map_err(|e| format!("{}: {e}", binary.display()))?;
    let copied = std::io::copy(&mut file, &mut child.stdin.take().expect("piped stdin"));
    let output = child.wait_with_output().map_err(|e| e.to_string())?;
    copied.map_err(|e| e.to_string())?;
    if !output.status.success() {
        return Err(String::from_utf8_lossy(&output.stderr).trim().to_string());
    }
    Ok(())
}

/// Single-quotes a string for a POSIX shell.
fn quote(text: &str) -> String {
    format!("'{}'", text.replace('\'', "'\\''"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn maps_uname_to_targets() {
        assert_eq!(target_for_uname("Linux x86_64\n"), Some("x86_64-unknown-linux-gnu"));
        assert_eq!(target_for_uname("Darwin arm64"), Some("aarch64-apple-darwin"));
        assert_eq!(target_for_uname("Darwin x86_64"), Some("x86_64-apple-darwin"));
        assert_eq!(target_for_uname("Linux aarch64"), None);
        assert_eq!(target_for_uname(""), None);
    }

    #[test]
    fn quotes_for_the_shell() {
        let out = Command::new("/bin/sh").arg("-c").arg(format!("printf %s {}", quote("it's \"$HOME\""))).output().unwrap();
        assert_eq!(String::from_utf8_lossy(&out.stdout), "it's \"$HOME\"");
    }
}
