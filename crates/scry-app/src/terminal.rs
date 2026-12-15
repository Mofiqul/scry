//! A terminal tab in the editor area (spec Article 12). A login shell runs in a PTY in the
//! project's folder (or another one, 12.6), reached through the project's [`Backend`]; libghostty-vt (`ghostty-vt`) parses its output,
//! keeps the screen and scrollback, and encodes keys (legacy and Kitty keyboard protocol). Scry
//! draws the screen with GPUI. libghostty handles are `!Send`, so the terminal lives on the UI
//! thread and the PTY's output arrives over a channel.

use std::path::{Path, PathBuf};

use futures::StreamExt as _;
use ghostty_vt::key::{self, Action, Mods};
use ghostty_vt::mouse;
use ghostty_vt::render::{CellIterator, RenderState, RowIterator};
use ghostty_vt::screen::{CellWide, Screen};
use ghostty_vt::selection::{FormatOptions, SelectLineOptions, SelectWordOptions, Selection};
use ghostty_vt::style::{Palette, RgbColor, Underline};
use ghostty_vt::terminal::{Event, Mode, Point, PointCoordinate, ScrollViewport};
use ghostty_vt::{Terminal, TerminalOptions};
use gpui::{
    Context, Entity, EventEmitter, FocusHandle, FontStyle, FontWeight, HighlightStyle, Hsla, IntoElement, KeyDownEvent,
    MouseButton, MouseDownEvent, MouseMoveEvent, MouseUpEvent, Pixels, Render, ScrollEvent, SharedString, StrikethroughStyle, Task, UnderlineStyle, Window,
    canvas, div, font, prelude::*, px,
};

use std::cell::Cell;
use std::rc::Rc;

use crate::backend::{Backend, TerminalChannel, TerminalOutput};
use crate::settings::Fonts;
use crate::theme::Theme;

const PADDING: f32 = 8.0;

/// A running shell: its PTY channel (dropping it kills the shell) and libghostty's terminal state.
struct Session {
    terminal: Terminal,
    channel: TerminalChannel,
    exited: bool,
}

/// Something the project should react to.
pub enum TerminalEvent {
    /// The tab title changed (the foreground process or the program's window title).
    TitleChanged,
    /// The working directory changed (spec 12.6): the Explorer follows the focused terminal.
    CwdChanged,
    /// The agent it runs wrote a plan file it hasn't had opened (spec 12.7). Said again on each
    /// check until [`TerminalView::plan_opened`].
    PlanWritten(PathBuf),
    /// Right-clicked here (window coordinates): the project says what its pane can do and calls
    /// [`TerminalView::open_context_menu`].
    ContextMenu(gpui::Point<Pixels>),
}

/// The terminal's pane, for its context menu's Float / Full items.
#[derive(Clone, Copy, Default)]
pub struct PaneState {
    pub floating: bool,
    pub zoomed: bool,
}

/// The coding agent a terminal runs (spec 12.7).
struct AgentRun {
    agent: crate::terminal_agent::Agent,
    /// When it became the foreground process (Unix ms): older plan files aren't its.
    since_ms: u64,
    /// Plan files opened for it, which don't open by themselves again.
    opened: std::collections::HashSet<PathBuf>,
    /// A look for its plan file is under way.
    checking: bool,
}

impl EventEmitter<TerminalEvent> for TerminalView {}

pub struct TerminalView {
    backend: Backend,
    /// Run when the shell starts (the agent), then the shell stays open.
    agent_command: Option<String>,
    /// Take keyboard focus the first time it's drawn (new shells, replacement tabs).
    focus_on_start: bool,
    /// Shown in the tab when there's neither a foreground process nor a window title.
    default_title: String,
    /// Top-left of the text area in window coordinates (from the last layout), for mouse events.
    content_origin: Rc<Cell<gpui::Point<Pixels>>>,
    mouse_encoder: mouse::Encoder,
    mouse_event: mouse::Event,
    /// Where a selection drag started (viewport cell).
    select_anchor: Option<(u16, u16)>,
    /// A mouse button is held while the program tracks the mouse.
    mouse_held: bool,
    session: Option<Session>,
    error: Option<String>,
    /// Window title set by the running program (OSC 0/2).
    pub title: Option<String>,
    /// The terminal's foreground process (`zsh`, `claude`, `nvim`): the tab title.
    process: Option<String>,
    /// The working directory (spec 12.6): from OSC 7 once the shell has sent one, else polled.
    cwd: Option<PathBuf>,
    osc7_seen: bool,
    _process_poll: Option<Task<()>>,
    /// The coding agent in the foreground, if it is one (spec 12.7).
    agent: Option<AgentRun>,
    _plan_check: Option<Task<()>>,
    focus: FocusHandle,
    render_state: RenderState,
    rows: RowIterator,
    cells: CellIterator,
    encoder: key::Encoder,
    key_event: key::Event,
    size: (u16, u16),
    /// Attached to a running server terminal: its first resize makes the program redraw (12.5).
    redraw_on_resize: bool,
    cell_width: Option<f32>,
    /// The font the cell width was measured for, and the line height (from the settings).
    metrics_for: Option<Fonts>,
    line_height: f32,
    palette_for: Option<scry_core::theme::TerminalColors>,
    scroll_remainder: f32,
    _reader: Option<Task<()>>,
    /// The connection the shell's session came over (its link's generation), and the wait for a
    /// new one after it's lost (6A.3).
    session_generation: u64,
    _reconnect: Option<Task<()>>,
    /// An agent's command (spec 14.2): never restarted as a shell, and closing its view leaves it
    /// to the agent.
    agent_terminal: bool,
    /// Drawn in the agent panel: its last lines, read-only, at the server's size.
    preview: bool,
    /// The drawn right-click menu (GPUI Kit's, off macOS) and where it opens.
    context_menu: Option<(Entity<gpui_kit::component::menu::PopupMenu>, gpui::Point<Pixels>, gpui::Subscription)>,
}

/// The size an agent's terminal starts at on the server (`threads.rs`).
pub const AGENT_TERMINAL_SIZE: (u16, u16) = (120, 30);
/// Rows an agent terminal's preview shows at most (spec 14.2).
pub const PREVIEW_ROWS: usize = 10;

impl TerminalView {
    /// An agent's command's terminal on the server (spec 14.2): a read-only `preview` of its last
    /// lines for the panel, or the whole terminal for a pane (watch, scroll, type, ⌃C).
    pub fn agent(backend: Backend, id: u64, preview: bool, cx: &mut Context<Self>) -> Self {
        let mut view = Self::new_idle(backend, cx);
        view.agent_terminal = true;
        view.preview = preview;
        view.default_title = "command".into();
        view.size = AGENT_TERMINAL_SIZE;
        match attach(&view.backend, view.size, id, view.agent_terminal) {
            Ok((session, output)) => {
                view.run(session, output, cx);
                if !preview {
                    view.await_size();
                }
            }
            Err(_) => view.error = Some("The command's terminal is gone (the server restarted).".into()),
        }
        view
    }

    /// Whether it shows an agent's command (not kept in the layout, spec 14.2).
    pub fn is_agent_terminal(&self) -> bool {
        self.agent_terminal
    }

    pub fn new(backend: Backend, agent_command: Option<String>, cwd: Option<PathBuf>, cx: &mut Context<Self>) -> Self {
        let mut view = Self::new_idle(backend, cx);
        view.agent_command = agent_command;
        view.cwd = cwd;
        view.start(true, cx);
        view
    }

    /// A plain login shell in `cwd` (else the project's folder), from ⌃⇧` or a split; it takes
    /// focus when first drawn.
    pub fn new_shell(backend: Backend, cwd: Option<PathBuf>, cx: &mut Context<Self>) -> Self {
        let mut view = Self::new_idle(backend, cx);
        view.cwd = cwd;
        view.focus_on_start = true;
        view.start(true, cx);
        view
    }

    /// Picks up a terminal still running on the server (client-server.md 4.7); if it's gone,
    /// starts a fresh agent shell instead.
    pub fn attach(backend: Backend, id: u64, agent_command: Option<String>, cx: &mut Context<Self>) -> Self {
        let mut view = Self::new_idle(backend, cx);
        view.agent_command = agent_command;
        match attach(&view.backend, view.size, id, view.agent_terminal) {
            Ok((session, output)) => {
                view.run(session, output, cx);
                view.await_size();
            }
            Err(_) => view.start(true, cx),
        }
        view
    }

    /// The server's id for the shell, while it's running there (a detached project keeps it).
    pub fn running_server_id(&self) -> Option<u64> {
        self.session.as_ref().filter(|s| !s.exited).and_then(|s| s.channel.server_id())
    }

    /// Ends the shell on purpose (its tab or project is closing). Detaching just drops the view.
    pub fn kill(&mut self) {
        if self.agent_terminal {
            return;
        }
        if let Some(session) = &mut self.session {
            session.channel.kill();
        }
    }

    fn new_idle(backend: Backend, cx: &mut Context<Self>) -> Self {
        Self {
            backend,
            agent_command: None,
            focus_on_start: false,
            default_title: shell_name(),
            content_origin: Rc::new(Cell::new(gpui::Point::default())),
            mouse_encoder: mouse::Encoder::new().expect("libghostty mouse encoder"),
            mouse_event: mouse::Event::new().expect("libghostty mouse event"),
            select_anchor: None,
            mouse_held: false,
            session: None,
            error: None,
            title: None,
            process: None,
            cwd: None,
            osc7_seen: false,
            _process_poll: None,
            agent: None,
            _plan_check: None,
            focus: cx.focus_handle(),
            render_state: RenderState::new().expect("libghostty render state"),
            rows: RowIterator::new().expect("libghostty row iterator"),
            cells: CellIterator::new().expect("libghostty cell iterator"),
            encoder: key::Encoder::new().expect("libghostty key encoder"),
            key_event: key::Event::new().expect("libghostty key event"),
            size: (80, 24),
            redraw_on_resize: false,
            cell_width: None,
            metrics_for: None,
            line_height: Fonts::default().terminal_line_height(),
            palette_for: None,
            scroll_remainder: 0.0,
            _reader: None,
            session_generation: 0,
            _reconnect: None,
            agent_terminal: false,
            preview: false,
            context_menu: None,
        }
    }

    pub fn focus(&self, window: &mut Window, cx: &mut gpui::App) {
        window.focus(&self.focus, cx);
    }

    pub fn is_focused(&self, window: &Window) -> bool {
        self.focus.is_focused(window)
    }

    /// Takes keyboard focus the next time it's drawn (used when it replaces a closed tab, where
    /// no window is at hand).
    pub fn focus_next_render(&mut self, cx: &mut Context<Self>) {
        self.focus_on_start = true;
        cx.notify();
    }

    /// The tab title: the foreground process, else the running program's title, else the shell's
    /// name.
    /// The foreground process's name, else the shell's (for its icon, spec 12.2).
    pub fn process_name(&self) -> String {
        self.process.clone().unwrap_or_else(|| self.default_title.clone())
    }

    pub fn display_title(&self) -> String {
        title_of(self.process.as_deref(), self.title.as_deref(), &self.default_title)
    }

    /// The working directory, once known (spec 12.6).
    pub fn cwd(&self) -> Option<&Path> {
        self.cwd.as_deref()
    }

    /// Re-reads the foreground process and its folder; a change retitles the tab or moves the
    /// Explorer (unless the shell reports its folder itself with OSC 7).
    fn check_process(&mut self, cx: &mut Context<Self>) {
        let Some(session) = self.session.as_ref().filter(|s| !s.exited) else {
            self.agent = None;
            self._plan_check = None;
            if self.process.take().is_some() {
                cx.emit(TerminalEvent::TitleChanged);
                cx.notify();
            }
            return;
        };
        let (process, cwd) = session.channel.process();
        if process != self.process {
            self.process = process;
            cx.emit(TerminalEvent::TitleChanged);
            cx.notify();
        }
        if !self.osc7_seen {
            self.set_cwd(cwd, cx);
        }
        self.check_agent(cx);
    }

    /// Whether the foreground process is a coding agent (spec 12.7).
    pub fn runs_agent(&self) -> bool {
        self.agent.is_some()
    }

    /// Notes the agent in the foreground (or that there's none now), then looks for a plan file
    /// it wrote since it started (spec 12.7).
    fn check_agent(&mut self, cx: &mut Context<Self>) {
        let agent = self.process.as_deref().and_then(crate::terminal_agent::agent_of);
        if agent != self.agent.as_ref().map(|run| run.agent) {
            self.agent = agent.map(|agent| AgentRun { agent, since_ms: scry_core::transcript::now_ms(), opened: Default::default(), checking: false });
            self._plan_check = None;
        }
        let Some(run) = self.agent.as_mut().filter(|run| !run.checking) else { return };
        let Some(dir) = run.agent.plan_dir() else { return };
        run.checking = true;
        let since = run.since_ms;
        let found = self.backend.newest_file(PathBuf::from(dir), "md".into(), since);
        self._plan_check = Some(cx.spawn(async move |this, cx| {
            let found = found.await;
            this.update(cx, |this, cx| {
                // Still the same agent run.
                let Some(run) = this.agent.as_mut().filter(|run| run.since_ms == since) else { return };
                run.checking = false;
                if let Some((path, _)) = found.filter(|(path, _)| !run.opened.contains(path)) {
                    cx.emit(TerminalEvent::PlanWritten(path));
                }
            })
            .ok();
        }));
    }

    /// The plan file was opened for its agent: it doesn't open by itself again (spec 12.7).
    pub fn plan_opened(&mut self, path: PathBuf) {
        if let Some(run) = &mut self.agent {
            run.opened.insert(path);
        }
    }

    fn set_cwd(&mut self, cwd: Option<PathBuf>, cx: &mut Context<Self>) {
        if cwd.is_some() && cwd != self.cwd {
            self.cwd = cwd;
            cx.emit(TerminalEvent::CwdChanged);
        }
    }

    /// Starts (or restarts) the shell. `run_agent` types `agent_command` into it.
    fn start(&mut self, run_agent: bool, cx: &mut Context<Self>) {
        self.kill();
        let agent = if run_agent { self.agent_command.clone().filter(|c| !c.trim().is_empty()) } else { None };
        self.osc7_seen = false;
        match spawn(&self.backend, self.cwd.clone(), self.size, agent.as_deref()) {
            Ok((session, output)) => self.run(session, output, cx),
            Err(error) => {
                self.session = None;
                self._reader = None;
                self.error = Some(error);
                cx.notify();
            }
        }
    }

    /// Shows a running shell: feeds its output to the screen and polls its foreground process.
    fn run(&mut self, session: Session, mut output: futures::channel::mpsc::UnboundedReceiver<TerminalOutput>, cx: &mut Context<Self>) {
        self.title = None;
        self.process = None;
        self.palette_for = None;
        self.session = Some(session);
        self.session_generation = self.backend.link_generation();
        self._reconnect = None;
        self.error = None;
        self._reader = Some(cx.spawn(async move |this, cx| {
            while let Some(first) = output.next().await {
                // Batch whatever else already arrived into one update.
                let (mut chunk, mut exited, mut lost) = (Vec::new(), false, false);
                let mut take = |item: TerminalOutput| match item {
                    TerminalOutput::Bytes(bytes) => chunk.extend_from_slice(&bytes),
                    TerminalOutput::Exited => exited = true,
                    TerminalOutput::Lost => lost = true,
                };
                take(first);
                while let Ok(more) = output.try_recv() {
                    take(more);
                }
                let alive = this.update(cx, |this, cx| this.feed(&chunk, exited, cx)).is_ok();
                if lost && !exited {
                    this.update(cx, |this, cx| this.connection_lost(cx)).ok();
                }
                if !alive || exited || lost {
                    break;
                }
            }
        }));
        // No event says when the foreground process changes (VS Code polls too).
        self._process_poll = Some(cx.spawn(async move |this, cx| {
            loop {
                if this.update(cx, |this, cx| this.check_process(cx)).is_err() {
                    break;
                }
                cx.background_executor().timer(std::time::Duration::from_millis(500)).await;
            }
        }));
        cx.notify();
    }

    /// The server connection dropped (6A.3): keep the screen, say so, and re-attach once the
    /// link is back.
    fn connection_lost(&mut self, cx: &mut Context<Self>) {
        let Some(session) = &mut self.session else { return };
        session.terminal.vt_write(b"\r\n\x1b[2m[Connection lost. Reconnecting\xe2\x80\xa6]\x1b[0m\r\n");
        cx.notify();
        let Some(mut changes) = self.backend.link_changes() else { return };
        self._reconnect = Some(cx.spawn(async move |this, cx| {
            loop {
                let back = this
                    .update(cx, |this, _| this.backend.is_connected() && this.backend.link_generation() != this.session_generation)
                    .unwrap_or(false);
                if back {
                    this.update(cx, |this, cx| this.reattach(cx)).ok();
                    return;
                }
                if changes.next().await.is_none() {
                    return;
                }
            }
        }));
    }

    /// Picks the shell up again over the new connection: a fresh screen from the server's
    /// snapshot, or the exited message if the server no longer has it.
    fn reattach(&mut self, cx: &mut Context<Self>) {
        let Some(id) = self.session.as_ref().and_then(|s| s.channel.server_id()) else { return };
        match attach(&self.backend, self.size, id, self.agent_terminal) {
            Ok((session, output)) => {
                self.run(session, output, cx);
                self.await_size();
            }
            Err(_) => {
                let agent_terminal = self.agent_terminal;
                if let Some(session) = &mut self.session {
                    session.exited = true;
                    if !agent_terminal {
                        session.terminal.vt_write(b"\r\n\x1b[2m[The terminal ended while disconnected. Press Enter for a new shell.]\x1b[0m\r\n");
                    }
                }
                cx.notify();
            }
        }
    }

    pub fn restart(&mut self, cx: &mut Context<Self>) {
        self.start(false, cx);
    }

    /// Clears the screen and scrollback, and asks the program to redraw (Ctrl-L).
    pub fn clear(&mut self, cx: &mut Context<Self>) {
        if let Some(session) = &mut self.session {
            session.terminal.vt_write(b"\x1b[H\x1b[2J\x1b[3J");
            session.channel.write(b"\x0c");
        }
        cx.notify();
    }

    /// PTY output → libghostty, then act on what it asks for.
    fn feed(&mut self, bytes: &[u8], exited: bool, cx: &mut Context<Self>) {
        let mut pwd = None;
        self.feed_screen(bytes, exited, &mut pwd, cx);
        if pwd.is_some() {
            self.set_cwd(pwd, cx);
        }
    }

    fn feed_screen(&mut self, bytes: &[u8], exited: bool, pwd: &mut Option<PathBuf>, cx: &mut Context<Self>) {
        let Some(session) = &mut self.session else { return };
        session.terminal.vt_write(bytes);
        let events: Vec<Event> = session.terminal.events().collect();
        for event in events {
            match event {
                Event::PtyWrite(reply) => {
                    session.channel.write(&reply);
                }
                Event::TitleChanged(title) => {
                    let title = Some(title).filter(|t| !t.is_empty());
                    if title != self.title {
                        self.title = title;
                        cx.emit(TerminalEvent::TitleChanged);
                    }
                }
                // Only a local shell's reports are trusted: a remote server's terminals have
                // their folder polled on the server (one inside `ssh` names another host).
                Event::PwdChanged(raw) if !self.backend.is_remote() => {
                    if let Some(path) = parse_pwd(&raw, local_host_name().as_deref()) {
                        self.osc7_seen = true;
                        *pwd = Some(path);
                    }
                }
                _ => {}
            }
        }
        if exited && !session.exited {
            session.exited = true;
            if !self.agent_terminal {
                session.terminal.vt_write(b"\r\n\x1b[2m[Process exited. Press Enter to restart.]\x1b[0m\r\n");
            }
        }
        cx.notify();
    }

    fn write(&mut self, bytes: &[u8]) {
        if let Some(session) = &mut self.session {
            // Typing brings the view back to the live screen and drops any selection.
            session.terminal.scroll_viewport(ScrollViewport::Bottom);
            let _ = session.terminal.set_selection(None);
            session.channel.write(bytes);
        }
    }

    /// After attaching: the replayed screen was laid out for the fresh grid, not the pane, so
    /// the next frame's size goes to the program as a change it redraws for (spec 12.5).
    fn await_size(&mut self) {
        self.redraw_on_resize = true;
        self.size = (0, 0);
    }

    fn resize(&mut self, cols: u16, rows: u16, cell_width: f32) {
        if cols == 0 || rows == 0 {
            return;
        }
        self.size = (cols, rows);
        let nudge = std::mem::take(&mut self.redraw_on_resize);
        if let Some(session) = &mut self.session {
            // A row shorter and back: a size change (SIGWINCH) even when the server's PTY
            // already had this size, so the program redraws.
            if nudge && rows > 1 {
                session.channel.resize(cols, rows - 1);
            }
            session.channel.resize(cols, rows);
            let _ = session.terminal.resize(cols, rows, cell_width.round() as u32, self.line_height as u32);
        }
    }

    fn on_key_down(&mut self, event: &KeyDownEvent, _: &mut Window, cx: &mut Context<Self>) {
        let keystroke = &event.keystroke;
        let mods = &keystroke.modifiers;
        if self.preview || (self.agent_terminal && self.session.as_ref().is_some_and(|s| s.exited)) {
            return;
        }
        if self.session.as_ref().is_some_and(|s| s.exited) {
            if keystroke.key == "enter" {
                self.restart(cx);
                cx.stop_propagation();
            }
            return;
        }
        if mods.platform {
            // ⌘V pastes, ⌘C copies the selection; other ⌘ shortcuts belong to the app.
            match keystroke.key.as_str() {
                "v" => {
                    if let Some(text) = cx.read_from_clipboard().and_then(|item| item.text()) {
                        self.paste(&text);
                    }
                    cx.stop_propagation();
                }
                "c" => {
                    if let Some(text) = self.selected_text() {
                        cx.write_to_clipboard(gpui::ClipboardItem::new_string(text));
                        cx.stop_propagation();
                    }
                }
                "a" => {
                    if let Some(session) = &self.session {
                        if let Ok(Some(all)) = session.terminal.select_all() {
                            let _ = session.terminal.set_selection(Some(&all));
                        }
                    }
                    cx.notify();
                    cx.stop_propagation();
                }
                _ => {}
            }
            return;
        }
        // ⌃⇧ letter chords belong to the app too (⌃⇧G Source Control), like VS Code's terminal;
        // a terminal can't tell them from the ⌃ letter anyway (spec 5.3).
        if mods.control && mods.shift && !mods.alt && keystroke.key.len() == 1 && keystroke.key.chars().all(|c| c.is_ascii_alphabetic()) {
            return;
        }
        let Some(session) = &self.session else { return };
        let Some(code) = key_code(&keystroke.key) else {
            // Unknown key: send its text if it has any.
            if let Some(text) = keystroke.key_char.clone() {
                self.write(text.as_bytes());
                cx.stop_propagation();
            }
            return;
        };

        let mut key_mods = Mods::empty();
        if mods.shift {
            key_mods |= Mods::SHIFT;
        }
        if mods.control {
            key_mods |= Mods::CTRL;
        }
        if mods.alt {
            key_mods |= Mods::ALT;
        }
        // Real key events carry their text; synthesized ones may only name the key.
        let text = keystroke
            .key_char
            .clone()
            .or_else(|| (keystroke.key == "space").then(|| " ".to_string()))
            .filter(|_| !mods.control);
        self.key_event
            .set_action(if event.is_held { Action::Repeat } else { Action::Press })
            .set_key(code)
            .set_mods(key_mods)
            .set_utf8(text.clone());
        if let Some(c) = keystroke.key.chars().next().filter(|_| keystroke.key.chars().count() == 1) {
            self.key_event.set_unshifted_codepoint(c);
        }
        self.encoder.set_options_from_terminal(&session.terminal);
        let mut bytes = Vec::new();
        if self.encoder.encode_to_vec(&self.key_event, &mut bytes).is_err() || bytes.is_empty() {
            bytes = text.map(String::into_bytes).unwrap_or_default();
        }
        if !bytes.is_empty() {
            self.write(&bytes);
        }
        cx.stop_propagation();
    }

    /// Types text into the program as a paste (Add to Agent, spec 12.7).
    pub fn type_text(&mut self, text: &str) {
        self.paste(text);
    }

    /// Pastes text, bracketed when the program asked for it (so agents see it as one paste).
    fn paste(&mut self, text: &str) {
        let Some(session) = &self.session else { return };
        let bracketed = session.terminal.mode(Mode::BRACKETED_PASTE).unwrap_or(false);
        let mut data = text.as_bytes().to_vec();
        let mut out = vec![0u8; data.len() * 2 + 16];
        let bytes = match ghostty_vt::paste::encode(&mut data, bracketed, &mut out) {
            Ok(n) => out[..n].to_vec(),
            Err(_) => text.replace('\n', "\r").into_bytes(),
        };
        self.write(&bytes);
    }

    fn on_scroll(&mut self, event: &ScrollEvent, _: &mut Window, cx: &mut Context<Self>) {
        let Some(session) = &self.session else { return };
        let delta = f32::from(event.delta.pixel_delta(px(self.line_height)).y);
        self.scroll_remainder += delta / self.line_height;
        let lines = self.scroll_remainder.trunc();
        if lines == 0.0 {
            return;
        }
        self.scroll_remainder -= lines;
        let up = lines > 0.0;
        let count = lines.abs() as usize;
        let tracking = session.terminal.is_mouse_tracking().unwrap_or(false) && !event.modifiers.shift;
        let alternate = session.terminal.active_screen().ok() == Some(Screen::Alternate);
        if tracking {
            // The program handles the wheel (buttons 4 and 5).
            let button = if up { mouse::Button::Four } else { mouse::Button::Five };
            for _ in 0..count {
                self.send_mouse(mouse::Action::Press, Some(button), event.position, &event.modifiers);
            }
        } else if alternate && session.terminal.mode(Mode::ALT_SCROLL).unwrap_or(true) {
            // Full-screen programs without mouse support (less, man…): arrow keys, like xterm.
            let application = session.terminal.mode(Mode::DECCKM).unwrap_or(false);
            let key: &[u8] = match (up, application) {
                (true, false) => b"\x1b[A",
                (false, false) => b"\x1b[B",
                (true, true) => b"\x1bOA",
                (false, true) => b"\x1bOB",
            };
            let bytes = key.repeat(count);
            if let Some(session) = &mut self.session {
                session.channel.write(&bytes);
            }
        } else if let Some(session) = &mut self.session {
            // Wheel down (negative delta) moves toward the live screen.
            session.terminal.scroll_viewport(ScrollViewport::Delta(-(lines as isize)));
        }
        cx.notify();
    }

    // MARK: Mouse: selection, or passed to programs that track the mouse

    /// The viewport cell under a window position.
    fn cell_at(&self, position: gpui::Point<Pixels>) -> (u16, u16) {
        let origin = self.content_origin.get();
        let width = self.cell_width.unwrap_or(7.2);
        let x = (f32::from(position.x - origin.x) / width).floor().max(0.0) as u16;
        let y = (f32::from(position.y - origin.y) / self.line_height).floor().max(0.0) as u16;
        (x.min(self.size.0.saturating_sub(1)), y.min(self.size.1.saturating_sub(1)))
    }

    fn tracking_mouse(&self, modifiers: &gpui::Modifiers) -> bool {
        // Shift forces Scry's own selection, like in most terminals.
        !modifiers.shift && self.session.as_ref().is_some_and(|s| s.terminal.is_mouse_tracking().unwrap_or(false))
    }

    fn send_mouse(&mut self, action: mouse::Action, button: Option<mouse::Button>, position: gpui::Point<Pixels>, modifiers: &gpui::Modifiers) {
        let bytes = self.encode_mouse(action, button, position, modifiers);
        if let Some(session) = &mut self.session
            && !bytes.is_empty()
        {
            session.channel.write(&bytes);
        }
    }

    /// The escape sequence for a mouse event, in whatever mouse protocol the program asked for.
    fn encode_mouse(&mut self, action: mouse::Action, button: Option<mouse::Button>, position: gpui::Point<Pixels>, modifiers: &gpui::Modifiers) -> Vec<u8> {
        let Some(session) = &self.session else { return Vec::new() };
        let width = self.cell_width.unwrap_or(7.2);
        let origin = self.content_origin.get();
        self.mouse_encoder.set_options_from_terminal(&session.terminal);
        self.mouse_encoder
            .set_size(mouse::EncoderSize {
                screen_width: (self.size.0 as f32 * width) as u32,
                screen_height: (self.size.1 as f32 * self.line_height) as u32,
                cell_width: width.round().max(1.0) as u32,
                cell_height: self.line_height as u32,
                padding_top: 0,
                padding_bottom: 0,
                padding_right: 0,
                padding_left: 0,
            })
            .set_any_button_pressed(self.mouse_held);
        let mut mods = Mods::empty();
        if modifiers.shift {
            mods |= Mods::SHIFT;
        }
        if modifiers.control {
            mods |= Mods::CTRL;
        }
        if modifiers.alt {
            mods |= Mods::ALT;
        }
        self.mouse_event.set_action(action).set_button(button).set_mods(mods).set_position(mouse::Position {
            x: f32::from(position.x - origin.x),
            y: f32::from(position.y - origin.y),
        });
        let mut bytes = Vec::new();
        if self.mouse_encoder.encode_to_vec(&self.mouse_event, &mut bytes).is_err() {
            bytes.clear();
        }
        bytes
    }

    fn on_mouse_down(&mut self, event: &MouseDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        window.focus(&self.focus, cx);
        if self.tracking_mouse(&event.modifiers) {
            self.mouse_held = true;
            self.send_mouse(mouse::Action::Press, Some(mouse::Button::Left), event.position, &event.modifiers);
            return;
        }
        let cell = self.cell_at(event.position);
        let Some(session) = &self.session else { return };
        let Ok(grid) = session.terminal.grid_ref(viewport(cell)) else { return };
        match event.click_count {
            2 => {
                if let Ok(Some(word)) = session.terminal.select_word(SelectWordOptions::new(grid)) {
                    let _ = session.terminal.set_selection(Some(&word));
                }
                self.select_anchor = None;
            }
            n if n >= 3 => {
                if let Ok(Some(line)) = session.terminal.select_line(SelectLineOptions::new(grid)) {
                    let _ = session.terminal.set_selection(Some(&line));
                }
                self.select_anchor = None;
            }
            _ => {
                let _ = session.terminal.set_selection(None);
                self.select_anchor = Some(cell);
            }
        }
        cx.notify();
    }

    fn on_mouse_move(&mut self, event: &MouseMoveEvent, _: &mut Window, cx: &mut Context<Self>) {
        if self.mouse_held {
            self.send_mouse(mouse::Action::Motion, Some(mouse::Button::Left), event.position, &event.modifiers);
            return;
        }
        let (Some(anchor), Some(MouseButton::Left)) = (self.select_anchor, event.pressed_button) else { return };
        let cell = self.cell_at(event.position);
        self.select_cells(anchor, cell, event.modifiers.alt);
        cx.notify();
    }

    /// Selects from one viewport cell to another (⌥ for a rectangle).
    fn select_cells(&self, from: (u16, u16), to: (u16, u16), rectangle: bool) {
        let Some(session) = &self.session else { return };
        if let (Ok(start), Ok(end)) = (session.terminal.grid_ref(viewport(from)), session.terminal.grid_ref(viewport(to))) {
            let _ = session.terminal.set_selection(Some(&Selection::new(start, end, rectangle)));
        }
    }

    fn on_mouse_up(&mut self, event: &MouseUpEvent, _: &mut Window, _: &mut Context<Self>) {
        if self.mouse_held {
            self.mouse_held = false;
            self.send_mouse(mouse::Action::Release, Some(mouse::Button::Left), event.position, &event.modifiers);
        }
        self.select_anchor = None;
    }

    /// A right-click: focus, keep the selection (for Copy) and ask the project for the menu.
    fn on_right_mouse_down(&mut self, event: &MouseDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        window.focus(&self.focus, cx);
        if self.preview {
            return;
        }
        cx.stop_propagation();
        cx.emit(TerminalEvent::ContextMenu(event.position));
    }

    /// Whether keys and pastes reach a program (not a preview, not an agent's finished command).
    fn accepts_input(&self) -> bool {
        !self.preview && self.session.as_ref().is_some_and(|s| !s.exited)
    }

    fn on_copy(&mut self, _: &crate::actions::TerminalCopy, _: &mut Window, cx: &mut Context<Self>) {
        match self.selected_text() {
            Some(text) => cx.write_to_clipboard(gpui::ClipboardItem::new_string(text)),
            // Nothing selected: ⌘C goes on to the key handler (and the app), as before.
            None => cx.propagate(),
        }
    }

    fn on_paste(&mut self, _: &crate::actions::TerminalPaste, _: &mut Window, cx: &mut Context<Self>) {
        if !self.accepts_input() {
            return;
        }
        if let Some(text) = cx.read_from_clipboard().and_then(|item| item.text()) {
            self.paste(&text);
        }
    }

    fn on_select_all(&mut self, _: &crate::actions::TerminalSelectAll, _: &mut Window, cx: &mut Context<Self>) {
        if self.preview {
            return;
        }
        if let Some(session) = &self.session
            && let Ok(Some(all)) = session.terminal.select_all()
        {
            let _ = session.terminal.set_selection(Some(&all));
        }
        cx.notify();
    }

    /// The right-click menu (spec 12.1): copy and paste, then the pane's split, float, full and
    /// close, as in its header. Native on macOS; GPUI Kit's drawn menu elsewhere.
    pub fn open_context_menu(&mut self, at: gpui::Point<Pixels>, pane: PaneState, window: &mut Window, cx: &mut Context<Self>) {
        use crate::actions::{ClearTerminal, CloseTab, SplitDown, SplitRight, TerminalCopy, TerminalPaste, TerminalSelectAll, ToggleFloatPane, ToggleZoomPane};
        use crate::native_menu::MenuEntry;
        let mut entries: Vec<MenuEntry> = vec![
            Some(("Copy", Box::new(TerminalCopy), self.selected_text().is_none())),
            Some(("Paste", Box::new(TerminalPaste), !self.accepts_input() || cx.read_from_clipboard().and_then(|i| i.text()).is_none())),
            Some(("Select All", Box::new(TerminalSelectAll), self.session.is_none())),
            None,
            Some(("Split Right", Box::new(SplitRight), false)),
            Some(("Split Down", Box::new(SplitDown), false)),
            Some((if pane.floating { "Dock Pane" } else { "Float Pane" }, Box::new(ToggleFloatPane), false)),
        ];
        if !pane.floating {
            entries.push(Some((if pane.zoomed { "Exit Full Pane" } else { "Full Pane" }, Box::new(ToggleZoomPane), false)));
        }
        entries.extend([
            None,
            Some(("Clear Terminal", Box::new(ClearTerminal) as Box<dyn gpui::Action>, self.session.is_none())),
            None,
            Some(("Close Terminal", Box::new(CloseTab), false)),
        ]);
        let focus = self.focus.clone();

        #[cfg(target_os = "macos")]
        {
            let items = crate::native_menu::menu_items(entries, &focus, window);
            crate::native_menu::show(items, focus, at, window, cx);
        }

        #[cfg(not(target_os = "macos"))]
        {
            use gpui_kit::component::menu::PopupMenu;
            let menu = PopupMenu::build(window, cx, move |mut menu, _, _| {
                menu = menu.action_context(focus).min_w(px(200.));
                for entry in entries {
                    menu = match entry {
                        None => menu.separator(),
                        Some((label, action, disabled)) => menu.menu_with_disabled(label, action, disabled),
                    };
                }
                menu
            });
            let dismissed = cx.subscribe(&menu, |this, _, _: &gpui::DismissEvent, cx| {
                this.context_menu = None;
                cx.notify();
            });
            menu.read(cx).focus_handle(cx).focus(window, cx);
            self.context_menu = Some((menu, at, dismissed));
        }
        cx.notify();
    }

    /// The selected text, with soft-wrapped lines joined and trailing blanks trimmed.
    fn selected_text(&self) -> Option<String> {
        let session = self.session.as_ref()?;
        let bytes = session
            .terminal
            .format_selection_alloc(FormatOptions::new().with_unwrap(true).with_trim(true))
            .ok()??;
        let text = String::from_utf8_lossy(&bytes).into_owned();
        (!text.is_empty()).then_some(text)
    }

    /// VS Code's terminal colors for the current theme.
    fn apply_palette(&mut self, theme: &Theme) {
        if self.palette_for.as_ref() == Some(&theme.terminal) {
            return;
        }
        let Some(session) = &mut self.session else { return };
        self.palette_for = Some(theme.terminal.clone());
        let to_rgb = |c: gpui::Rgba| RgbColor {
            r: (c.r * 255.0).round() as u8,
            g: (c.g * 255.0).round() as u8,
            b: (c.b * 255.0).round() as u8,
        };
        if let Ok(mut palette) = session.terminal.default_color_palette() {
            for (i, hex) in theme.terminal_ansi().iter().enumerate() {
                palette.0[i] = to_rgb(gpui::rgb(*hex));
            }
            let _ = session.terminal.set_default_color_palette(Some(Palette(palette.0)));
        }
        let colors = &theme.terminal;
        let _ = session.terminal.set_default_bg_color(Some(to_rgb(crate::theme::rgba(colors.background))));
        let _ = session.terminal.set_default_fg_color(Some(to_rgb(crate::theme::rgba(colors.foreground))));
        let _ = session.terminal.set_default_cursor_color(Some(to_rgb(crate::theme::rgba(colors.cursor))));
    }
}

/// Starts a login shell through the backend and a libghostty terminal for its screen. Returns the
/// session and a stream of output chunks; an empty chunk means the shell exited.
/// With `agent`, the shell runs it first, then stays open as a normal shell (spec 12.3).
fn spawn(
    backend: &Backend,
    cwd: Option<PathBuf>,
    (cols, rows): (u16, u16),
    agent: Option<&str>,
) -> Result<(Session, futures::channel::mpsc::UnboundedReceiver<TerminalOutput>), String> {
    let (cols, rows) = if cols == 0 || rows == 0 { (80, 24) } else { (cols, rows) };
    let terminal = Terminal::new(TerminalOptions { cols, rows, ..Default::default() })
        .map_err(|e| format!("couldn't create the terminal: {e:?}"))?;
    // Ghostty's own terminfo describes exactly what libghostty supports.
    let mut env = match ghostty_vt::terminfo::dir() {
        Ok(dir) => vec![("TERM".to_string(), "xterm-ghostty".to_string()), ("TERMINFO".to_string(), dir.to_string_lossy().into_owned())],
        Err(_) => vec![("TERM".to_string(), "xterm-256color".to_string())],
    };
    env.push(("COLORTERM".into(), "truecolor".into()));
    env.push(("TERM_PROGRAM".into(), "scry".into()));
    let (channel, output) = backend.spawn_terminal(cwd, (cols, rows), agent, env)?;
    Ok((Session { terminal, channel, exited: false }, output))
}

/// A shell's working-directory report (spec 12.6): OSC 7's `file://host/path` (percent-encoded),
/// or a bare absolute path (OSC 1337 `CurrentDir`). A URI naming a host other than this one (or
/// `localhost`) is ignored: the shell is on another machine, e.g. inside `ssh`.
pub fn parse_pwd(raw: &str, local_host: Option<&str>) -> Option<PathBuf> {
    let raw = raw.trim();
    let Some(rest) = raw.strip_prefix("file://") else {
        return raw.starts_with('/').then(|| PathBuf::from(raw));
    };
    let slash = rest.find('/')?;
    let (host, path) = rest.split_at(slash);
    let same_host = |name: &str| host.eq_ignore_ascii_case(name) || host.split('.').next().is_some_and(|h| h.eq_ignore_ascii_case(name.split('.').next().unwrap_or(name)));
    if !(host.is_empty() || host.eq_ignore_ascii_case("localhost") || local_host.is_some_and(same_host)) {
        return None;
    }
    let mut bytes = Vec::with_capacity(path.len());
    let mut iter = path.bytes();
    while let Some(b) = iter.next() {
        if b == b'%' {
            let hex = [iter.next()?, iter.next()?];
            bytes.push(u8::from_str_radix(std::str::from_utf8(&hex).ok()?, 16).ok()?);
        } else {
            bytes.push(b);
        }
    }
    use std::os::unix::ffi::OsStringExt as _;
    Some(PathBuf::from(std::ffi::OsString::from_vec(bytes)))
}

/// This machine's host name, for OSC 7's host check.
fn local_host_name() -> Option<String> {
    let mut buffer = [0u8; 256];
    // SAFETY: gethostname writes at most `buffer.len()` bytes, NUL-terminated when it fits.
    let ok = unsafe { libc::gethostname(buffer.as_mut_ptr().cast(), buffer.len()) } == 0;
    let end = buffer.iter().position(|&b| b == 0)?;
    ok.then(|| String::from_utf8_lossy(&buffer[..end]).into_owned())
}

/// Attaches to a server's terminal with a fresh libghostty terminal, which the snapshot at the
/// start of its output fills in.
fn attach(
    backend: &Backend,
    (cols, rows): (u16, u16),
    id: u64,
    agent_terminal: bool,
) -> Result<(Session, futures::channel::mpsc::UnboundedReceiver<TerminalOutput>), String> {
    let (channel, output) = if agent_terminal { backend.attach_agent_terminal(id)? } else { backend.attach_terminal(id)? };
    // The snapshot's own grid: replayed into any other, its lines wrap at the wrong column and
    // the program's redraws land on the wrong rows. The pane's size follows as a resize, which
    // reflows. Else the pane's size, or a default until the first frame measures it.
    let (cols, rows) = match channel.snapshot_size() {
        Some(size) => size,
        None if cols == 0 || rows == 0 => (80, 24),
        None => (cols, rows),
    };
    let terminal = Terminal::new(TerminalOptions { cols, rows, ..Default::default() })
        .map_err(|e| format!("couldn't create the terminal: {e:?}"))?;
    Ok((Session { terminal, channel, exited: false }, output))
}

/// GPUI key name → libghostty key code (physical key, US layout names).
fn key_code(name: &str) -> Option<key::Key> {
    use key::Key as K;
    let mut chars = name.chars();
    if let (Some(c), None) = (chars.next(), chars.clone().next()) {
        return Some(match c.to_ascii_lowercase() {
            'a' => K::A, 'b' => K::B, 'c' => K::C, 'd' => K::D, 'e' => K::E, 'f' => K::F, 'g' => K::G,
            'h' => K::H, 'i' => K::I, 'j' => K::J, 'k' => K::K, 'l' => K::L, 'm' => K::M, 'n' => K::N,
            'o' => K::O, 'p' => K::P, 'q' => K::Q, 'r' => K::R, 's' => K::S, 't' => K::T, 'u' => K::U,
            'v' => K::V, 'w' => K::W, 'x' => K::X, 'y' => K::Y, 'z' => K::Z,
            '0' => K::Digit0, '1' => K::Digit1, '2' => K::Digit2, '3' => K::Digit3, '4' => K::Digit4,
            '5' => K::Digit5, '6' => K::Digit6, '7' => K::Digit7, '8' => K::Digit8, '9' => K::Digit9,
            '`' => K::Backquote, '\\' => K::Backslash, '[' => K::BracketLeft, ']' => K::BracketRight,
            ',' => K::Comma, '=' => K::Equal, '-' => K::Minus, '.' => K::Period, '\'' => K::Quote,
            ';' => K::Semicolon, '/' => K::Slash,
            _ => return None,
        });
    }
    Some(match name {
        "enter" => K::Enter,
        "escape" => K::Escape,
        "backspace" => K::Backspace,
        "delete" => K::Delete,
        "tab" => K::Tab,
        "space" => K::Space,
        "up" => K::ArrowUp,
        "down" => K::ArrowDown,
        "left" => K::ArrowLeft,
        "right" => K::ArrowRight,
        "home" => K::Home,
        "end" => K::End,
        "pageup" => K::PageUp,
        "pagedown" => K::PageDown,
        "insert" => K::Insert,
        "f1" => K::F1, "f2" => K::F2, "f3" => K::F3, "f4" => K::F4, "f5" => K::F5, "f6" => K::F6,
        "f7" => K::F7, "f8" => K::F8, "f9" => K::F9,
        _ => return None,
    })
}

/// The tab title: the foreground process, else the running program's title, else the default (the
/// shell's name).
fn title_of(process: Option<&str>, title: Option<&str>, default: &str) -> String {
    process.or(title).unwrap_or(default).to_string()
}

/// The login shell's name (`zsh`), from `$SHELL`.
fn shell_name() -> String {
    let shell = scry_core::pty::login_shell();
    shell.rsplit('/').next().unwrap_or(&shell).to_string()
}

fn hsla(c: RgbColor) -> Hsla {
    gpui::rgb(((c.r as u32) << 16) | ((c.g as u32) << 8) | c.b as u32).into()
}

impl Render for TerminalView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        crate::frame_counter::rendered("TerminalView");
        let theme = Theme::get(cx).clone();
        self.apply_palette(&theme);
        if std::mem::take(&mut self.focus_on_start) {
            window.focus(&self.focus, cx);
        }
        let focused = self.focus.is_focused(window);

        // Cell size from the font; measured again when the font settings change.
        let fonts = Fonts::get(cx).clone();
        if self.metrics_for.as_ref() != Some(&fonts) {
            let font_id = window.text_system().resolve_font(&font(fonts.code.clone()));
            // Whole pixels, rounded as Ghostty does (9.03 → 9), so every cell starts on a pixel
            // (spec 12.4).
            self.cell_width = Some(
                window
                    .text_system()
                    .advance(font_id, px(fonts.terminal_size), 'm')
                    .map(|size| f32::from(size.width))
                    .map(f32::round)
                    .unwrap_or((fonts.terminal_size * 0.6).round())
                    .max(1.0),
            );
            // The row height from the font's own metrics, like Ghostty: ascent + descent, times the
            // line spacing (Ghostty's `adjust-cell-height`), rounded (SF Mono 15: 18 px rows).
            let size = px(fonts.terminal_size);
            let ascent = f32::from(window.text_system().ascent(font_id, size));
            let descent = f32::from(window.text_system().descent(font_id, size)).abs();
            self.line_height = ((ascent + descent) * fonts.terminal_spacing).round().max(1.0);
            if self.metrics_for.is_some() {
                self.size = (0, 0); // re-fit the PTY to the new cell size
            }
            self.metrics_for = Some(fonts.clone());
        }
        let cell_width = self.cell_width.unwrap_or(7.2);
        let line_height = self.line_height;

        let root = div()
            .id("terminal")
            .key_context("Terminal")
            .track_focus(&self.focus)
            .on_key_down(cx.listener(Self::on_key_down))
            .on_scroll(cx.listener(Self::on_scroll))
            .on_mouse_down(MouseButton::Left, cx.listener(Self::on_mouse_down))
            .on_mouse_down(MouseButton::Right, cx.listener(Self::on_right_mouse_down))
            .on_action(cx.listener(Self::on_copy))
            .on_action(cx.listener(Self::on_paste))
            .on_action(cx.listener(Self::on_select_all))
            .on_mouse_move(cx.listener(Self::on_mouse_move))
            .on_mouse_up(MouseButton::Left, cx.listener(Self::on_mouse_up))
            .relative()
            .flex()
            .flex_col()
            .size_full() // cached view: laid out as its own root
            .min_h_0()
            .overflow_hidden()
            .p(px(PADDING))
            .bg(theme.editor)
            .font(fonts.terminal_font())
            .text_size(px(fonts.terminal_size))
            .line_height(px(line_height))
            .cursor_text();

        // The drawn context menu (off macOS), above everything, where the right-click was.
        let context_menu = self.context_menu.as_ref().map(|(menu, at, _)| {
            gpui::deferred(gpui::anchored().position(*at).snap_to_window_with_margin(px(8.)).child(menu.clone())).with_priority(2)
        });
        let root = root.children(context_menu);

        if let Some(error) = &self.error {
            let error = if self.agent_terminal { error.clone() } else { format!("Terminal failed to start: {error}") };
            return root.child(div().text_color(theme.git_deleted).child(error));
        }

        // In the agent panel: the last lines with something on them, at the server's size, as
        // tall as they are (spec 14.2).
        if self.preview {
            let mut rows = self.screen_rows(&theme, false);
            while rows.last().is_some_and(|r| r.text.trim().is_empty()) {
                rows.pop();
            }
            let rows: Vec<GridRow> = rows.split_off(rows.len().saturating_sub(PREVIEW_ROWS));
            let height = rows.len().max(1) as f32 * line_height + 2.0 * PADDING;
            let (code_font, font_size) = (fonts.terminal_font(), px(fonts.terminal_size));
            let symbol_font = fonts.symbol_fallbacks.first().map(|name| font(name.clone()));
            let grid = canvas(
                |_, _, _| {},
                move |bounds, _, window, _| paint_grid(&rows, bounds.origin, cell_width, line_height, &code_font, symbol_font.as_ref(), font_size, window),
            )
            .absolute()
            .top(px(PADDING))
            .left(px(PADDING))
            .right(px(PADDING))
            .bottom(px(PADDING));
            return div()
                .id("terminal-preview")
                .relative()
                .w_full()
                .h(px(height))
                .overflow_hidden()
                .rounded(px(6.))
                .bg(theme.editor)
                .font(fonts.terminal_font())
                .text_size(px(fonts.terminal_size))
                .line_height(px(line_height))
                .child(grid);
        }

        // Fit the PTY to the panel: measure the available area each frame.
        let entity = cx.entity().downgrade();
        let origin = self.content_origin.clone();
        let sizer = canvas(
            move |bounds, _window, cx| {
                origin.set(bounds.origin);
                let cols = (f32::from(bounds.size.width) / cell_width).floor().max(2.0) as u16;
                let rows = (f32::from(bounds.size.height) / line_height).floor().max(1.0) as u16;
                entity
                    .update(cx, |this, cx| {
                        if this.size != (cols, rows) {
                            this.resize(cols, rows, cell_width);
                            cx.notify();
                        }
                    })
                    .ok();
            },
            |_, _, _, _| {},
        )
        .absolute()
        .top(px(PADDING))
        .left(px(PADDING))
        .right(px(PADDING))
        .bottom(px(PADDING));

        // The screen, painted on the pixel grid (spec 12.4).
        let rows = self.screen_rows(&theme, focused);
        let (code_font, font_size) = (fonts.terminal_font(), px(fonts.terminal_size));
        let symbol_font = fonts.symbol_fallbacks.first().map(|name| font(name.clone()));
        let grid = canvas(
            |_, _, _| {},
            move |bounds, _, window, _| paint_grid(&rows, bounds.origin, cell_width, line_height, &code_font, symbol_font.as_ref(), font_size, window),
        )
        .absolute()
        .top(px(PADDING))
        .left(px(PADDING))
        .right(px(PADDING))
        .bottom(px(PADDING));
        root.child(sizer).child(grid)
    }
}

impl TerminalView {
    /// The visible screen, row by row: text, styles and where each cell starts.
    fn screen_rows(&mut self, theme: &Theme, focused: bool) -> Vec<GridRow> {
        let Some(session) = &self.session else { return Vec::new() };
        let Ok(snapshot) = self.render_state.update(&session.terminal) else { return Vec::new() };
        let colors = snapshot.colors().ok();
        let cursor = snapshot.cursor().ok();
        let default_bg = colors.as_ref().map(|c| hsla(c.background)).unwrap_or(theme.editor.into());
        let default_fg = colors.as_ref().map(|c| hsla(c.foreground)).unwrap_or(theme.foreground.into());
        let cursor_color: Hsla = colors.as_ref().and_then(|c| c.cursor).map(hsla).unwrap_or(theme.cursor.into());

        let mut lines = Vec::new();
        let Ok(mut row_iter) = self.rows.update(&snapshot) else { return lines };
        let mut y: u16 = 0;
        while let Some(row) = row_iter.next() {
            let mut text = String::new();
            let mut runs: Vec<(std::ops::Range<usize>, HighlightStyle)> = Vec::new();
            let mut cell_starts: Vec<usize> = Vec::new();
            if let Ok(mut cell_iter) = self.cells.update(row) {
                let mut grapheme = String::new();
                while let Some(cell) = cell_iter.next() {
                    let wide = cell.raw_cell().and_then(|c| c.wide()).unwrap_or(CellWide::Narrow);
                    let start = text.len();
                    cell_starts.push(start);
                    if wide == CellWide::SpacerTail {
                        continue; // the wide glyph before it already covers this cell
                    }
                    grapheme.clear();
                    let _ = cell.graphemes_utf8(&mut grapheme);
                    if grapheme.is_empty() || grapheme.starts_with('\0') {
                        text.push(' ');
                    } else {
                        text.push_str(&grapheme);
                    }
                    let end = text.len();

                    let style = cell.style().unwrap_or_default();
                    let mut fg = cell.fg_color().ok().flatten().map(hsla);
                    let mut bg = cell.bg_color().ok().flatten().map(hsla);
                    if style.inverse {
                        let (f, b) = (fg.unwrap_or(default_fg), bg.unwrap_or(default_bg));
                        fg = Some(b);
                        bg = Some(f);
                    }
                    if style.faint {
                        fg = Some(fg.unwrap_or(default_fg).opacity(0.6));
                    }
                    if style.invisible {
                        fg = Some(bg.unwrap_or(default_bg));
                    }
                    let mut highlight = HighlightStyle { color: fg, background_color: bg, ..Default::default() };
                    if style.bold {
                        highlight.font_weight = Some(FontWeight::BOLD);
                    }
                    if style.italic {
                        highlight.font_style = Some(FontStyle::Italic);
                    }
                    if style.underline != Underline::None {
                        highlight.underline = Some(UnderlineStyle { thickness: px(1.), color: fg, wavy: style.underline == Underline::Curly });
                    }
                    if style.strikethrough {
                        highlight.strikethrough = Some(StrikethroughStyle { thickness: px(1.), color: fg });
                    }
                    if cell.is_selected().unwrap_or(false) {
                        highlight.background_color = Some(theme.selection_bg.into());
                    }
                    if highlight != HighlightStyle::default() {
                        runs.push((start..end, highlight));
                    }
                }
            }
            cell_starts.push(text.len());

            // Block cursor (outline-ish when the panel isn't focused).
            if let Some(cursor) = cursor.filter(|c| c.visible)
                && let Some(at) = cursor.viewport.filter(|v| v.y == y)
                && let Some(&start) = cell_starts.get(at.x as usize)
            {
                let end = cell_starts.iter().copied().find(|&s| s > start).unwrap_or(text.len()).max(start);
                if end > start {
                    let style = if focused {
                        HighlightStyle { color: Some(default_bg), background_color: Some(cursor_color), ..Default::default() }
                    } else {
                        HighlightStyle { background_color: Some(cursor_color.opacity(0.35)), ..Default::default() }
                    };
                    runs.push((start..end, style));
                }
            }

            let runs: Vec<_> = gpui::combine_highlights(std::iter::empty(), runs).collect();
            lines.push(GridRow { text: SharedString::from(text), runs, cells: cell_starts, default_fg });
            y += 1;
        }
        let _ = snapshot.clean();
        lines
    }
}

/// One screen row to paint: its text, merged styles by byte range, and the byte where each cell
/// starts (one more at the end).
struct GridRow {
    text: SharedString,
    runs: Vec<(std::ops::Range<usize>, HighlightStyle)>,
    cells: Vec<usize>,
    default_fg: Hsla,
}

impl GridRow {
    /// The cell holding byte `index`.
    fn column(&self, index: usize) -> usize {
        self.cells.partition_point(|&start| start <= index).saturating_sub(1)
    }

    /// The style at byte `index`.
    fn style_at(&self, index: usize) -> Option<&HighlightStyle> {
        self.runs.iter().find(|(range, _)| range.contains(&index)).map(|(_, style)| style)
    }
}

/// Paints the screen on the pixel grid (spec 12.4): each row's backgrounds, then each glyph at
/// its cell's whole-pixel x on a whole-pixel baseline, then underlines and strikethroughs. The
/// row is shaped once for its glyphs (and fallback fonts); only their positions are replaced.
#[allow(clippy::too_many_arguments)]
fn paint_grid(
    rows: &[GridRow],
    origin: gpui::Point<Pixels>,
    cell_width: f32,
    line_height: f32,
    base: &gpui::Font,
    symbol: Option<&gpui::Font>,
    font_size: Pixels,
    window: &mut Window,
) {
    let origin = gpui::point(px(f32::from(origin.x).round()), px(f32::from(origin.y).round()));
    let base_id = window.text_system().resolve_font(base);
    // The cell and the font's face box in it, as Ghostty works them out; text sits on its
    // baseline, and icons are sized and placed against the face box (spec 12.4).
    let metrics = {
        let text = window.text_system();
        let face_width = text.advance(base_id, font_size, 'm').map(|s| f32::from(s.width)).unwrap_or(cell_width);
        let ascent = f32::from(text.ascent(base_id, font_size));
        let descent = f32::from(text.descent(base_id, font_size)).abs();
        let cap_height = f32::from(text.cap_height(base_id, font_size));
        crate::nerd_font::Metrics::new(face_width as f64, ascent as f64, descent as f64, cap_height as f64, cell_width as f64, line_height as f64)
    };
    let baseline = line_height - metrics.cell_baseline as f32;
    let x_of = |column: usize| origin.x + px(column as f32 * cell_width);
    for (row_index, row) in rows.iter().enumerate() {
        let top = origin.y + px(row_index as f32 * line_height);
        // Backgrounds, by cell.
        for (range, style) in &row.runs {
            if let Some(background) = style.background_color {
                let (from, to) = (row.column(range.start), row.column(range.end.saturating_sub(1)) + 1);
                let bounds = gpui::Bounds::new(gpui::point(x_of(from), top), gpui::size(px((to - from) as f32 * cell_width), px(line_height)));
                window.paint_quad(gpui::fill(bounds, background));
            }
        }
        if row.text.trim().is_empty() {
            continue;
        }
        // Box drawing and block elements: drawn to fill their cells, not from the font.
        let mut drawn = std::collections::HashSet::new();
        for column in 0..row.cells.len().saturating_sub(1) {
            let start = row.cells[column];
            let Some(ch) = row.text.get(start..).and_then(|s| s.chars().next()) else { continue };
            let cell = gpui::Bounds::new(gpui::point(x_of(column), top), gpui::size(px(cell_width), px(line_height)));
            let color = row.style_at(start).and_then(|s| s.color).unwrap_or(row.default_fg);
            if paint_cell_graphic(ch, cell, color, window) {
                drawn.insert(start);
            }
        }
        // Glyphs: shaped with each run's font, painted at their cells.
        let mut text_runs = Vec::new();
        let mut at = 0;
        // Each style run, split so icon characters (the Private Use Areas, where Nerd Fonts keep
        // their icons) go straight to the symbol font, like Ghostty's `font-codepoint-map`,
        // rather than to whatever fallback macOS picks.
        let mut cursor = 0;
        let mut push = |len: usize, style: Option<&HighlightStyle>| {
            let mut font = base.clone();
            if let Some(weight) = style.and_then(|s| s.font_weight) {
                font.weight = weight;
            }
            if let Some(font_style) = style.and_then(|s| s.font_style) {
                font.style = font_style;
            }
            let text = &row.text[cursor..cursor + len];
            cursor += len;
            let mut piece: Option<(bool, usize)> = None;
            let flush = |icon: bool, len: usize, runs: &mut Vec<gpui::TextRun>| {
                let font = match (icon, symbol) {
                    (true, Some(symbol)) => symbol.clone(),
                    _ => font.clone(),
                };
                runs.push(gpui::TextRun { len, font, color: row.default_fg, background_color: None, underline: None, strikethrough: None });
            };
            for ch in text.chars() {
                let icon = is_icon(ch);
                match &mut piece {
                    Some((kind, len)) if *kind == icon => *len += ch.len_utf8(),
                    _ => {
                        if let Some((kind, len)) = piece.take() {
                            flush(kind, len, &mut text_runs);
                        }
                        piece = Some((icon, ch.len_utf8()));
                    }
                }
            }
            if let Some((kind, len)) = piece {
                flush(kind, len, &mut text_runs);
            }
        };
        for (range, style) in &row.runs {
            if range.start > at {
                push(range.start - at, None);
            }
            push(range.end - range.start, Some(style));
            at = range.end;
        }
        if at < row.text.len() {
            push(row.text.len() - at, None);
        }
        let shaped = window.text_system().shape_line(row.text.clone(), font_size, &text_runs, None);
        let y = top + px(baseline);
        for run in &shaped.runs {
            let mut cell_start: Option<(usize, Pixels)> = None;
            for glyph in &run.glyphs {
                if drawn.contains(&glyph.index) {
                    continue;
                }
                let column = row.column(glyph.index);
                // A combining mark keeps its offset from its cell's first glyph.
                let offset = match cell_start {
                    Some((col, x)) if col == column => glyph.position.x - x,
                    _ => {
                        cell_start = Some((column, glyph.position.x));
                        px(0.)
                    }
                };
                let point = gpui::point(x_of(column) + offset, y);
                let color = row.style_at(glyph.index).and_then(|s| s.color).unwrap_or(row.default_fg);
                // A Nerd Font icon: scaled and placed by its rule.
                let icon = row.text.get(glyph.index..).and_then(|t| t.chars().next()).filter(|&c| is_icon(c));
                if let Some(ch) = icon
                    && let Some(rule) = crate::nerd_font::constraint_for(ch as u32)
                    && let Ok(bounds) = window.text_system().typographic_bounds(run.font_id, font_size, ch)
                {
                    // Two cells when the next one is blank.
                    let next = row.cells.get(column + 1).and_then(|&start| row.text.get(start..)).and_then(|t| t.chars().next());
                    let room = if column + 2 < row.cells.len() && next.is_none_or(|c| c == ' ') { 2 } else { 1 };
                    let (min_x, min_y) = (f32::from(bounds.origin.x) as f64, f32::from(bounds.origin.y) as f64);
                    let (width, height) = (f32::from(bounds.size.width) as f64, f32::from(bounds.size.height) as f64);
                    if width > 0.0 && height > 0.0 {
                        let placed = rule.constrain(
                            crate::nerd_font::GlyphSize { width, height, x: min_x, y: metrics.cell_baseline + min_y },
                            metrics,
                            room,
                        );
                        let scale = placed.height / height;
                        // A stretched glyph keeps its aspect ratio here: centred in its width.
                        let x = placed.x - min_x * scale + (placed.width - width * scale) / 2.0;
                        let baseline_up = placed.y - min_y * scale;
                        let at = gpui::point(x_of(column) + px(x as f32), top + px(line_height - baseline_up as f32));
                        let _ = window.paint_glyph(at, run.font_id, glyph.id, font_size * scale as f32, color);
                        continue;
                    }
                }
                let _ = if glyph.is_emoji {
                    window.paint_emoji(point, run.font_id, glyph.id, font_size)
                } else {
                    window.paint_glyph(point, run.font_id, glyph.id, font_size, color)
                };
            }
        }
        // Underlines and strikethroughs, by cell.
        for (range, style) in &row.runs {
            let (from, to) = (row.column(range.start), row.column(range.end.saturating_sub(1)) + 1);
            let width = px((to - from) as f32 * cell_width);
            if let Some(underline) = &style.underline {
                window.paint_underline(gpui::point(x_of(from), y + px(2.)), width, underline);
            }
            if let Some(strikethrough) = &style.strikethrough {
                window.paint_strikethrough(gpui::point(x_of(from), top + px((line_height / 2.).round())), width, strikethrough);
            }
        }
    }
}

/// Where Nerd Fonts keep their icons: the Private Use Areas.
fn is_icon(ch: char) -> bool {
    matches!(ch as u32, 0xE000..=0xF8FF | 0xF0000..=0xFFFFD | 0x100000..=0x10FFFD)
}

/// A box-drawing character's arms: weight up, right, down, left (0 none, 1 light, 2 heavy,
/// 3 double). Dashed and rounded forms count as their solid, square ones.
fn box_arms(ch: char) -> Option<[u8; 4]> {
    const L: u8 = 1;
    const H: u8 = 2;
    const D: u8 = 3;
    Some(match ch {
        '─' | '┄' | '┈' | '╌' => [0, L, 0, L],
        '━' | '┅' | '┉' | '╍' => [0, H, 0, H],
        '│' | '┆' | '┊' | '╎' => [L, 0, L, 0],
        '┃' | '┇' | '┋' | '╏' => [H, 0, H, 0],
        '┌' | '╭' => [0, L, L, 0],
        '┐' | '╮' => [0, 0, L, L],
        '└' | '╰' => [L, L, 0, 0],
        '┘' | '╯' => [L, 0, 0, L],
        '┏' => [0, H, H, 0],
        '┓' => [0, 0, H, H],
        '┗' => [H, H, 0, 0],
        '┛' => [H, 0, 0, H],
        '├' => [L, L, L, 0],
        '┤' => [L, 0, L, L],
        '┬' => [0, L, L, L],
        '┴' => [L, L, 0, L],
        '┼' => [L, L, L, L],
        '┣' => [H, H, H, 0],
        '┫' => [H, 0, H, H],
        '┳' => [0, H, H, H],
        '┻' => [H, H, 0, H],
        '╋' => [H, H, H, H],
        '╴' => [0, 0, 0, L],
        '╵' => [L, 0, 0, 0],
        '╶' => [0, L, 0, 0],
        '╷' => [0, 0, L, 0],
        '═' => [0, D, 0, D],
        '║' => [D, 0, D, 0],
        '╔' => [0, D, D, 0],
        '╗' => [0, 0, D, D],
        '╚' => [D, D, 0, 0],
        '╝' => [D, 0, 0, D],
        '╠' => [D, D, D, 0],
        '╣' => [D, 0, D, D],
        '╦' => [0, D, D, D],
        '╩' => [D, D, 0, D],
        '╬' => [D, D, D, D],
        _ => return None,
    })
}

/// A block element's filled part of the cell, as fractions (x, y, width, height), and its
/// opacity (shades).
fn block_rect(ch: char) -> Option<(f32, f32, f32, f32, f32)> {
    let eighth = |n: f32| n / 8.0;
    Some(match ch {
        '█' => (0., 0., 1., 1., 1.),
        '▀' => (0., 0., 1., 0.5, 1.),
        '▄' => (0., 0.5, 1., 0.5, 1.),
        '▌' => (0., 0., 0.5, 1., 1.),
        '▐' => (0.5, 0., 0.5, 1., 1.),
        '▁' | '▂' | '▃' | '▅' | '▆' | '▇' => {
            let n = match ch { '▁' => 1., '▂' => 2., '▃' => 3., '▅' => 5., '▆' => 6., _ => 7. };
            (0., 1. - eighth(n), 1., eighth(n), 1.)
        }
        '▔' => (0., 0., 1., eighth(1.), 1.),
        '▏' => (0., 0., eighth(1.), 1., 1.),
        '▕' => (1. - eighth(1.), 0., eighth(1.), 1., 1.),
        '░' => (0., 0., 1., 1., 0.25),
        '▒' => (0., 0., 1., 1., 0.5),
        '▓' => (0., 0., 1., 1., 0.75),
        _ => return None,
    })
}

/// Draws a box-drawing character or block element to fill its cell exactly (spec 12.4), so lines
/// join across cells and rows. `false` for any other character.
fn paint_cell_graphic(ch: char, cell: gpui::Bounds<Pixels>, color: Hsla, window: &mut Window) -> bool {
    let (x, y) = (f32::from(cell.origin.x), f32::from(cell.origin.y));
    let (w, h) = (f32::from(cell.size.width), f32::from(cell.size.height));
    let rect = |x0: f32, y0: f32, x1: f32, y1: f32| gpui::Bounds::new(gpui::point(px(x0), px(y0)), gpui::size(px(x1 - x0), px(y1 - y0)));
    if let Some((fx, fy, fw, fh, alpha)) = block_rect(ch) {
        let (x0, y0) = ((x + fx * w).round(), (y + fy * h).round());
        let (x1, y1) = ((x + (fx + fw) * w).round(), (y + (fy + fh) * h).round());
        window.paint_quad(gpui::fill(rect(x0, y0, x1, y1), color.opacity(alpha)));
        return true;
    }
    let Some([up, right, down, left]) = box_arms(ch) else { return false };
    // Line widths in whole pixels: light about an eighth of the cell width, heavy twice that.
    let light = (w / 9.0).round().max(1.0);
    let stroke = |weight: u8| if weight == 2 { light * 2. } else { light };
    let (cx, cy) = ((x + w / 2.).floor(), (y + h / 2.).floor());
    // One stroke (or two, for double) from the centre to an edge; `offsets` place double strokes.
    let mut arm = |weight: u8, vertical: bool, towards_start: bool| {
        if weight == 0 {
            return;
        }
        let t = stroke(weight);
        let offsets: &[f32] = if weight == 3 { &[-light, light] } else { &[0.] };
        // Reach past the centre by the cross stroke's half width, so corners close.
        let reach = light.max(stroke(up.max(down).max(left).max(right).min(2))) / 2. + if weight == 3 { light } else { 0. };
        for offset in offsets {
            let bounds = if vertical {
                let x0 = cx - (t / 2.).floor() + offset;
                if towards_start { rect(x0, y, x0 + t, cy + reach.ceil()) } else { rect(x0, cy - reach.floor(), x0 + t, y + h) }
            } else {
                let y0 = cy - (t / 2.).floor() + offset;
                if towards_start { rect(x, y0, cx + reach.ceil(), y0 + t) } else { rect(cx - reach.floor(), y0, x + w, y0 + t) }
            };
            window.paint_quad(gpui::fill(bounds, color));
        }
    };
    arm(up, true, true);
    arm(down, true, false);
    arm(left, false, true);
    arm(right, false, false);
    true
}

#[cfg(test)]
impl TerminalView {
    /// The visible screen as plain text, one line per row.
    pub(crate) fn screen_text(&mut self) -> String {
        let Some(session) = &self.session else { return String::new() };
        let Ok(snapshot) = self.render_state.update(&session.terminal) else { return String::new() };
        let mut out = String::new();
        let Ok(mut rows) = self.rows.update(&snapshot) else { return out };
        while let Some(row) = rows.next() {
            if let Ok(mut cells) = self.cells.update(row) {
                let mut g = String::new();
                while let Some(cell) = cells.next() {
                    g.clear();
                    let _ = cell.graphemes_utf8(&mut g);
                    out.push_str(if g.is_empty() { " " } else { &g });
                }
            }
            let trimmed = out.trim_end_matches(' ').len();
            out.truncate(trimmed);
            out.push('\n');
        }
        out
    }
}

#[cfg(test)]
mod tests {

    #[test]
    fn box_drawing_and_blocks_are_drawn_not_typeset() {
        assert_eq!(box_arms('─'), Some([0, 1, 0, 1]));
        assert_eq!(box_arms('╭'), box_arms('┌'), "rounded corners drawn square");
        assert_eq!(box_arms('╋'), Some([2, 2, 2, 2]));
        assert_eq!(box_arms('║'), Some([3, 0, 3, 0]));
        assert_eq!(box_arms('a'), None);
        assert_eq!(block_rect('▄'), Some((0., 0.5, 1., 0.5, 1.)));
        assert_eq!(block_rect('▒').map(|b| b.4), Some(0.5));
        assert_eq!(block_rect('x'), None);
    }

    #[test]
    fn parses_working_directory_reports() {
        assert_eq!(parse_pwd("file:///Users/me/code", None), Some(PathBuf::from("/Users/me/code")));
        assert_eq!(parse_pwd("file://mac.local/Users/me/my%20code", Some("mac.local")), Some(PathBuf::from("/Users/me/my code")));
        assert_eq!(parse_pwd("file://mac/Users/me", Some("mac.local")), Some(PathBuf::from("/Users/me")));
        assert_eq!(parse_pwd("file://localhost/tmp", Some("mac")), Some(PathBuf::from("/tmp")));
        assert_eq!(parse_pwd("file://server/home/me", Some("mac")), None);
        assert_eq!(parse_pwd("/opt/x", None), Some(PathBuf::from("/opt/x")));
        assert_eq!(parse_pwd("file:///bad%2", None), None);
    }
    use super::*;
    use gpui::{TestAppContext, VisualTestContext};

    /// Waits (in real time) for the shell's output to reach the screen.
    fn wait_for(view: &gpui::Entity<TerminalView>, cx: &mut VisualTestContext, needle: &str) -> String {
        let mut screen = String::new();
        for _ in 0..100 {
            cx.run_until_parked();
            screen = view.update(cx, |v, _| v.screen_text());
            if screen.contains(needle) {
                return screen;
            }
            std::thread::sleep(std::time::Duration::from_millis(50));
        }
        panic!("`{needle}` never appeared on the terminal screen:\n{screen}");
    }

    #[test]
    fn tab_titles_prefer_the_process_then_the_window_title_then_the_shell() {
        assert_eq!(title_of(Some("claude"), Some("✳ Claude Code"), "zsh"), "claude", "the process before the window title");
        assert_eq!(title_of(None, Some("htop"), "zsh"), "htop");
        assert_eq!(title_of(None, None, "zsh"), "zsh");
    }

    /// The tab follows the foreground process: the startup command while it runs, then the shell.
    #[gpui::test]
    fn tab_title_is_the_foreground_process(cx: &mut TestAppContext) {
        cx.executor().allow_parking();
        cx.update(|cx| {
            cx.set_global(Theme::dark_2026());
            cx.set_global(crate::settings::Settings::defaults());
        });
        let root = std::env::temp_dir();
        let window = cx.add_window(|_, cx| TerminalView::new(crate::backend::test_backend(root, cx), Some("sleep 2".into()), None, cx));
        let view = window.root(cx).unwrap();
        let mut cx = VisualTestContext::from_window(window.into(), cx);
        let mut titles = Vec::new();
        for _ in 0..120 {
            cx.run_until_parked();
            let title = view.update(&mut cx, |v, _| v.display_title());
            if titles.last() != Some(&title) {
                titles.push(title.clone());
            }
            if titles.iter().any(|t| t == "sleep") && title == shell_name() {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(50));
            // The poll's timer runs on the test clock.
            cx.executor().advance_clock(std::time::Duration::from_millis(500));
        }
        assert!(titles.iter().any(|t| t == "sleep"), "the running command: {titles:?}");
        assert_eq!(titles.last(), Some(&shell_name()), "then the shell: {titles:?}");
        assert!(!titles.iter().any(|t| t == "Agent"), "{titles:?}");
    }

    #[gpui::test]
    fn runs_a_shell_and_encodes_typed_keys(cx: &mut TestAppContext) {
        cx.executor().allow_parking();
        cx.update(|cx| {
            cx.set_global(Theme::dark_2026());
            cx.set_global(crate::settings::Settings::defaults());
        });
        let root = std::env::temp_dir();
        let window = cx.add_window(|_, cx| TerminalView::new(crate::backend::test_backend(root, cx), Some("echo agent_started_$((40+2))".into()), None, cx));
        let view = window.root(cx).unwrap();
        let mut cx = VisualTestContext::from_window(window.into(), cx);

        // agent_command ran in the shell (the arithmetic proves the shell evaluated it).
        wait_for(&view, &mut cx, "agent_started_42");

        // Keys go through libghostty's encoder into the pty.
        view.update_in(&mut cx, |v, window, cx| v.focus(window, cx));
        cx.simulate_keystrokes("e c h o space t y p e d _ o k enter");
        wait_for(&view, &mut cx, "typed_ok\n");
    }

    #[gpui::test]
    fn a_server_terminal_survives_the_window_and_comes_back(cx: &mut TestAppContext) {
        setup(cx);
        let root = std::env::temp_dir();
        let server = scry_server::Server::new(None);
        let backend = cx.update(|cx| crate::backend::test_remote_backend(crate::backend::test_link(&server), root.clone(), cx));
        let window = cx.add_window(|_, cx| TerminalView::new(backend, Some("echo before_$((40+2))".into()), None, cx));
        let view = window.root(cx).unwrap();
        let mut vcx = VisualTestContext::from_window(window.into(), cx);
        wait_for(&view, &mut vcx, "before_42");
        view.update_in(&mut vcx, |v, window, cx| v.focus(window, cx));
        vcx.simulate_keystrokes("e c h o space t y p e d _ o k enter");
        wait_for(&view, &mut vcx, "typed_ok\n");

        // Detach: the window goes, and with it this client's connection.
        drop(view);
        vcx.update(|window, _| window.remove_window());
        drop(vcx);
        cx.run_until_parked();

        // A new client finds the terminal still running and gets its screen back.
        let backend = cx.update(|cx| crate::backend::test_remote_backend(crate::backend::test_link(&server), root, cx));
        let running = backend.take_running_terminals();
        assert_eq!(running.len(), 1);
        let window = cx.add_window(|_, cx| TerminalView::attach(backend, running[0], None, cx));
        let view = window.root(cx).unwrap();
        let mut vcx = VisualTestContext::from_window(window.into(), cx);
        let screen = wait_for(&view, &mut vcx, "typed_ok");
        assert!(screen.contains("before_42"), "{screen}");

        // Live output continues after the snapshot, and closing the tab ends the shell.
        view.update_in(&mut vcx, |v, window, cx| v.focus(window, cx));
        vcx.simulate_keystrokes("e c h o space a f t e r _ o k enter");
        wait_for(&view, &mut vcx, "after_ok\n");
        view.update(&mut vcx, |v, _| v.kill());
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
        while !crate::backend::test_connection(&server).welcome.terminals.is_empty() {
            assert!(std::time::Instant::now() < deadline, "the killed terminal is still listed");
            std::thread::sleep(std::time::Duration::from_millis(50));
        }
    }

    /// A restarted app attaches before its panes are measured: the snapshot replays into the
    /// server's grid, so a line as wide as the server's screen isn't wrapped at a default width
    /// (which scrambled full-screen programs' redraws).
    #[gpui::test]
    fn an_attached_screen_keeps_the_servers_width(cx: &mut TestAppContext) {
        setup(cx);
        let root = std::env::temp_dir();
        let server = scry_server::Server::new(None);
        let backend = cx.update(|cx| crate::backend::test_remote_backend(crate::backend::test_link(&server), root.clone(), cx));
        let line = "0".repeat(130);
        let (channel, _output) = backend.spawn_terminal(None, (150, 30), Some("printf '%0130d\\n' 0"), Vec::new()).unwrap();
        let id = channel.server_id().unwrap();

        // A second client (the restarted app), its view not drawn yet.
        let other = cx.update(|cx| crate::backend::test_remote_backend(crate::backend::test_link(&server), root, cx));
        let mut screen = String::new();
        for _ in 0..100 {
            let view = cx.new(|cx| TerminalView::attach(other.clone(), id, None, cx));
            cx.run_until_parked();
            screen = view.update(cx, |v, _| v.screen_text());
            if screen.contains(&line) {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(50));
        }
        assert!(screen.lines().any(|l| l == line), "the 130 zeros on one row:\n{screen}");
        let size = attach_snapshot_size(&other, id);
        assert_eq!(size, Some((150, 30)));
        drop(channel);
    }

    fn attach_snapshot_size(backend: &crate::backend::Backend, id: u64) -> Option<(u16, u16)> {
        backend.attach_terminal(id).ok().and_then(|(channel, _)| channel.snapshot_size())
    }

    /// The connection drops under a running terminal (6A.3): it says so, keeps its screen, and
    /// re-attaches when the link is back, with the server's snapshot and live input again.
    #[gpui::test]
    fn a_terminal_reattaches_after_the_connection_drops(cx: &mut TestAppContext) {
        setup(cx);
        let server = scry_server::Server::new(None);
        let link = crate::backend::test_link(&server);
        let backend = cx.update(|cx| crate::backend::test_remote_backend(link.clone(), std::env::temp_dir(), cx));
        let window = cx.add_window(|_, cx| TerminalView::new(backend, Some("echo before_$((40+2))".into()), None, cx));
        let view = window.root(cx).unwrap();
        let mut vcx = VisualTestContext::from_window(window.into(), cx);
        wait_for(&view, &mut vcx, "before_42");

        link.connection().close();
        wait_for(&view, &mut vcx, "Connection lost");
        // Re-attached: a fresh screen from the snapshot (the notice was only on the old one).
        for _ in 0..200 {
            vcx.run_until_parked();
            let screen = view.update(&mut vcx, |v, _| v.screen_text());
            if link.generation() == 2 && screen.contains("before_42") && !screen.contains("Connection lost") {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(25));
        }
        let screen = view.update(&mut vcx, |v, _| v.screen_text());
        assert!(screen.contains("before_42") && !screen.contains("Connection lost"), "{screen}");

        view.update_in(&mut vcx, |v, window, cx| v.focus(window, cx));
        vcx.simulate_keystrokes("e c h o space a f t e r _ o k enter");
        wait_for(&view, &mut vcx, "after_ok\n");
        view.update(&mut vcx, |v, _| v.kill());
    }

    fn setup(cx: &mut TestAppContext) {
        cx.executor().allow_parking();
        cx.update(|cx| {
            cx.set_global(Theme::dark_2026());
            cx.set_global(crate::settings::Settings::defaults());
        });
    }

    /// A terminal whose shell sits quietly, so tests control what's on screen.
    fn quiet_terminal(cx: &mut TestAppContext) -> (gpui::Entity<TerminalView>, VisualTestContext) {
        setup(cx);
        let root = std::env::temp_dir();
        let window = cx.add_window(|_, cx| TerminalView::new(crate::backend::test_backend(root, cx), Some("sleep 30".into()), None, cx));
        let view = window.root(cx).unwrap();
        let vcx = VisualTestContext::from_window(window.into(), cx);
        (view, vcx)
    }

    #[gpui::test]
    fn selection_copies_the_selected_text(cx: &mut TestAppContext) {
        let (view, mut cx) = quiet_terminal(cx);
        view.update(&mut cx, |v, cx| v.feed(b"\x1b[2J\x1b[Hfirst line\r\nsecond line   \r\n", false, cx));
        // Row 0 col 6 ("line") through row 1 col 5 ("second").
        let text = view.update(&mut cx, |v, _| {
            v.select_cells((6, 0), (5, 1), false);
            v.selected_text()
        });
        assert_eq!(text.as_deref(), Some("line\nsecond"));
        // Typing clears the selection.
        view.update(&mut cx, |v, _| v.write(b""));
        assert_eq!(view.update(&mut cx, |v, _| v.selected_text()), None);
    }

    #[gpui::test]
    fn mouse_events_use_the_programs_protocol(cx: &mut TestAppContext) {
        let (view, mut cx) = quiet_terminal(cx);
        let bytes = view.update(&mut cx, |v, cx| {
            // A program turns on click tracking with SGR encoding (like vim or htop).
            v.feed(b"\x1b[?1000h\x1b[?1006h", false, cx);
            v.cell_width = Some(8.0);
            v.content_origin.set(gpui::point(px(100.), px(50.)));
            let modifiers = gpui::Modifiers::default();
            assert!(v.tracking_mouse(&modifiers));
            assert!(!v.tracking_mouse(&gpui::Modifiers { shift: true, ..Default::default() }), "shift selects instead");
            // Column 2, row 1 (pixels inside the text area).
            let at = gpui::point(px(100. + 2.5 * 8.), px(50. + 1.5 * 16.));
            v.encode_mouse(mouse::Action::Press, Some(mouse::Button::Left), at, &modifiers)
        });
        assert_eq!(String::from_utf8_lossy(&bytes), "\x1b[<0;3;2M");
    }
}

fn viewport((x, y): (u16, u16)) -> Point {
    Point::Viewport(PointCoordinate { x, y: y as u32 })
}
