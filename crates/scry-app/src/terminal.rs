//! The AI agent panel's terminal (spec Article 12). A login shell runs in a PTY in the repository
//! root, reached through the project's [`Backend`]; libghostty-vt (`ghostty-vt`) parses its output,
//! keeps the screen and scrollback, and encodes keys (legacy and Kitty keyboard protocol). Scry
//! draws the screen with GPUI. libghostty handles are `!Send`, so the terminal lives on the UI
//! thread and the PTY's output arrives over a channel.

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
    Context, EventEmitter, FocusHandle, FontStyle, FontWeight, HighlightStyle, Hsla, IntoElement, KeyDownEvent,
    MouseButton, MouseDownEvent, MouseMoveEvent, MouseUpEvent, Pixels, Render, ScrollEvent, SharedString, StrikethroughStyle, StyledText, Task, UnderlineStyle, Window,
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
    _process_poll: Option<Task<()>>,
    focus: FocusHandle,
    render_state: RenderState,
    rows: RowIterator,
    cells: CellIterator,
    encoder: key::Encoder,
    key_event: key::Event,
    size: (u16, u16),
    cell_width: Option<f32>,
    /// The font the cell width was measured for, and the line height (from the settings).
    metrics_for: Option<Fonts>,
    line_height: f32,
    palette_dark: Option<bool>,
    scroll_remainder: f32,
    _reader: Option<Task<()>>,
    /// The connection the shell's session came over (its link's generation), and the wait for a
    /// new one after it's lost (6A.3).
    session_generation: u64,
    _reconnect: Option<Task<()>>,
}

impl TerminalView {
    pub fn new(backend: Backend, agent_command: Option<String>, cx: &mut Context<Self>) -> Self {
        let mut view = Self::new_idle(backend, cx);
        view.agent_command = agent_command;
        view.start(true, cx);
        view
    }

    /// A plain login shell, opened from the panel's + button (run anything in it).
    pub fn new_shell(backend: Backend, cx: &mut Context<Self>) -> Self {
        let mut view = Self::new_idle(backend, cx);
        view.focus_on_start = true;
        view.start(true, cx);
        view
    }

    /// Picks up a terminal still running on the server (client-server.md 4.7); if it's gone,
    /// starts a fresh agent shell instead.
    pub fn attach(backend: Backend, id: u64, agent_command: Option<String>, cx: &mut Context<Self>) -> Self {
        let mut view = Self::new_idle(backend, cx);
        view.agent_command = agent_command;
        match attach(&view.backend, view.size, id) {
            Ok((session, output)) => view.run(session, output, cx),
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
            _process_poll: None,
            focus: cx.focus_handle(),
            render_state: RenderState::new().expect("libghostty render state"),
            rows: RowIterator::new().expect("libghostty row iterator"),
            cells: CellIterator::new().expect("libghostty cell iterator"),
            encoder: key::Encoder::new().expect("libghostty key encoder"),
            key_event: key::Event::new().expect("libghostty key event"),
            size: (80, 24),
            cell_width: None,
            metrics_for: None,
            line_height: Fonts::default().terminal_line_height(),
            palette_dark: None,
            scroll_remainder: 0.0,
            _reader: None,
            session_generation: 0,
            _reconnect: None,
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
    pub fn display_title(&self) -> String {
        title_of(self.process.as_deref(), self.title.as_deref(), &self.default_title)
    }

    /// Re-reads the foreground process; a change retitles the tab.
    fn check_process(&mut self, cx: &mut Context<Self>) {
        let process = self
            .session
            .as_ref()
            .filter(|s| !s.exited)
            .and_then(|s| s.channel.process_name());
        if process != self.process {
            self.process = process;
            cx.emit(TerminalEvent::TitleChanged);
            cx.notify();
        }
    }

    /// Starts (or restarts) the shell. `run_agent` types `agent_command` into it.
    fn start(&mut self, run_agent: bool, cx: &mut Context<Self>) {
        self.kill();
        let agent = if run_agent { self.agent_command.clone().filter(|c| !c.trim().is_empty()) } else { None };
        match spawn(&self.backend, self.size, agent.as_deref()) {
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
        self.palette_dark = None;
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
        match attach(&self.backend, self.size, id) {
            Ok((session, output)) => self.run(session, output, cx),
            Err(_) => {
                if let Some(session) = &mut self.session {
                    session.exited = true;
                    session.terminal.vt_write(b"\r\n\x1b[2m[The terminal ended while disconnected. Press Enter for a new shell.]\x1b[0m\r\n");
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
                _ => {}
            }
        }
        if exited && !session.exited {
            session.exited = true;
            session.terminal.vt_write(b"\r\n\x1b[2m[Process exited. Press Enter to restart.]\x1b[0m\r\n");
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

    fn resize(&mut self, cols: u16, rows: u16, cell_width: f32) {
        if cols == 0 || rows == 0 {
            return;
        }
        self.size = (cols, rows);
        if let Some(session) = &mut self.session {
            session.channel.resize(cols, rows);
            let _ = session.terminal.resize(cols, rows, cell_width.round() as u32, self.line_height as u32);
        }
    }

    fn on_key_down(&mut self, event: &KeyDownEvent, _: &mut Window, cx: &mut Context<Self>) {
        let keystroke = &event.keystroke;
        let mods = &keystroke.modifiers;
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
        if self.palette_dark == Some(theme.is_dark) {
            return;
        }
        let Some(session) = &mut self.session else { return };
        self.palette_dark = Some(theme.is_dark);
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
        let _ = session.terminal.set_default_bg_color(Some(to_rgb(theme.editor)));
        let _ = session.terminal.set_default_fg_color(Some(to_rgb(theme.foreground)));
        let _ = session.terminal.set_default_cursor_color(Some(to_rgb(theme.cursor)));
    }
}

/// Starts a login shell through the backend and a libghostty terminal for its screen. Returns the
/// session and a stream of output chunks; an empty chunk means the shell exited.
/// With `agent`, the shell runs it first, then stays open as a normal shell (spec 12.3).
fn spawn(
    backend: &Backend,
    (cols, rows): (u16, u16),
    agent: Option<&str>,
) -> Result<(Session, futures::channel::mpsc::UnboundedReceiver<TerminalOutput>), String> {
    let terminal = Terminal::new(TerminalOptions { cols, rows, ..Default::default() })
        .map_err(|e| format!("couldn't create the terminal: {e:?}"))?;
    // Ghostty's own terminfo describes exactly what libghostty supports.
    let mut env = match ghostty_vt::terminfo::dir() {
        Ok(dir) => vec![("TERM".to_string(), "xterm-ghostty".to_string()), ("TERMINFO".to_string(), dir.to_string_lossy().into_owned())],
        Err(_) => vec![("TERM".to_string(), "xterm-256color".to_string())],
    };
    env.push(("COLORTERM".into(), "truecolor".into()));
    env.push(("TERM_PROGRAM".into(), "scry".into()));
    let (channel, output) = backend.spawn_terminal((cols, rows), agent, env)?;
    Ok((Session { terminal, channel, exited: false }, output))
}

/// Attaches to a server's terminal with a fresh libghostty terminal, which the snapshot at the
/// start of its output fills in.
fn attach(
    backend: &Backend,
    (cols, rows): (u16, u16),
    id: u64,
) -> Result<(Session, futures::channel::mpsc::UnboundedReceiver<TerminalOutput>), String> {
    let terminal = Terminal::new(TerminalOptions { cols, rows, ..Default::default() })
        .map_err(|e| format!("couldn't create the terminal: {e:?}"))?;
    let (channel, output) = backend.attach_terminal(id)?;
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
            self.cell_width = Some(
                window
                    .text_system()
                    .advance(font_id, px(fonts.terminal_size), 'm')
                    .map(|size| f32::from(size.width))
                    .unwrap_or(fonts.terminal_size * 0.6),
            );
            self.line_height = fonts.terminal_line_height();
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
            .font_family(fonts.code.clone())
            .text_size(px(fonts.terminal_size))
            .line_height(px(line_height))
            .cursor_text();

        if let Some(error) = &self.error {
            return root.child(div().text_color(theme.git_deleted).child(format!("Terminal failed to start: {error}")));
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

        let lines = self.screen_lines(&theme, focused);
        root.child(sizer).children(lines)
    }
}

impl TerminalView {
    /// The visible screen as one styled text line per row.
    fn screen_lines(&mut self, theme: &Theme, focused: bool) -> Vec<gpui::AnyElement> {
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
            lines.push(
                div()
                    .h(px(self.line_height))
                    .whitespace_nowrap()
                    .overflow_hidden()
                    .text_color(default_fg)
                    .child(StyledText::new(SharedString::from(text)).with_highlights(runs))
                    .into_any_element(),
            );
            y += 1;
        }
        let _ = snapshot.clean();
        lines
    }
}

#[cfg(test)]
impl TerminalView {
    /// The visible screen as plain text, one line per row.
    fn screen_text(&mut self) -> String {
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
        let window = cx.add_window(|_, cx| TerminalView::new(crate::backend::test_backend(root, cx), Some("sleep 2".into()), cx));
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
        let window = cx.add_window(|_, cx| TerminalView::new(crate::backend::test_backend(root, cx), Some("echo agent_started_$((40+2))".into()), cx));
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
        let window = cx.add_window(|_, cx| TerminalView::new(backend, Some("echo before_$((40+2))".into()), cx));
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

    /// The connection drops under a running terminal (6A.3): it says so, keeps its screen, and
    /// re-attaches when the link is back, with the server's snapshot and live input again.
    #[gpui::test]
    fn a_terminal_reattaches_after_the_connection_drops(cx: &mut TestAppContext) {
        setup(cx);
        let server = scry_server::Server::new(None);
        let link = crate::backend::test_link(&server);
        let backend = cx.update(|cx| crate::backend::test_remote_backend(link.clone(), std::env::temp_dir(), cx));
        let window = cx.add_window(|_, cx| TerminalView::new(backend, Some("echo before_$((40+2))".into()), cx));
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
        let window = cx.add_window(|_, cx| TerminalView::new(crate::backend::test_backend(root, cx), Some("sleep 30".into()), cx));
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
