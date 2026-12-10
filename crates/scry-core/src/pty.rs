//! A terminal's process side (spec 2.7, Article 12): a login shell in a PTY (`portable-pty`), a
//! reader thread that forwards its output, and the foreground-process lookup that names the tab.
//! The screen itself (libghostty-vt) lives with whoever draws it; this is the part a server runs.

use std::io::{Read, Write};
use std::path::Path;

use futures::channel::mpsc;
use portable_pty::{Child, CommandBuilder, MasterPty, PtySize, native_pty_system};

/// A running shell in a PTY. Dropping it kills the shell.
pub struct Pty {
    writer: Box<dyn Write + Send>,
    master: Box<dyn MasterPty + Send>,
    child: Box<dyn Child + Send + Sync>,
}

impl Drop for Pty {
    fn drop(&mut self) {
        let _ = self.child.kill();
    }
}

impl Pty {
    /// Opens a PTY and starts a login shell in `root`. Returns it and a stream of output chunks;
    /// an empty chunk means the shell exited.
    /// With `agent`, the shell runs it first (with the user's interactive setup, so aliases work)
    /// and then stays open as a normal shell when it exits. `env` is added to the shell's
    /// environment (the terminal type, which depends on the engine drawing it).
    pub fn spawn(
        root: &Path,
        (cols, rows): (u16, u16),
        agent: Option<&str>,
        env: &[(String, String)],
    ) -> Result<(Pty, mpsc::UnboundedReceiver<Vec<u8>>), String> {
        let pair = native_pty_system()
            .openpty(PtySize { rows, cols, pixel_width: 0, pixel_height: 0 })
            .map_err(|e| format!("couldn't open a pty: {e}"))?;

        let shell = login_shell();
        let mut command = CommandBuilder::new(&shell);
        command.arg("-l");
        if let Some(agent) = agent {
            let quoted_shell = shlex::try_quote(&shell).map(|q| q.into_owned()).unwrap_or_else(|_| shell.clone());
            let script = format!("{agent}; exec {quoted_shell} -l");
            command.args(["-i", "-c", &script]);
        }
        command.cwd(root);
        for (key, value) in env {
            command.env(key, value);
        }

        let child = pair.slave.spawn_command(command).map_err(|e| format!("couldn't start {shell}: {e}"))?;
        drop(pair.slave);
        let mut reader = pair.master.try_clone_reader().map_err(|e| e.to_string())?;
        let writer = pair.master.take_writer().map_err(|e| e.to_string())?;

        let (tx, rx) = mpsc::unbounded();
        std::thread::Builder::new()
            .name("scry-pty-reader".into())
            .spawn(move || {
                let mut buf = vec![0u8; 64 * 1024];
                loop {
                    match reader.read(&mut buf) {
                        Ok(0) | Err(_) => {
                            let _ = tx.unbounded_send(Vec::new());
                            break;
                        }
                        Ok(n) => {
                            if tx.unbounded_send(buf[..n].to_vec()).is_err() {
                                break;
                            }
                        }
                    }
                }
            })
            .map_err(|e| e.to_string())?;

        Ok((Pty { writer, master: pair.master, child }, rx))
    }

    /// Kills the shell now (dropping it does too); its output stream then ends.
    pub fn kill(&mut self) {
        let _ = self.child.kill();
    }

    /// Sends input (typed keys, pastes, the engine's replies) to the shell.
    pub fn write(&mut self, bytes: &[u8]) {
        let _ = self.writer.write_all(bytes);
    }

    pub fn resize(&mut self, cols: u16, rows: u16) {
        let _ = self.master.resize(PtySize { rows, cols, pixel_width: 0, pixel_height: 0 });
    }

    /// The name of the terminal's foreground process (`zsh`, `claude`, `nvim`): the tab title.
    pub fn process_name(&self) -> Option<String> {
        let leader = self.master.process_group_leader()?;
        let shell = self.child.process_id()? as libc::pid_t;
        process_name(foreground_process(leader, shell)?)
    }
}

/// The user's login shell, from `$SHELL`.
pub fn login_shell() -> String {
    std::env::var("SHELL").ok().filter(|s| !s.is_empty()).unwrap_or_else(|| "/bin/zsh".into())
}

/// The process to name a tab after: the foreground process group's leader, except when that's
/// our own shell running a startup command (`zsh -i -c 'claude; exec zsh -l'` has no job control,
/// so the command stays in the shell's group): then the shell's newest child in that group.
fn foreground_process(leader: libc::pid_t, shell: libc::pid_t) -> Option<libc::pid_t> {
    if leader != shell {
        return Some(leader);
    }
    // SAFETY: getpgid only reads the process table.
    let in_group = |pid: libc::pid_t| unsafe { libc::getpgid(pid) } == leader;
    Some(child_pids(shell).into_iter().filter(|&pid| in_group(pid)).max().unwrap_or(shell))
}

/// A process's direct children.
fn child_pids(pid: libc::pid_t) -> Vec<libc::pid_t> {
    #[cfg(target_os = "macos")]
    {
        let mut buffer = [0 as libc::pid_t; 64];
        let size = std::mem::size_of_val(&buffer) as libc::c_int;
        // SAFETY: the call fills at most `size` bytes of the zeroed buffer.
        let result = unsafe { libc::proc_listchildpids(pid, buffer.as_mut_ptr().cast(), size) };
        if result <= 0 {
            return Vec::new();
        }
        buffer.into_iter().filter(|&p| p > 0).collect()
    }
    #[cfg(target_os = "linux")]
    {
        std::fs::read_to_string(format!("/proc/{pid}/task/{pid}/children"))
            .map(|s| s.split_whitespace().filter_map(|p| p.parse().ok()).collect())
            .unwrap_or_default()
    }
    #[cfg(not(any(target_os = "macos", target_os = "linux")))]
    {
        let _ = pid;
        Vec::new()
    }
}

/// A process's name (its executable's, as `ps -o comm` shows it), without a login shell's `-`.
fn process_name(pid: libc::pid_t) -> Option<String> {
    #[cfg(target_os = "macos")]
    let name = {
        let mut buffer = [0u8; 256];
        // SAFETY: proc_name writes at most `buffer.len()` bytes and returns how many it wrote.
        let written = unsafe { libc::proc_name(pid, buffer.as_mut_ptr().cast(), buffer.len() as u32) };
        (written > 0).then(|| String::from_utf8_lossy(&buffer[..written as usize]).into_owned())
    };
    #[cfg(target_os = "linux")]
    let name = std::fs::read_to_string(format!("/proc/{pid}/comm")).ok();
    #[cfg(not(any(target_os = "macos", target_os = "linux")))]
    let name: Option<String> = {
        let _ = pid;
        None
    };
    name.map(|n| n.trim().trim_start_matches('-').to_string()).filter(|n| !n.is_empty())
}

#[cfg(test)]
mod tests {
    use super::*;
    use futures::StreamExt as _;

    #[test]
    fn runs_the_startup_command_and_streams_its_output() {
        let (mut pty, mut output) = Pty::spawn(&std::env::temp_dir(), (80, 24), Some("echo pty_ok_$((40+2))"), &[]).unwrap();
        let mut seen = Vec::new();
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(20);
        while !String::from_utf8_lossy(&seen).contains("pty_ok_42") {
            assert!(std::time::Instant::now() < deadline, "no output: {}", String::from_utf8_lossy(&seen));
            match futures::executor::block_on(output.next()) {
                Some(chunk) if !chunk.is_empty() => seen.extend(chunk),
                _ => panic!("the shell exited: {}", String::from_utf8_lossy(&seen)),
            }
        }
        pty.resize(100, 30);
        assert!(pty.process_name().is_some());
    }
}
