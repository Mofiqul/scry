//! The AI agent panel's terminal (spec: AI agent panel). A login shell runs in a PTY
//! (`portable-pty`) in the repository root; libghostty-vt (`ghostty-vt`) parses its output, keeps
//! the screen and scrollback, and encodes keys (legacy and Kitty keyboard protocol). Scry draws the
//! screen with GPUI. libghostty handles are `!Send`, so the terminal lives on the UI thread and a
//! reader thread forwards PTY output over a channel.

use std::io::{Read, Write};
use std::path::PathBuf;

use futures::StreamExt as _;
use ghostty_vt::key::{self, Action, Mods};
use ghostty_vt::render::{CellIterator, RenderState, RowIterator};
use ghostty_vt::screen::CellWide;
use ghostty_vt::style::{Palette, RgbColor, Underline};
use ghostty_vt::terminal::{Event, Mode, ScrollViewport};
use ghostty_vt::{Terminal, TerminalOptions};
use gpui::{
    Context, FocusHandle, FontStyle, FontWeight, HighlightStyle, Hsla, IntoElement, KeyDownEvent, Render, ScrollWheelEvent, SharedString, StrikethroughStyle, StyledText, Task, UnderlineStyle, Window,
    canvas, div, font, prelude::*, px,
};
use portable_pty::{Child, CommandBuilder, MasterPty, PtySize, native_pty_system};

use crate::theme::{MONO_FONT, Theme};

const FONT_SIZE: f32 = 12.0;
const LINE_HEIGHT: f32 = 16.0;
const PADDING: f32 = 8.0;

/// A running shell: the PTY, the child process and libghostty's terminal state.
struct Session {
    terminal: Terminal,
    writer: Box<dyn Write + Send>,
    master: Box<dyn MasterPty + Send>,
    child: Box<dyn Child + Send + Sync>,
    exited: bool,
}

impl Drop for Session {
    fn drop(&mut self) {
        let _ = self.child.kill();
    }
}

pub struct TerminalView {
    root: PathBuf,
    agent_command: Option<String>,
    session: Option<Session>,
    error: Option<String>,
    /// Window title set by the running program (OSC 0/2), shown in the panel header.
    pub title: Option<String>,
    focus: FocusHandle,
    render_state: RenderState,
    rows: RowIterator,
    cells: CellIterator,
    encoder: key::Encoder,
    key_event: key::Event,
    size: (u16, u16),
    cell_width: Option<f32>,
    palette_dark: Option<bool>,
    scroll_remainder: f32,
    _reader: Option<Task<()>>,
}

impl TerminalView {
    pub fn new(root: PathBuf, agent_command: Option<String>, cx: &mut Context<Self>) -> Self {
        let mut view = Self {
            root,
            agent_command,
            session: None,
            error: None,
            title: None,
            focus: cx.focus_handle(),
            render_state: RenderState::new().expect("libghostty render state"),
            rows: RowIterator::new().expect("libghostty row iterator"),
            cells: CellIterator::new().expect("libghostty cell iterator"),
            encoder: key::Encoder::new().expect("libghostty key encoder"),
            key_event: key::Event::new().expect("libghostty key event"),
            size: (80, 24),
            cell_width: None,
            palette_dark: None,
            scroll_remainder: 0.0,
            _reader: None,
        };
        view.start(true, cx);
        view
    }

    pub fn focus(&self, window: &mut Window) {
        window.focus(&self.focus);
    }

    pub fn is_focused(&self, window: &Window) -> bool {
        self.focus.is_focused(window)
    }

    /// Starts (or restarts) the shell. `run_agent` types `agent_command` into it.
    fn start(&mut self, run_agent: bool, cx: &mut Context<Self>) {
        self.session = None; // kills the old shell
        self._reader = None;
        self.title = None;
        self.palette_dark = None;
        let agent = if run_agent { self.agent_command.clone().filter(|c| !c.trim().is_empty()) } else { None };
        match spawn(&self.root, self.size, agent.as_deref()) {
            Ok((session, mut output)) => {
                self.session = Some(session);
                self.error = None;
                self._reader = Some(cx.spawn(async move |this, cx| {
                    while let Some(mut chunk) = output.next().await {
                        // Batch whatever else already arrived into one update.
                        let mut exited = chunk.is_empty();
                        while let Ok(more) = output.try_recv() {
                            exited |= more.is_empty();
                            chunk.extend_from_slice(&more);
                        }
                        let alive = this.update(cx, |this, cx| this.feed(&chunk, exited, cx)).is_ok();
                        if !alive || exited {
                            break;
                        }
                    }
                }));
            }
            Err(error) => self.error = Some(error),
        }
        cx.notify();
    }

    pub fn restart(&mut self, cx: &mut Context<Self>) {
        self.start(false, cx);
    }

    /// Clears the screen and scrollback, and asks the program to redraw (Ctrl-L).
    pub fn clear(&mut self, cx: &mut Context<Self>) {
        if let Some(session) = &mut self.session {
            session.terminal.vt_write(b"\x1b[H\x1b[2J\x1b[3J");
            let _ = session.writer.write_all(b"\x0c");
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
                    let _ = session.writer.write_all(&reply);
                }
                Event::TitleChanged(title) => self.title = Some(title).filter(|t| !t.is_empty()),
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
            // Typing brings the view back to the live screen.
            session.terminal.scroll_viewport(ScrollViewport::Bottom);
            let _ = session.writer.write_all(bytes);
        }
    }

    fn resize(&mut self, cols: u16, rows: u16, cell_width: f32) {
        if (cols, rows) == self.size || cols == 0 || rows == 0 {
            return;
        }
        self.size = (cols, rows);
        if let Some(session) = &mut self.session {
            let _ = session.master.resize(PtySize { rows, cols, pixel_width: 0, pixel_height: 0 });
            let _ = session.terminal.resize(cols, rows, cell_width.round() as u32, LINE_HEIGHT as u32);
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
            // ⌘V pastes; other ⌘ shortcuts belong to the app (⌘W, ⌘`, ⌘1…).
            if keystroke.key == "v" {
                if let Some(text) = cx.read_from_clipboard().and_then(|item| item.text()) {
                    self.paste(&text);
                }
                cx.stop_propagation();
            }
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

    fn on_scroll(&mut self, event: &ScrollWheelEvent, _: &mut Window, cx: &mut Context<Self>) {
        let Some(session) = &mut self.session else { return };
        let delta = f32::from(event.delta.pixel_delta(px(LINE_HEIGHT)).y);
        self.scroll_remainder += delta / LINE_HEIGHT;
        let lines = self.scroll_remainder.trunc();
        if lines != 0.0 {
            self.scroll_remainder -= lines;
            // Wheel down (negative delta) moves toward the live screen.
            session.terminal.scroll_viewport(ScrollViewport::Delta(-(lines as isize)));
            cx.notify();
        }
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
        let _ = session.terminal.set_default_bg_color(Some(to_rgb(theme.card_bg)));
        let _ = session.terminal.set_default_fg_color(Some(to_rgb(theme.foreground)));
        let _ = session.terminal.set_default_cursor_color(Some(to_rgb(theme.cursor)));
    }
}

/// Opens a PTY and starts a login shell in `root`. Returns the session and a stream of output
/// chunks; an empty chunk means the shell exited.
/// With `agent`, the shell runs it first (with the user's interactive setup, so aliases work) and
/// then stays open as a normal shell when it exits.
fn spawn(
    root: &PathBuf,
    (cols, rows): (u16, u16),
    agent: Option<&str>,
) -> Result<(Session, futures::channel::mpsc::UnboundedReceiver<Vec<u8>>), String> {
    let terminal = Terminal::new(TerminalOptions { cols, rows, ..Default::default() })
        .map_err(|e| format!("couldn't create the terminal: {e:?}"))?;
    let pair = native_pty_system()
        .openpty(PtySize { rows, cols, pixel_width: 0, pixel_height: 0 })
        .map_err(|e| format!("couldn't open a pty: {e}"))?;

    let shell = std::env::var("SHELL").ok().filter(|s| !s.is_empty()).unwrap_or_else(|| "/bin/zsh".into());
    let mut command = CommandBuilder::new(&shell);
    command.arg("-l");
    if let Some(agent) = agent {
        let quoted_shell = shlex::try_quote(&shell).map(|q| q.into_owned()).unwrap_or_else(|_| shell.clone());
        command.args(["-i", "-c", &format!("{agent}; exec {quoted_shell} -l")]);
    }
    command.cwd(root);
    // Ghostty's own terminfo describes exactly what libghostty supports.
    match ghostty_vt::terminfo::dir() {
        Ok(dir) => {
            command.env("TERM", "xterm-ghostty");
            command.env("TERMINFO", dir);
        }
        Err(_) => command.env("TERM", "xterm-256color"),
    }
    command.env("COLORTERM", "truecolor");
    command.env("TERM_PROGRAM", "scry");

    let child = pair.slave.spawn_command(command).map_err(|e| format!("couldn't start {shell}: {e}"))?;
    drop(pair.slave);
    let mut reader = pair.master.try_clone_reader().map_err(|e| e.to_string())?;
    let writer = pair.master.take_writer().map_err(|e| e.to_string())?;

    let (tx, rx) = futures::channel::mpsc::unbounded();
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

    Ok((Session { terminal, writer, master: pair.master, child, exited: false }, rx))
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

fn hsla(c: RgbColor) -> Hsla {
    gpui::rgb(((c.r as u32) << 16) | ((c.g as u32) << 8) | c.b as u32).into()
}

impl Render for TerminalView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = Theme::get(cx).clone();
        self.apply_palette(&theme);
        let focused = self.focus.is_focused(window);

        // Cell width from the font, once.
        let cell_width = *self.cell_width.get_or_insert_with(|| {
            let font_id = window.text_system().resolve_font(&font(MONO_FONT));
            window
                .text_system()
                .advance(font_id, px(FONT_SIZE), 'm')
                .map(|size| f32::from(size.width))
                .unwrap_or(7.2)
        });

        let root = div()
            .id("terminal")
            .key_context("Terminal")
            .track_focus(&self.focus)
            .on_key_down(cx.listener(Self::on_key_down))
            .on_scroll_wheel(cx.listener(Self::on_scroll))
            .on_click(cx.listener(|this, _, window, _| window.focus(&this.focus)))
            .relative()
            .flex()
            .flex_col()
            .flex_1()
            .min_h_0()
            .overflow_hidden()
            .p(px(PADDING))
            .bg(theme.card_bg)
            .font_family(MONO_FONT)
            .text_size(px(FONT_SIZE))
            .line_height(px(LINE_HEIGHT))
            .cursor_text();

        if let Some(error) = &self.error {
            return root.child(div().text_color(theme.git_deleted).child(format!("Terminal failed to start: {error}")));
        }

        // Fit the PTY to the panel: measure the available area each frame.
        let entity = cx.entity().downgrade();
        let sizer = canvas(
            move |bounds, _window, cx| {
                let cols = (f32::from(bounds.size.width) / cell_width).floor().max(2.0) as u16;
                let rows = (f32::from(bounds.size.height) / LINE_HEIGHT).floor().max(1.0) as u16;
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
        let default_bg = colors.as_ref().map(|c| hsla(c.background)).unwrap_or(theme.card_bg.into());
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
                    .h(px(LINE_HEIGHT))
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
    use gpui::{AppContext as _, TestAppContext, VisualTestContext};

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

    #[gpui::test]
    fn runs_a_shell_and_encodes_typed_keys(cx: &mut TestAppContext) {
        cx.executor().allow_parking();
        cx.update(|cx| {
            cx.set_global(Theme::dark_modern());
            cx.set_global(crate::settings::Settings { config: scry_core::Config::default(), error: None });
        });
        let root = std::env::temp_dir();
        let window = cx.add_window(|_, cx| TerminalView::new(root, Some("echo agent_started_$((40+2))".into()), cx));
        let view = window.root(cx).unwrap();
        let mut cx = VisualTestContext::from_window(window.into(), cx);

        // agent_command ran in the shell (the arithmetic proves the shell evaluated it).
        wait_for(&view, &mut cx, "agent_started_42");

        // Keys go through libghostty's encoder into the pty.
        view.update_in(&mut cx, |v, window, _| v.focus(window));
        cx.simulate_keystrokes("e c h o space t y p e d _ o k enter");
        wait_for(&view, &mut cx, "typed_ok\n");
    }
}

