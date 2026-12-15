//! A terminal's process side (spec 2.7, Article 12): a login shell in a PTY (`portable-pty`), a
//! reader thread that forwards its output, and the foreground-process lookup that names the tab.
//! The screen itself (libghostty-vt) lives with whoever draws it; this is the part a server runs.

use std::io::{Read, Write};
use std::path::{Path, PathBuf};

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
    /// Opens a PTY and starts a login shell in `root` (the folder it starts in). Returns it and a stream of output chunks;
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
        Pty::start(command, (cols, rows))
    }

    /// Opens a PTY and runs `program args` in it directly, with no shell (an agent's command,
    /// spec 14.2), in `cwd` with `env` added.
    pub fn command(
        cwd: &Path,
        (cols, rows): (u16, u16),
        program: &str,
        args: &[String],
        env: &[(String, String)],
    ) -> Result<(Pty, mpsc::UnboundedReceiver<Vec<u8>>), String> {
        let mut command = CommandBuilder::new(program);
        command.args(args);
        command.cwd(cwd);
        for (key, value) in env {
            command.env(key, value);
        }
        Pty::start(command, (cols, rows))
    }

    fn start(command: CommandBuilder, (cols, rows): (u16, u16)) -> Result<(Pty, mpsc::UnboundedReceiver<Vec<u8>>), String> {
        let program = command.get_argv().first().map(|p| p.to_string_lossy().into_owned()).unwrap_or_default();
        let pair = native_pty_system()
            .openpty(PtySize { rows, cols, pixel_width: 0, pixel_height: 0 })
            .map_err(|e| format!("couldn't open a pty: {e}"))?;
        let child = pair.slave.spawn_command(command).map_err(|e| format!("couldn't start {program}: {e}"))?;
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

    /// How the process ended, once it has: its exit code, or the signal that ended it.
    pub fn exit_status(&mut self) -> Option<(Option<u32>, Option<String>)> {
        let status = self.child.try_wait().ok()??;
        Some(match status.signal() {
            Some(signal) => (None, Some(signal.to_string())),
            None => (Some(status.exit_code()), None),
        })
    }

    /// Kills the shell and everything it started (its jobs, also ones in process groups of
    /// their own); its output stream then ends. Dropping it kills only the shell.
    pub fn kill(&mut self) {
        if let Some(pid) = self.child.process_id() {
            crate::process_tree::kill_tree(pid as libc::pid_t);
        }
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

    /// The foreground process's name and working directory (spec 12.2, 12.6), with one lookup.
    pub fn process(&self) -> (Option<String>, Option<PathBuf>) {
        let Some(pid) = self.foreground() else { return (None, None) };
        (process_name(pid), process_cwd(pid))
    }

    /// The foreground process's working directory: where the Explorer goes (spec 12.6).
    pub fn cwd(&self) -> Option<PathBuf> {
        process_cwd(self.foreground()?)
    }

    fn foreground(&self) -> Option<libc::pid_t> {
        let leader = self.master.process_group_leader()?;
        let shell = self.child.process_id()? as libc::pid_t;
        foreground_process(leader, shell)
    }
}

/// A process's current directory (macOS `proc_pidinfo`, Linux `/proc/<pid>/cwd`).
pub fn process_cwd(pid: libc::pid_t) -> Option<PathBuf> {
    #[cfg(target_os = "macos")]
    {
        // SAFETY: a zeroed plain-data struct, filled by proc_pidinfo up to its size.
        let mut info: libc::proc_vnodepathinfo = unsafe { std::mem::zeroed() };
        let size = std::mem::size_of::<libc::proc_vnodepathinfo>() as libc::c_int;
        let written = unsafe { libc::proc_pidinfo(pid, libc::PROC_PIDVNODEPATHINFO, 0, (&mut info as *mut libc::proc_vnodepathinfo).cast(), size) };
        if written != size {
            return None;
        }
        // SAFETY: vip_path is MAXPATHLEN bytes laid out as 32 × 32 chars, NUL-terminated.
        let bytes: &[u8] = unsafe { std::slice::from_raw_parts(info.pvi_cdir.vip_path.as_ptr().cast(), 32 * 32) };
        let end = bytes.iter().position(|&b| b == 0)?;
        use std::os::unix::ffi::OsStrExt as _;
        (end > 0).then(|| PathBuf::from(std::ffi::OsStr::from_bytes(&bytes[..end])))
    }
    #[cfg(target_os = "linux")]
    {
        std::fs::read_link(format!("/proc/{pid}/cwd")).ok()
    }
    #[cfg(not(any(target_os = "macos", target_os = "linux")))]
    {
        let _ = pid;
        None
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

/// A process's name (spec 12.2): from its command line (the name it was started as, or the script
/// an interpreter runs), else its executable's.
fn process_name(pid: libc::pid_t) -> Option<String> {
    command_line(pid).and_then(|argv| name_of(&argv)).or_else(|| executable_name(pid))
}

/// The name to show for a command line: `argv[0]`'s basename (a login shell's `-` dropped); for an
/// interpreter, the script it runs (`node …/bin/codex` → `codex`, `python -m aider` → `aider`); a
/// version-numbered name gives way to its nearest folder that isn't `versions` / `bin`
/// (`…/claude/versions/2.0.14` → `claude`).
pub fn name_of(argv: &[String]) -> Option<String> {
    let first = argv.first()?;
    let name = basename(first).trim_start_matches('-').to_string();
    if name.is_empty() {
        return None;
    }
    if is_interpreter(&name) {
        return Some(script_of(&name, &argv[1..]).unwrap_or(name));
    }
    if looks_like_version(&name) {
        let folder = first.rsplit('/').skip(1).find(|part| !part.is_empty() && !matches!(*part, "versions" | "bin") && !looks_like_version(part));
        if let Some(folder) = folder {
            return Some(folder.to_string());
        }
    }
    Some(name)
}

fn basename(path: &str) -> &str {
    path.rsplit('/').next().unwrap_or(path)
}

fn is_interpreter(name: &str) -> bool {
    matches!(name, "node" | "nodejs" | "bun" | "deno" | "ruby" | "perl") || name.starts_with("python")
}

/// The script an interpreter runs, named after its file or, for a generic file name
/// (`index.js`, `cli.js`), its package's folder.
fn script_of(interpreter: &str, args: &[String]) -> Option<String> {
    let mut args = args.iter();
    while let Some(arg) = args.next() {
        match arg.as_str() {
            // `python -m aider`: the module.
            "-m" => return args.next().map(|m| m.split('.').next().unwrap_or(m).to_string()),
            // Code given inline: just the interpreter.
            "-c" | "-e" | "--eval" => return None,
            // `deno run x.ts`, `bun run x`, `bun x tool`.
            "run" | "x" if matches!(interpreter, "deno" | "bun") => continue,
            option if option.starts_with('-') => continue,
            script => {
                let file = basename(script);
                let stem = file.split('.').next().unwrap_or(file);
                if !matches!(stem, "index" | "main" | "cli" | "bin" | "run" | "entry") {
                    return (!stem.is_empty()).then(|| stem.to_string());
                }
                let package = script.rsplit('/').skip(1).find(|part| !part.is_empty() && !matches!(*part, "dist" | "bin" | "lib" | "src" | "build" | "out"));
                return package.map(str::to_string).or_else(|| Some(stem.to_string()));
            }
        }
    }
    None
}

/// `2.0.14`, `1.2`: digits and dots only.
fn looks_like_version(name: &str) -> bool {
    name.contains('.') && name.chars().all(|c| c.is_ascii_digit() || c == '.')
}

/// A process's arguments (macOS `KERN_PROCARGS2`, Linux `/proc/<pid>/cmdline`).
fn command_line(pid: libc::pid_t) -> Option<Vec<String>> {
    #[cfg(target_os = "macos")]
    {
        let mut size: libc::size_t = 0;
        let mut mib = [libc::CTL_KERN, libc::KERN_PROCARGS2, pid];
        // SAFETY: the first call only reports the size needed; the second fills at most `size` bytes.
        if unsafe { libc::sysctl(mib.as_mut_ptr(), 3, std::ptr::null_mut(), &mut size, std::ptr::null_mut(), 0) } != 0 || size < 4 {
            return None;
        }
        let mut buffer = vec![0u8; size];
        if unsafe { libc::sysctl(mib.as_mut_ptr(), 3, buffer.as_mut_ptr().cast(), &mut size, std::ptr::null_mut(), 0) } != 0 {
            return None;
        }
        buffer.truncate(size);
        // argc, the executable's path, NUL padding, then argc NUL-terminated arguments.
        let argc = i32::from_ne_bytes(buffer.get(..4)?.try_into().ok()?).max(0) as usize;
        let rest = &buffer[4..];
        let path_end = rest.iter().position(|&b| b == 0)?;
        let args_start = path_end + rest[path_end..].iter().position(|&b| b != 0)?;
        let argv: Vec<String> = rest[args_start..].split(|&b| b == 0).take(argc).map(|a| String::from_utf8_lossy(a).into_owned()).collect();
        (!argv.is_empty()).then_some(argv)
    }
    #[cfg(target_os = "linux")]
    {
        let raw = std::fs::read(format!("/proc/{pid}/cmdline")).ok()?;
        let argv: Vec<String> = raw.split(|&b| b == 0).filter(|a| !a.is_empty()).map(|a| String::from_utf8_lossy(a).into_owned()).collect();
        (!argv.is_empty()).then_some(argv)
    }
    #[cfg(not(any(target_os = "macos", target_os = "linux")))]
    {
        let _ = pid;
        None
    }
}

/// A process's executable's name (as `ps -o comm` shows it), without a login shell's `-`.
fn executable_name(pid: libc::pid_t) -> Option<String> {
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

    fn name(args: &[&str]) -> Option<String> {
        name_of(&args.iter().map(|a| a.to_string()).collect::<Vec<_>>())
    }

    #[test]
    fn commands_are_named_as_typed_or_by_their_script() {
        assert_eq!(name(&["claude"]).as_deref(), Some("claude"));
        assert_eq!(name(&["-zsh"]).as_deref(), Some("zsh"));
        assert_eq!(name(&["nvim", "file.rs"]).as_deref(), Some("nvim"));
        assert_eq!(name(&["/opt/homebrew/bin/nvim"]).as_deref(), Some("nvim"));
        assert_eq!(name(&["node", "/x/bin/codex"]).as_deref(), Some("codex"));
        assert_eq!(name(&["node", "--no-warnings", "/x/node_modules/@google/gemini-cli/dist/index.js"]).as_deref(), Some("gemini-cli"));
        assert_eq!(name(&["python3.12", "-m", "aider.main"]).as_deref(), Some("aider"));
        assert_eq!(name(&["python3"]).as_deref(), Some("python3"), "a REPL");
        assert_eq!(name(&["python3", "-c", "print(1)"]).as_deref(), Some("python3"));
        assert_eq!(name(&["deno", "run", "-A", "serve.ts"]).as_deref(), Some("serve"));
        assert_eq!(name(&["/Users/me/.local/share/claude/versions/2.0.14"]).as_deref(), Some("claude"));
        assert_eq!(name(&[]), None);
    }

    #[test]
    fn a_running_command_is_named_from_its_command_line() {
        // `exec -a` starts `sleep` with another argv[0], as a versioned binary run via a link is.
        let mut child = std::process::Command::new("bash").args(["-c", "exec -a claude sleep 5"]).spawn().unwrap();
        std::thread::sleep(std::time::Duration::from_millis(200));
        let pid = child.id() as libc::pid_t;
        assert_eq!(process_name(pid).as_deref(), Some("claude"));
        assert_eq!(executable_name(pid).as_deref(), Some("sleep"));
        child.kill().ok();
        child.wait().ok();
    }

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

    #[test]
    fn reports_the_shell_working_directory() {
        let dir = std::env::temp_dir().canonicalize().unwrap();
        let (pty, _output) = Pty::spawn(&dir, (80, 24), Some("sleep 5"), &[]).unwrap();
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
        loop {
            if let Some(cwd) = pty.cwd() {
                assert_eq!(cwd.canonicalize().unwrap(), dir);
                break;
            }
            assert!(std::time::Instant::now() < deadline, "no cwd");
            std::thread::sleep(std::time::Duration::from_millis(50));
        }
    }
}
