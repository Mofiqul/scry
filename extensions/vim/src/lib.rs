//! Scry's vim mode (spec Article 10) as an extension (spec Article 13).
//!
//! [`engine`] is the UI-free vim engine: keys in, [`engine::Effect`]s out. This file binds it to
//! the extension API: each surface (a file tab's editor or a diff view) gets its own engine, its
//! keys are decoded and handled, and each effect becomes edits, selections, status-bar updates or
//! Scry commands.

pub mod engine;

use std::cell::{OnceCell, RefCell};
use std::collections::HashMap;

use engine::{Buffer, Command, Cursor, Effect, Key, Mode, Vim, Visual};
use scry_ext_api::{
    CursorStyle, KeyEvent, Mouse, Position, Selection, SelectionCause, StatusColor, SurfaceId, SurfaceKind, host,
    surface,
};

struct State {
    vim: Vim,
    kind: SurfaceKind,
    /// The editor's caret as we last left it: in Normal mode a different one was a click.
    drawn_caret: Option<Position>,
}

thread_local! {
    static SURFACES: RefCell<HashMap<SurfaceId, State>> = RefCell::new(HashMap::new());
}

/// Runs `f` on a surface's state (opening it first if Scry didn't say it was open).
fn with_state<R>(id: SurfaceId, f: impl FnOnce(&mut State) -> R) -> R {
    SURFACES.with(|surfaces| {
        let mut surfaces = surfaces.borrow_mut();
        let state = surfaces.entry(id).or_insert_with(|| new_state(surface::kind()));
        f(state)
    })
}

fn new_state(kind: SurfaceKind) -> State {
    let vim = match kind {
        SurfaceKind::FileEditor => Vim::editable(),
        SurfaceKind::DiffView => Vim::default(),
    };
    State { vim, kind, drawn_caret: None }
}

// MARK: Text

/// The surface's lines, fetched one at a time as the engine reads them: a key reads only the
/// rows it touches, so its cost doesn't grow with the file. Rows are kept in chunks made on
/// first use, so even the bookkeeping is per chunk read, not per row.
struct Lines {
    count: usize,
    chunks: Vec<OnceCell<Chunk>>,
}

/// `CHUNK` rows, each fetched on first read (`None`: a row without text).
type Chunk = Box<[OnceCell<Option<String>>]>;

/// Rows per chunk.
const CHUNK: usize = 256;

impl Lines {
    fn new() -> Self {
        let count = surface::line_count() as usize;
        Self { count, chunks: (0..count.div_ceil(CHUNK)).map(|_| OnceCell::new()).collect() }
    }

    fn line_text(&self, row: usize) -> &str {
        self.line(row).unwrap_or("")
    }
}

impl Buffer for Lines {
    fn line_count(&self) -> usize {
        self.count
    }

    fn line(&self, row: usize) -> Option<&str> {
        if row >= self.count {
            return None;
        }
        let chunk = self.chunks[row / CHUNK].get_or_init(|| (0..CHUNK).map(|_| OnceCell::new()).collect());
        chunk[row % CHUNK].get_or_init(|| surface::line(row as u32)).as_deref()
    }
}

fn to_cursor(p: Position) -> Cursor {
    Cursor { row: p.row as usize, col: p.col as usize }
}

fn to_position(c: Cursor) -> Position {
    Position { row: c.row as u32, col: c.col as u32 }
}

// MARK: Keys

/// A GPUI key press as a vim key. Vim has no ⌘, ⌃⇧ or ⌃⌥ keys: those are left to Scry (⌃⇧G shows
/// Source Control from an editor or a diff, spec 5.3).
fn decode(event: &KeyEvent) -> Option<Key> {
    if event.cmd || (event.ctrl && (event.shift || event.alt)) {
        return None;
    }
    if event.ctrl {
        let mut chars = event.key.chars();
        let c = chars.next()?;
        return chars.next().is_none().then(|| Key::Ctrl(c.to_ascii_lowercase()));
    }
    Some(match event.key.as_str() {
        "escape" => Key::Escape,
        "enter" => Key::Enter,
        "backspace" => Key::Backspace,
        "tab" if !event.shift => Key::Tab,
        "up" => Key::Up,
        "down" => Key::Down,
        "left" => Key::Left,
        "right" => Key::Right,
        "pageup" => Key::PageUp,
        "pagedown" => Key::PageDown,
        "home" => Key::Home,
        "end" => Key::End,
        "space" => Key::Char(' '),
        _ => {
            // Real key events carry the typed character; synthesized ones may only name the key.
            let text = match &event.key_char {
                Some(text) => text.clone(),
                None if event.shift => event.key.to_uppercase(),
                None => event.key.clone(),
            };
            let mut chars = text.chars();
            let c = chars.next()?;
            if chars.next().is_some() || c.is_control() {
                return None;
            }
            Key::Char(c)
        }
    })
}

// MARK: Drawing

impl State {
    /// Shows the cursor and selection: a block cursor on the character under it, the visual
    /// selection (one range per row for a block, the cursor's row first), a bar in Insert mode.
    fn draw(&mut self, buf: &Lines) {
        let vim = &self.vim;
        let caret = to_position(vim.cursor);
        let char_end = |p: Cursor| {
            let line = buf.line_text(p.row);
            // On a line's end (`vi{` over whole rows): the line break is selected too.
            if p.col >= line.len() && p.row + 1 < buf.line_count() {
                return Position { row: p.row as u32 + 1, col: 0 };
            }
            let col = p.col.min(line.len());
            Position { row: p.row as u32, col: (col + line[col..].chars().next().map_or(0, char::len_utf8)) as u32 }
        };
        let (selections, style) = match vim.mode {
            Mode::Insert => (Vec::new(), CursorStyle::Bar),
            Mode::Visual(Visual::Block) => {
                let block = vim.block(buf);
                let backwards = vim.cursor.row < vim.anchor.row;
                let mut rows: Vec<(usize, Selection)> = (block.top..=block.bottom)
                    .filter_map(|row| {
                        let seg = engine::block_segment(buf.line_text(row), block.left, block.right)?;
                        let at = |col: usize| Position { row: row as u32, col: col as u32 };
                        Some((row, Selection { start: at(seg.start), end: at(seg.end), reversed: false }))
                    })
                    .collect();
                let primary = match rows.iter().position(|(r, _)| *r == vim.cursor.row) {
                    Some(i) => Selection { reversed: backwards, ..rows.remove(i).1 },
                    None => Selection { start: caret, end: caret, reversed: backwards },
                };
                // Each added selection scrolls the editor to itself: the last ones are next to the
                // cursor.
                rows.sort_by_key(|(r, _)| std::cmp::Reverse(r.abs_diff(vim.cursor.row)));
                let selections = std::iter::once(primary).chain(rows.into_iter().map(|(_, s)| s)).collect();
                (selections, CursorStyle::Block)
            }
            Mode::Visual(kind) => {
                let (a, c) = (vim.anchor, vim.cursor);
                let backwards = (c.row, c.col) < (a.row, a.col);
                let (start, end) = if backwards { (c, a) } else { (a, c) };
                let selection = if kind == Visual::Line {
                    let last = Position { row: end.row as u32, col: buf.line_text(end.row).len() as u32 };
                    Selection { start: Position { row: start.row as u32, col: 0 }, end: last, reversed: backwards }
                } else {
                    Selection { start: to_position(start), end: char_end(end), reversed: backwards }
                };
                (vec![selection], CursorStyle::Block)
            }
            _ => (Vec::new(), CursorStyle::Block),
        };
        surface::set_selections(&selections, caret, style);
        self.drawn_caret = Some(surface::caret());
    }

    /// The status bar's mode badge and `:`/`/` line.
    fn show_status(&self) {
        let color = match self.vim.mode {
            Mode::Visual(_) => StatusColor::Visual,
            Mode::Search { .. } => StatusColor::Search,
            Mode::Command => StatusColor::Command,
            Mode::Normal | Mode::Insert => StatusColor::Normal,
        };
        host::set_status(self.vim.mode_label(), color, self.vim.command_line().as_deref());
    }

    /// Back to Normal mode, the cursor where Scry has it (new content, or vim just turned on).
    fn reset(&mut self) {
        self.vim.mode = Mode::Normal;
        self.vim.input.clear();
        if self.kind == SurfaceKind::FileEditor {
            surface::set_typing(false);
        }
        let buf = Lines::new();
        let caret = to_cursor(surface::caret());
        self.vim.anchor = caret;
        self.vim.set_cursor(caret, &buf);
        self.draw(&buf);
    }
}

// MARK: File tabs (spec 10.3)

impl State {
    fn editor_key(&mut self, key: Key) -> bool {
        let buf = Lines::new();
        if self.vim.mode == Mode::Insert {
            if !matches!(key, Key::Escape | Key::Ctrl('[') | Key::Ctrl('c')) {
                return false; // typing goes to the editor
            }
            // A block insert copies the typed text to the block's other rows.
            let effect = self.vim.leave_insert(&buf, to_cursor(surface::caret()));
            surface::set_typing(false);
            self.apply_editor(effect, buf);
            return true;
        }
        // A click may have moved the cursor since our last key.
        if self.vim.mode == Mode::Normal {
            let caret = surface::caret();
            if self.drawn_caret != Some(caret) {
                self.vim.set_cursor(to_cursor(caret), &buf);
            }
        }
        let effect = self.vim.handle(key, &buf);
        self.apply_editor(effect, buf);
        true
    }

    fn apply_editor(&mut self, effect: Effect, buf: Lines) {
        let at = to_position;
        match effect {
            Effect::None => {}
            Effect::Moved => self.draw(&buf),
            Effect::Edit { start, end, text, cursor } => {
                surface::edit(at(start), at(end), &text);
                // Rows are read again as they're needed: only the ones near the cursor.
                let buf = Lines::new();
                self.vim.cursor = cursor;
                self.vim.clamp(&buf);
                self.draw(&buf);
            }
            Effect::Insert { edit, cursor } => {
                if let Some((start, end, text)) = edit {
                    surface::edit(at(start), at(end), &text);
                }
                surface::set_typing(true);
                surface::set_selections(&[], at(cursor), CursorStyle::Bar);
                self.drawn_caret = None;
            }
            // The editor's own history; Scry tells us where the cursor ended up (`moved`).
            Effect::Undo(count) => host::execute("editor.undo", &[count.to_string()]),
            Effect::Redo(count) => host::execute("editor.redo", &[count.to_string()]),
            Effect::Yank { text, lines } => {
                host::clipboard_write(&text);
                if lines > 1 {
                    host::message(&format!("{lines} lines yanked"), false);
                }
                self.draw(&buf);
            }
            Effect::PasteClipboard { before, count } => {
                if let Some(text) = host::clipboard_read() {
                    let effect = self.vim.paste_text(&text, before, count, &buf);
                    self.apply_editor(effect, buf);
                }
            }
            Effect::Run(command) => self.editor_command(command, &buf),
            Effect::Message(text) => host::message(&text, true),
            Effect::FocusOtherPane => host::execute("pane.focus-other", &[]),
            Effect::GoToDefinition => host::execute("editor.go-to-definition", &[]),
            Effect::Hover => host::execute("editor.hover", &[]),
            Effect::Rename => host::execute("editor.rename", &[]),
            Effect::CodeActions => host::execute("editor.code-actions", &[]),
            Effect::NextDiagnostic(count) => host::execute("editor.next-diagnostic", &[count.to_string()]),
            Effect::PreviousDiagnostic(count) => host::execute("editor.previous-diagnostic", &[count.to_string()]),
            // Diff-only effects.
            Effect::NextChange(_)
            | Effect::PreviousChange(_)
            | Effect::OpenFold
            | Effect::CloseFolds
            | Effect::ToggleFold
            | Effect::OpenAllFolds
            | Effect::OpenFile
            | Effect::SwitchSide
            | Effect::FocusFileList => {}
        }
    }

    /// `:` commands in a file tab (spec 10.6).
    fn editor_command(&mut self, command: Command, buf: &Lines) {
        match command {
            Command::Write => host::execute("editor.save", &[]),
            Command::WriteQuit => host::execute("editor.save", &["close".into()]),
            Command::Quit => host::execute("surface.close", &[]),
            Command::GoToLine(line) => {
                let row = line.saturating_sub(1).min(buf.line_count().saturating_sub(1));
                let col = buf.line_text(row).find(|c: char| !c.is_whitespace()).unwrap_or(0);
                self.vim.set_cursor(Cursor { row, col }, buf);
                self.draw(buf);
            }
            Command::NextTab => host::execute("tab.next", &[]),
            Command::PreviousTab => host::execute("tab.previous", &[]),
            Command::EditFile(path) => host::execute("editor.open-file", &[path]),
            Command::Rename(name) => host::execute("editor.rename", &name.into_iter().collect::<Vec<_>>()),
            // `:e` alone reloads the file (Scry refuses when there are unsaved changes).
            Command::Edit => host::execute("editor.reload", &[]),
            Command::Inline | Command::SideBySide => host::message("Diff layouts apply to diff tabs", true),
            Command::Unknown(name) => host::message(&format!("Not an editor command: {name}"), true),
            // The engine already made the edit.
            Command::Substitute { .. } => {}
        }
    }

    /// The mouse changed the editor's selection: a selection is Visual mode (Visual Line for a
    /// triple click), a caret is Normal mode there. While the button is down the editor's
    /// selection is left as it is, so a drag isn't disturbed.
    fn follow_mouse(&mut self, mouse: Mouse) {
        if !matches!(self.vim.mode, Mode::Normal | Mode::Visual(_)) {
            return;
        }
        let buf = Lines::new();
        let Some(selection) = surface::selections().into_iter().next() else { return };
        let (start, end) = (to_cursor(selection.start), to_cursor(selection.end));
        if start >= end {
            self.vim.set_cursor(start, &buf);
        } else {
            // Vim's ends are on characters: the selection's last one, not the position after it
            // (the line break before a selection that ends at a line's start).
            let last = if end.col > 0 {
                let line = buf.line_text(end.row);
                Cursor { row: end.row, col: line[..end.col.min(line.len())].char_indices().next_back().map_or(0, |(i, _)| i) }
            } else {
                Cursor { row: end.row - 1, col: buf.line_text(end.row - 1).len() }
            };
            let last = last.max(start);
            let (anchor, head) = if selection.reversed { (last, start) } else { (start, last) };
            let kind = if mouse.clicks >= 3 { Visual::Line } else { Visual::Char };
            self.vim.select(anchor, head, kind, &buf);
        }
        if mouse.released {
            self.draw(&buf);
        } else {
            self.drawn_caret = Some(surface::caret());
        }
    }
}

// MARK: Diff views (spec 10.2)

impl State {
    fn diff_key(&mut self, key: Key) -> bool {
        // No diff showing: Tab and Esc still move focus.
        if surface::line_count() == 0 {
            match key {
                Key::Tab => host::execute("pane.focus-other", &[]),
                Key::Escape => host::execute("focus.file-list", &[]),
                _ => return false,
            }
            return true;
        }
        self.vim.page_rows = (surface::page_rows() as usize).max(1);
        let buf = Lines::new();
        let effect = self.vim.handle(key, &buf);
        self.apply_diff(effect, &buf);
        true
    }

    fn apply_diff(&mut self, effect: Effect, buf: &Lines) {
        let run = |id: &str| host::execute(id, &[]);
        match effect {
            Effect::None => {}
            Effect::Moved => self.draw(buf),
            Effect::Yank { text, lines } => {
                host::clipboard_write(&text);
                let what = if lines == 1 { "1 line".to_string() } else { format!("{lines} lines") };
                host::message(&format!("Copied {what}"), false);
            }
            Effect::Run(command) => self.diff_command(command),
            Effect::NextChange(count) => host::execute("diff.next-change", &[count.to_string()]),
            Effect::PreviousChange(count) => host::execute("diff.previous-change", &[count.to_string()]),
            Effect::OpenFold => run("diff.open-fold"),
            Effect::ToggleFold => run("diff.toggle-fold"),
            Effect::CloseFolds => run("diff.close-folds"),
            Effect::OpenAllFolds => run("diff.open-all-folds"),
            Effect::OpenFile => run("diff.open-at-cursor"),
            Effect::SwitchSide => run("diff.switch-side"),
            Effect::FocusOtherPane => run("pane.focus-other"),
            Effect::FocusFileList => run("focus.file-list"),
            Effect::Message(text) => host::message(&text, true),
            // Editing effects only come from editable engines (file tabs).
            Effect::Edit { .. }
            | Effect::Insert { .. }
            | Effect::Undo(_)
            | Effect::Redo(_)
            | Effect::PasteClipboard { .. }
            | Effect::GoToDefinition
            | Effect::Hover
            | Effect::Rename
            | Effect::CodeActions
            | Effect::NextDiagnostic(_)
            | Effect::PreviousDiagnostic(_) => {}
        }
    }

    /// `:` commands in a diff view (spec 10.2).
    fn diff_command(&mut self, command: Command) {
        let run = |id: &str| host::execute(id, &[]);
        match command {
            Command::Inline => run("diff.inline"),
            Command::SideBySide => run("diff.side-by-side"),
            Command::Quit => run("surface.close"),
            // Editor tabs, like ⌃Tab (and like these commands in file tabs).
            Command::NextTab => run("tab.next"),
            Command::PreviousTab => run("tab.previous"),
            Command::GoToLine(line) => host::execute("surface.go-to-line", &[line.to_string()]),
            Command::Edit => run("diff.open-at-cursor"),
            Command::Write | Command::WriteQuit | Command::Substitute { .. } => {
                host::message("Diffs are read-only: open the file to edit it", true)
            }
            Command::EditFile(_) | Command::Rename(_) => {
                host::message("That works in file tabs: open the file to use it", true)
            }
            Command::Unknown(name) if name.is_empty() => {}
            Command::Unknown(name) => host::message(&format!("Not a command: {name}"), true),
        }
    }
}

// MARK: Saved state (a preview tab coming back, spec 9.2)

fn encode_mode(mode: Mode) -> u8 {
    match mode {
        Mode::Normal => 0,
        Mode::Visual(Visual::Char) => 1,
        Mode::Visual(Visual::Line) => 2,
        Mode::Visual(Visual::Block) => 3,
        Mode::Search { forward: true } => 4,
        Mode::Search { forward: false } => 5,
        Mode::Command => 6,
        Mode::Insert => 7,
    }
}

fn decode_mode(byte: u8) -> Mode {
    match byte {
        1 => Mode::Visual(Visual::Char),
        2 => Mode::Visual(Visual::Line),
        3 => Mode::Visual(Visual::Block),
        4 => Mode::Search { forward: true },
        5 => Mode::Search { forward: false },
        6 => Mode::Command,
        7 => Mode::Insert,
        _ => Mode::Normal,
    }
}

fn encode_state(vim: &Vim) -> Vec<u8> {
    let mut out = vec![encode_mode(vim.mode)];
    for n in [vim.cursor.row, vim.cursor.col, vim.anchor.row, vim.anchor.col] {
        out.extend_from_slice(&(n as u64).to_le_bytes());
    }
    out
}

fn decode_state(bytes: &[u8]) -> Option<(Mode, Cursor, Cursor)> {
    if bytes.len() != 33 {
        return None;
    }
    let n = |i: usize| u64::from_le_bytes(bytes[1 + i * 8..9 + i * 8].try_into().unwrap()) as usize;
    Some((decode_mode(bytes[0]), Cursor { row: n(0), col: n(1) }, Cursor { row: n(2), col: n(3) }))
}

// MARK: Exports

struct Extension;

impl scry_ext_api::Guest for Extension {
    fn init() {}

    fn surface_opened(id: SurfaceId, kind: SurfaceKind) {
        SURFACES.with(|s| s.borrow_mut().insert(id, new_state(kind)));
        with_state(id, |state| {
            state.reset();
            state.show_status();
        });
    }

    fn surface_closed(id: SurfaceId) {
        SURFACES.with(|s| s.borrow_mut().remove(&id));
    }

    fn key(id: SurfaceId, event: KeyEvent) -> bool {
        let Some(key) = decode(&event) else { return false };
        with_state(id, |state| {
            let used = match state.kind {
                SurfaceKind::FileEditor => state.editor_key(key),
                SurfaceKind::DiffView => state.diff_key(key),
            };
            state.show_status();
            used
        })
    }

    fn selection_changed(id: SurfaceId, cause: SelectionCause) {
        with_state(id, |state| {
            match cause {
                SelectionCause::Mouse(mouse) if state.kind == SurfaceKind::FileEditor => state.follow_mouse(mouse),
                SelectionCause::Mouse(_) => {}
                // Scry moved the cursor (undo, go to definition, a diff's next change…).
                SelectionCause::Moved if state.vim.mode != Mode::Insert => {
                    let buf = Lines::new();
                    state.vim.set_cursor(to_cursor(surface::caret()), &buf);
                    state.draw(&buf);
                }
                SelectionCause::Moved => {}
                SelectionCause::Reset => state.reset(),
            }
            state.show_status();
        })
    }

    fn save_state(id: SurfaceId) -> Vec<u8> {
        // No surface is reachable here: don't open one.
        SURFACES.with(|s| s.borrow().get(&id).map(|state| encode_state(&state.vim)).unwrap_or_default())
    }

    fn restore_state(id: SurfaceId, saved: Vec<u8>) {
        let Some((mode, cursor, anchor)) = decode_state(&saved) else { return };
        with_state(id, |state| {
            (state.vim.mode, state.vim.cursor, state.vim.anchor) = (mode, cursor, anchor);
            if state.kind == SurfaceKind::FileEditor {
                surface::set_typing(mode == Mode::Insert);
            }
            if mode != Mode::Insert {
                let buf = Lines::new();
                state.vim.clamp(&buf);
                state.draw(&buf);
            }
            state.show_status();
        })
    }

    fn config_changed() {}
}

scry_ext_api::export_extension!(Extension);

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn saved_state_round_trips() {
        let mut vim = Vim::editable();
        vim.mode = Mode::Visual(Visual::Block);
        vim.cursor = Cursor { row: 3, col: 7 };
        vim.anchor = Cursor { row: 1, col: 2 };
        assert_eq!(decode_state(&encode_state(&vim)), Some((vim.mode, vim.cursor, vim.anchor)));
        assert_eq!(decode_state(&[0, 1]), None);
    }

    #[test]
    fn keys_decode_like_gpui_names_them() {
        let key = |key: &str, key_char: Option<&str>, ctrl: bool, shift: bool| KeyEvent {
            key: key.into(),
            key_char: key_char.map(Into::into),
            ctrl,
            alt: false,
            shift,
            cmd: false,
        };
        assert_eq!(decode(&key("a", Some("a"), false, false)), Some(Key::Char('a')));
        assert_eq!(decode(&key("g", None, false, true)), Some(Key::Char('G')));
        assert_eq!(decode(&key("d", None, true, false)), Some(Key::Ctrl('d')));
        assert_eq!(decode(&key("g", None, true, true)), None, "⌃⇧G is the app's");
        assert_eq!(decode(&key("escape", None, false, false)), Some(Key::Escape));
        assert_eq!(decode(&key("tab", None, false, true)), None);
    }
}
