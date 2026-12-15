//! Server-side terminals (client-server.md 4.7): each shell's PTY and a ghostty-vt mirror of its
//! screen, so a client that attaches later gets the screen and scrollback back.
//!
//! libghostty handles are `!Send`, so each terminal has one thread that owns its mirror: it feeds
//! the PTY's output in, fans it out to the attached connections, polls the foreground process
//! (the tab title), and takes the snapshot for an attach. Doing all of that on one thread keeps
//! a snapshot and the live output that follows it in order.
//!
//! An agent's terminal (ACP `terminal/*`, 4.9) runs its command with no shell, belongs to a
//! thread, and is kept after it exits, its mirror still answering for its output, until its
//! thread lets it go.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::mpsc::{self, RecvTimeoutError};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use futures::StreamExt as _;
use ghostty_vt::fmt::{Format, Formatter, FormatterOptions};
use ghostty_vt::terminal::Event as VtEvent;
use ghostty_vt::{Terminal, TerminalOptions};
use scry_core::pty::Pty;
use scry_proto::{Event, Frame, ServerMessage};

use crate::Outbox;

/// Output stops being read from the PTY while a connection has this much waiting (6A.4)...
const MAX_BACKLOG: usize = 2 * 1024 * 1024;
/// ...for at most this long, after which that connection stops getting this terminal's output.
const STALL_LIMIT: Duration = Duration::from_secs(30);
/// Output chunks queued between the PTY reader and the mirror: when full, the reader waits, so the
/// program blocks instead of the server buffering without limit.
const QUEUED_CHUNKS: usize = 64;

/// How often the foreground process is checked (no event says when it changes).
const PROCESS_POLL: Duration = Duration::from_millis(500);
/// Snapshots go out in frames of at most this much.
const SNAPSHOT_CHUNK: usize = 1024 * 1024;
/// The mirror's cell size: only used for pixel-size reports, which the client answers anyway.
const CELL: (u32, u32) = (8, 16);

/// How a terminal's process ended: its exit code, or the signal that ended it.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct ExitStatus {
    pub code: Option<u32>,
    pub signal: Option<String>,
}

/// A terminal's text for an agent (`terminal/output`).
pub struct Output {
    pub text: String,
    pub truncated: bool,
    pub exit: Option<ExitStatus>,
}

enum Command {
    Output(Vec<u8>),
    Exited(ExitStatus),
    /// The screen and scrollback as plain text, the last `limit` bytes of it.
    Text { limit: Option<u64>, reply: mpsc::Sender<Output> },
    /// Answered once the process has exited.
    WaitExit(mpsc::Sender<ExitStatus>),
    Resize(u16, u16),
    /// Send the snapshot, then the response to `request`, then live output, to `outbox`.
    Attach { connection: u64, outbox: Outbox, request: u64 },
    Detach { connection: u64 },
}

/// A running terminal. Dropping it doesn't kill the shell; [`TerminalHandle::kill`] does.
pub struct TerminalHandle {
    pub id: u64,
    pub root: PathBuf,
    /// The agent thread whose command it runs (4.9).
    pub thread: Option<u64>,
    /// The most output its agent wants back.
    pub output_limit: Option<u64>,
    pty: Arc<Mutex<Pty>>,
    commands: mpsc::SyncSender<Command>,
    running: Arc<AtomicBool>,
}

/// An agent's command to run in a terminal.
pub struct AgentRun<'a> {
    pub thread: u64,
    pub program: &'a str,
    pub args: &'a [String],
    pub env: &'a [(String, String)],
    pub output_limit: Option<u64>,
}

impl TerminalHandle {
    /// Runs an agent's command in `cwd` (no shell), for the thread's project at `root`; kept,
    /// ended, after it exits. `on_exit` runs once its process has exited.
    pub fn run(id: u64, root: &Path, cwd: &Path, size: (u16, u16), command: AgentRun, on_exit: impl FnOnce() + Send + 'static) -> Result<TerminalHandle, String> {
        let mut env = terminal_env();
        env.extend(command.env.iter().cloned());
        let (pty, output) = Pty::command(cwd, size, command.program, command.args, &env)?;
        TerminalHandle::start(id, root, size, pty, output, Some(command.thread), command.output_limit, on_exit)
    }

    /// Starts a login shell in `cwd` (running `agent` first), for the project at `root`. `on_exit` runs on the mirror's
    /// thread once the shell has exited.
    pub fn spawn(
        id: u64,
        root: &Path,
        cwd: &Path,
        (cols, rows): (u16, u16),
        agent: Option<&str>,
        on_exit: impl FnOnce() + Send + 'static,
    ) -> Result<TerminalHandle, String> {
        let (pty, output) = Pty::spawn(cwd, (cols, rows), agent, &terminal_env())?;
        TerminalHandle::start(id, root, (cols, rows), pty, output, None, None, on_exit)
    }

    #[allow(clippy::too_many_arguments)]
    fn start(
        id: u64,
        root: &Path,
        (cols, rows): (u16, u16),
        pty: Pty,
        mut output: futures::channel::mpsc::UnboundedReceiver<Vec<u8>>,
        thread: Option<u64>,
        output_limit: Option<u64>,
        on_exit: impl FnOnce() + Send + 'static,
    ) -> Result<TerminalHandle, String> {
        let pty = Arc::new(Mutex::new(pty));
        let running = Arc::new(AtomicBool::new(true));
        let (commands, inbox) = mpsc::sync_channel(QUEUED_CHUNKS);

        // A kept terminal is done with once its process exits; another, once its mirror ends.
        let keep = thread.is_some();
        let on_exit: Box<dyn FnOnce() + Send> = Box::new(on_exit);
        let (on_process_exit, on_mirror_end) = if keep { (Some(on_exit), None) } else { (None, Some(on_exit)) };
        let (forward, exited_pty, still_running) = (commands.clone(), pty.clone(), running.clone());
        std::thread::Builder::new()
            .name(format!("scry-terminal-{id}-output"))
            .spawn(move || {
                while let Some(chunk) = futures::executor::block_on(output.next()) {
                    if chunk.is_empty() {
                        break;
                    }
                    if forward.send(Command::Output(chunk)).is_err() {
                        return;
                    }
                }
                // The output ended: the process has exited, or is about to.
                let mut status = None;
                for _ in 0..250 {
                    status = exited_pty.lock().unwrap().exit_status();
                    if status.is_some() {
                        break;
                    }
                    std::thread::sleep(Duration::from_millis(20));
                }
                let (code, signal) = status.unwrap_or_default();
                still_running.store(false, Ordering::SeqCst);
                let _ = forward.send(Command::Exited(ExitStatus { code, signal }));
                if let Some(on_exit) = on_process_exit {
                    on_exit();
                }
            })
            .map_err(|e| e.to_string())?;

        let mirror_pty = pty.clone();
        std::thread::Builder::new()
            .name(format!("scry-terminal-{id}"))
            .spawn(move || {
                match Terminal::new(TerminalOptions { cols, rows, ..Default::default() }) {
                    Ok(terminal) => Mirror { id, terminal, pty: mirror_pty, attached: HashMap::new(), process: (None, None), keep, exit: None, waiting: Vec::new() }.run(inbox),
                    Err(e) => eprintln!("scry-server: couldn't create terminal {id}'s mirror: {e:?}"),
                }
                if let Some(on_exit) = on_mirror_end {
                    on_exit();
                }
            })
            .map_err(|e| e.to_string())?;

        Ok(TerminalHandle { id, root: root.to_path_buf(), thread, output_limit, pty, commands, running })
    }

    /// Whether its process still runs.
    pub fn running(&self) -> bool {
        self.running.load(Ordering::SeqCst)
    }

    /// Its screen and scrollback as plain text: the last `output_limit` bytes.
    pub fn output(&self) -> Result<Output, String> {
        let (reply, answer) = mpsc::channel();
        self.commands.send(Command::Text { limit: self.output_limit, reply }).map_err(|_| "the terminal is gone".to_string())?;
        answer.recv().map_err(|_| "the terminal is gone".to_string())
    }

    /// Blocks until its process has exited.
    pub fn wait_for_exit(&self) -> Result<ExitStatus, String> {
        let (reply, answer) = mpsc::channel();
        self.commands.send(Command::WaitExit(reply)).map_err(|_| "the terminal is gone".to_string())?;
        answer.recv().map_err(|_| "the terminal is gone".to_string())
    }

    pub fn write(&self, bytes: &[u8]) {
        self.pty.lock().unwrap().write(bytes);
    }

    pub fn resize(&self, cols: u16, rows: u16) {
        if cols == 0 || rows == 0 {
            return;
        }
        self.pty.lock().unwrap().resize(cols, rows);
        let _ = self.commands.send(Command::Resize(cols, rows));
    }

    pub fn attach(&self, connection: u64, outbox: Outbox, request: u64) -> Result<(), String> {
        self.commands
            .send(Command::Attach { connection, outbox, request })
            .map_err(|_| "the terminal has exited".to_string())
    }

    pub fn detach(&self, connection: u64) {
        let _ = self.commands.send(Command::Detach { connection });
    }

    pub fn kill(&self) {
        self.pty.lock().unwrap().kill();
    }
}

/// `TERM` and `TERMINFO` for this machine: Ghostty's own terminfo describes exactly what
/// libghostty supports.
fn terminal_env() -> Vec<(String, String)> {
    let mut env = match ghostty_vt::terminfo::dir() {
        Ok(dir) => vec![("TERM".to_string(), "xterm-ghostty".to_string()), ("TERMINFO".to_string(), dir.to_string_lossy().into_owned())],
        Err(_) => vec![("TERM".to_string(), "xterm-256color".to_string())],
    };
    env.push(("COLORTERM".into(), "truecolor".into()));
    env.push(("TERM_PROGRAM".into(), "scry".into()));
    env
}

struct Mirror {
    id: u64,
    terminal: Terminal,
    pty: Arc<Mutex<Pty>>,
    attached: HashMap<u64, Outbox>,
    /// The foreground process's name and working directory, as last polled.
    process: (Option<String>, Option<PathBuf>),
    /// Kept after its process exits (an agent's terminal).
    keep: bool,
    exit: Option<ExitStatus>,
    /// Waiting for it to exit.
    waiting: Vec<mpsc::Sender<ExitStatus>>,
}

impl Mirror {
    fn run(mut self, inbox: mpsc::Receiver<Command>) {
        let mut next_poll = Instant::now() + PROCESS_POLL;
        loop {
            match inbox.recv_timeout(next_poll.saturating_duration_since(Instant::now())) {
                Ok(Command::Output(bytes)) => self.output(bytes),
                Ok(Command::Exited(status)) => {
                    for waiting in self.waiting.drain(..) {
                        let _ = waiting.send(status.clone());
                    }
                    self.exit = Some(status);
                    if !self.keep {
                        break;
                    }
                    self.broadcast(Frame::message(&ServerMessage::Event(Event::TerminalExited { id: self.id })));
                }
                Err(RecvTimeoutError::Disconnected) => break,
                Ok(Command::Text { limit, reply }) => {
                    let _ = reply.send(self.text(limit));
                }
                Ok(Command::WaitExit(reply)) => match &self.exit {
                    Some(status) => drop(reply.send(status.clone())),
                    None => self.waiting.push(reply),
                },
                Ok(Command::Resize(cols, rows)) => {
                    let _ = self.terminal.resize(cols, rows, CELL.0, CELL.1);
                }
                Ok(Command::Attach { connection, outbox, request }) => self.attach(connection, outbox, request),
                Ok(Command::Detach { connection }) => {
                    self.attached.remove(&connection);
                }
                Err(RecvTimeoutError::Timeout) => {}
            }
            if Instant::now() >= next_poll && self.exit.is_none() {
                self.poll_process();
                next_poll = Instant::now() + PROCESS_POLL;
            }
        }
        if !self.keep || self.exit.is_none() {
            self.broadcast(Frame::message(&ServerMessage::Event(Event::TerminalExited { id: self.id })));
        }
    }

    /// The screen and scrollback as plain text, cut to its last `limit` bytes at a character
    /// boundary.
    fn text(&self, limit: Option<u64>) -> Output {
        let options = FormatterOptions::new().with_format(Format::Plain).with_unwrap(true).with_trim(true);
        let mut text = Formatter::new(&self.terminal, options)
            .and_then(|mut formatter| formatter.format_alloc())
            .map(|bytes| String::from_utf8_lossy(&bytes).into_owned())
            .unwrap_or_default();
        let mut truncated = false;
        if let Some(limit) = limit.map(|l| l as usize)
            && text.len() > limit
        {
            let cut = (text.len() - limit..=text.len()).find(|&i| text.is_char_boundary(i)).unwrap_or(text.len());
            text.drain(..cut);
            truncated = true;
        }
        Output { text, truncated, exit: self.exit.clone() }
    }

    fn output(&mut self, bytes: Vec<u8>) {
        self.terminal.vt_write(&bytes);
        let replies: Vec<Vec<u8>> = self
            .terminal
            .events()
            .filter_map(|event| match event {
                VtEvent::PtyWrite(reply) => Some(reply.to_vec()),
                _ => None,
            })
            .collect();
        // An attached client's engine answers the program's queries; with none, the mirror does,
        // so programs that wait for an answer don't hang while detached.
        if self.attached.is_empty() {
            let mut pty = self.pty.lock().unwrap();
            for reply in replies {
                pty.write(&reply);
            }
        }
        self.wait_for_slow_connections();
        self.broadcast(Frame::Terminal { id: self.id, data: bytes });
    }

    fn attach(&mut self, connection: u64, outbox: Outbox, request: u64) {
        let snapshot = self.snapshot();
        for chunk in snapshot.chunks(SNAPSHOT_CHUNK) {
            outbox.send(Frame::Terminal { id: self.id, data: chunk.to_vec() });
        }
        // The grid the snapshot was laid out for: the client's engine starts at it, so lines
        // aren't wrapped twice; its own size follows as a resize.
        let size = match (self.terminal.cols(), self.terminal.rows()) {
            (Ok(cols), Ok(rows)) => serde_json::json!([cols, rows]),
            _ => serde_json::Value::Null,
        };
        outbox.send(Frame::message(&ServerMessage::Response { id: request, result: Ok(size) }));
        if self.process != (None, None) {
            outbox.send(Frame::message(&ServerMessage::Event(self.process_event())));
        }
        self.attached.insert(connection, outbox);
    }

    /// The screen and scrollback as VT sequences, with the modes, cursor, style, scrolling
    /// region and keyboard state, so a fresh engine replaying it matches this one.
    fn snapshot(&self) -> Vec<u8> {
        let options = FormatterOptions::new()
            .with_format(Format::Vt)
            .with_modes(true)
            .with_scrolling_region(true)
            .with_tabstops(true)
            .with_pwd(true)
            .with_keyboard(true)
            .with_cursor(true)
            .with_style(true)
            .with_hyperlink(true)
            .with_protection(true)
            .with_kitty_keyboard(true)
            .with_charsets(true);
        Formatter::new(&self.terminal, options)
            .and_then(|mut formatter| formatter.format_alloc())
            .map(|bytes| bytes.to_vec())
            .unwrap_or_default()
    }

    fn poll_process(&mut self) {
        let process = self.pty.lock().unwrap().process();
        if process != self.process {
            self.process = process;
            self.broadcast(Frame::message(&ServerMessage::Event(self.process_event())));
        }
    }

    fn process_event(&self) -> Event {
        Event::TerminalProcess { id: self.id, name: self.process.0.clone(), cwd: self.process.1.clone() }
    }

    /// Flow control (6A.4): waits while a connection is far behind, so the PTY isn't read and the
    /// program blocks. One that stays behind too long stops getting this terminal's output.
    fn wait_for_slow_connections(&mut self) {
        let started = Instant::now();
        while self.attached.values().any(|outbox| outbox.backlog() > MAX_BACKLOG) {
            if started.elapsed() >= STALL_LIMIT {
                self.attached.retain(|_, outbox| outbox.backlog() <= MAX_BACKLOG);
                return;
            }
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    /// Sends a frame to every attached connection, forgetting the ones that have gone.
    fn broadcast(&mut self, frame: Frame) {
        self.attached.retain(|_, outbox| outbox.send(frame.clone()));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A client that stops reading doesn't make the server buffer without limit: `yes` writes as
    /// fast as it can, and the output queued for that client stays near the cap (6A.4).
    #[test]
    fn a_client_that_stops_reading_pauses_the_terminal() {
        let terminal = TerminalHandle::spawn(1, &std::env::temp_dir(), &std::env::temp_dir(), (80, 24), Some("yes scry_flow_control"), || {}).unwrap();
        let (tx, frames) = mpsc::channel();
        let outbox = crate::Outbox { tx, queued: Default::default() };
        terminal.attach(7, outbox.clone(), 1).unwrap();
        std::thread::sleep(Duration::from_millis(1500));
        let backlog = outbox.backlog();
        assert!(backlog > 0, "yes produced nothing");
        assert!(backlog <= MAX_BACKLOG + 64 * 1024, "{backlog} bytes queued");
        let queued_frames = frames.try_iter().count();
        assert!(queued_frames > 0);
        terminal.kill();
    }
}
