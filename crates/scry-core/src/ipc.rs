//! Single instance (spec: "`scry <path>` while running adds a tab to the open window"). The first
//! Scry listens on a Unix socket; a later `scry <path>…` connects, sends its paths (one per line)
//! and exits, and the running one opens them.

use std::io::{BufRead, BufReader, Write};
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::{Path, PathBuf};
use std::time::Duration;

/// `~/.config/scry/scry.sock`, next to the config file. Unix socket paths are limited to ~104
/// bytes, so a long config path falls back to a short name in the temp directory (one per config
/// folder, so separate configs still get separate instances).
pub fn socket_path() -> Option<PathBuf> {
    let preferred = crate::config::Config::path()?.with_file_name("scry.sock");
    Some(short_enough(preferred))
}

const MAX_SOCKET_PATH: usize = 100;

fn short_enough(path: PathBuf) -> PathBuf {
    if path.as_os_str().len() <= MAX_SOCKET_PATH {
        return path;
    }
    // FNV-1a: stable across runs (std's hasher is randomized per process).
    let hash = path.as_os_str().as_encoded_bytes().iter().fold(0xcbf29ce484222325u64, |h, &b| {
        (h ^ b as u64).wrapping_mul(0x100000001b3)
    });
    let short = std::env::temp_dir().join(format!("scry-{hash:016x}.sock"));
    if short.as_os_str().len() <= MAX_SOCKET_PATH { short } else { PathBuf::from(format!("/tmp/scry-{hash:016x}.sock")) }
}

pub enum Instance {
    /// No other Scry is running: this one keeps the listener and handles later requests.
    Primary(Listener),
    /// Another Scry took the paths.
    Forwarded,
}

/// Owns the socket; removes it when dropped.
pub struct Listener {
    listener: UnixListener,
    path: PathBuf,
}

impl Drop for Listener {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.path);
    }
}

/// Hands `paths` to a running Scry, or becomes the running one.
pub fn claim(socket: &Path, paths: &[PathBuf]) -> std::io::Result<Instance> {
    if let Ok(mut stream) = UnixStream::connect(socket) {
        stream.set_write_timeout(Some(Duration::from_secs(2)))?;
        let mut message = String::new();
        for path in paths {
            message.push_str(&path.to_string_lossy());
            message.push('\n');
        }
        message.push('\n'); // an empty line ends the request ("just bring Scry to the front" if no paths)
        stream.write_all(message.as_bytes())?;
        // Wait for the reply so the paths are handled before this process exits.
        let mut reply = String::new();
        stream.set_read_timeout(Some(Duration::from_secs(2)))?;
        let _ = BufReader::new(stream).read_line(&mut reply);
        return Ok(Instance::Forwarded);
    }
    // Nobody answered: any socket file left over is from a Scry that crashed.
    if let Some(dir) = socket.parent() {
        std::fs::create_dir_all(dir)?;
    }
    let _ = std::fs::remove_file(socket);
    let listener = UnixListener::bind(socket)?;
    Ok(Instance::Primary(Listener { listener, path: socket.to_path_buf() }))
}

impl Listener {
    /// Accepts requests on a background thread, calling `on_paths` for each one.
    pub fn serve(self, on_paths: impl Fn(Vec<PathBuf>) + Send + 'static) {
        std::thread::Builder::new()
            .name("scry-ipc".into())
            .spawn(move || {
                let this = self; // keep the socket (and its cleanup) alive with the thread
                for stream in this.listener.incoming() {
                    let Ok(stream) = stream else { continue };
                    let _ = stream.set_read_timeout(Some(Duration::from_secs(2)));
                    let mut reader = BufReader::new(&stream);
                    let mut paths = Vec::new();
                    let mut line = String::new();
                    while reader.read_line(&mut line).map(|n| n > 0).unwrap_or(false) {
                        let trimmed = line.trim_end_matches(['\n', '\r']);
                        if trimmed.is_empty() {
                            break;
                        }
                        paths.push(PathBuf::from(trimmed));
                        line.clear();
                    }
                    on_paths(paths);
                    let _ = (&stream).write_all(b"ok\n");
                }
            })
            .expect("couldn't start the IPC thread");
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::repository::tests::TempDir;
    use std::sync::mpsc;

    #[test]
    fn second_instance_forwards_its_paths_to_the_first() {
        let dir = TempDir::new("scry-ipc");
        let socket = dir.0.join("scry.sock");

        let Instance::Primary(listener) = claim(&socket, &[]).unwrap() else { panic!("first should be primary") };
        let (tx, rx) = mpsc::channel();
        listener.serve(move |paths| tx.send(paths).unwrap());

        let paths = vec![PathBuf::from("/repo/one"), PathBuf::from("/repo/with space")];
        assert!(matches!(claim(&socket, &paths).unwrap(), Instance::Forwarded));
        assert_eq!(rx.recv_timeout(Duration::from_secs(2)).unwrap(), paths);

        // No paths still reaches the running instance (to bring it to the front).
        assert!(matches!(claim(&socket, &[]).unwrap(), Instance::Forwarded));
        assert_eq!(rx.recv_timeout(Duration::from_secs(2)).unwrap(), Vec::<PathBuf>::new());
    }

    #[test]
    fn long_socket_paths_get_a_short_stable_name() {
        let short = PathBuf::from("/Users/me/.config/scry/scry.sock");
        assert_eq!(short_enough(short.clone()), short);
        let long = PathBuf::from(format!("/very/{}/scry/scry.sock", "long/".repeat(30)));
        let a = short_enough(long.clone());
        assert!(a.as_os_str().len() <= MAX_SOCKET_PATH, "{}", a.display());
        assert_eq!(a, short_enough(long), "stable");
        assert_ne!(a, short_enough(PathBuf::from(format!("/other/{}/scry.sock", "long/".repeat(30)))));
    }

    #[test]
    fn a_stale_socket_file_is_replaced() {
        let dir = TempDir::new("scry-ipc");
        let socket = dir.0.join("scry.sock");
        std::fs::write(&socket, "left over by a crash").unwrap();
        assert!(matches!(claim(&socket, &[]).unwrap(), Instance::Primary(_)));
    }
}
