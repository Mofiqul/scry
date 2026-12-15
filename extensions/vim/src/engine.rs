//! Vim keys (spec Article 10). UI-free: the extension's glue (`lib.rs`) feeds keys in and turns
//! the returned [`Effect`]s into extension API calls; the text comes from a [`Buffer`] (a file
//! tab's lines, or one side of a diff).
//!
//! Normal: counts, `h j k l`, `w b e`, `0 ^ $`, `gg G`, `{ }`, `Ctrl-d/u/f/b`, `/ ? n N * #`,
//! `v V ⌃v`, `yy`, `]c [c`, `zo zc za zR zM`, `Enter`/`o` (open the file in a tab), `:` commands,
//! `Ctrl-w h/l/w` (switch side), `Tab` (other pane), `Esc` (file list).
//! Visual (characters, lines or a block): motions extend the selection, `o` swaps ends (`O` the
//! block's sides), `y` copies, `Esc` leaves.
//!
//! With [`Vim::editable`] (file tabs, spec 10.3) it also edits: Insert mode, operators with
//! motions and text objects, registers, `.` repeat and `:w`-style commands — see `edit.rs`.

use std::collections::HashMap;
use std::ops::Range;

mod edit;
mod object;
pub use edit::{Register, cursor_at, offset, slice};

/// A key press, already decoded from the UI toolkit.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Key {
    Char(char),
    Ctrl(char),
    Escape,
    Enter,
    Backspace,
    Tab,
    Up,
    Down,
    Left,
    Right,
    PageUp,
    PageDown,
    Home,
    End,
}

/// The text the cursor moves over: one line per display row.
/// `None` marks rows without text on this side (fillers, folds); they behave like empty lines
/// for motions and are skipped when copying.
pub trait Buffer {
    fn line_count(&self) -> usize;
    fn line(&self, row: usize) -> Option<&str>;
}

/// Ordered by row, then column.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Default)]
pub struct Cursor {
    pub row: usize,
    /// Byte offset in the line.
    pub col: usize,
}

/// What a visual selection covers.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Visual {
    /// `v`: from the anchor to the cursor.
    Char,
    /// `V`: whole lines.
    Line,
    /// `⌃v`: a rectangle of character columns.
    Block,
}

/// A visual block: rows and character columns, both inclusive.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Block {
    pub top: usize,
    pub bottom: usize,
    pub left: usize,
    /// `None` after `$`: to each line's end.
    pub right: Option<usize>,
}

/// The bytes of `line` inside a block's columns (`None` when the line ends before them).
pub fn block_segment(line: &str, left: usize, right: Option<usize>) -> Option<Range<usize>> {
    let start = line.char_indices().nth(left)?.0;
    let end = match right {
        Some(right) => byte_of_char(line, right + 1),
        None => line.len(),
    };
    Some(start..end.max(start))
}

/// The byte offset of character `n` in `line` (its length past the end).
fn byte_of_char(line: &str, n: usize) -> usize {
    line.char_indices().nth(n).map_or(line.len(), |(i, _)| i)
}

/// A position's column in characters.
fn char_col_at(buf: &impl Buffer, p: Cursor) -> usize {
    let line = text(buf, p.row);
    line[..p.col.min(line.len())].chars().count()
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Mode {
    Normal,
    Visual(Visual),
    Search { forward: bool },
    Command,
    /// Typing goes to the editor; only Esc comes back (editable buffers).
    Insert,
}

/// `:` commands.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Command {
    Inline,
    SideBySide,
    Quit,
    NextTab,
    PreviousTab,
    /// 1-based line number on the new side.
    GoToLine(usize),
    Edit,
    /// `:w`
    Write,
    /// `:wq`, `:x`
    WriteQuit,
    /// `:e <file>`
    EditFile(String),
    /// `:rename [name]` (language server rename; no name opens the rename box).
    Rename(Option<String>),
    /// `:s/from/to/[g]` over `lines` (0-based, inclusive), literal text.
    Substitute { lines: SubstituteRange, from: String, to: String, global: bool },
    Unknown(String),
}

/// Which lines `:s` works on.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SubstituteRange {
    /// The cursor's line.
    Current,
    /// `%`
    All,
    /// `a,b` (1-based in the command, stored 1-based) or `'<,'>` (the last visual selection).
    Lines(usize, usize),
    Visual,
}

/// What the view should do after a key.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Effect {
    None,
    /// The cursor or selection changed: redraw and keep the cursor visible.
    Moved,
    /// Copy this text to the clipboard.
    Yank { text: String, lines: usize },
    Run(Command),
    NextChange(usize),
    PreviousChange(usize),
    /// `]d` / `[d` in a file tab: the next / previous diagnostic (spec 11.3).
    NextDiagnostic(usize),
    PreviousDiagnostic(usize),
    OpenFold,
    CloseFolds,
    ToggleFold,
    OpenAllFolds,
    /// Open the file at the cursor line in a file tab (diff view).
    OpenFile,
    SwitchSide,
    FocusOtherPane,
    FocusFileList,
    /// Show a message (e.g. "Pattern not found").
    Message(String),
    /// Replace the text from `start` to `end` (exclusive; `\n` between lines) with `text`, then
    /// put the cursor at `cursor` in the new text. One undo step. Positions, not offsets, so an
    /// edit costs the rows it touches, not the whole text.
    Edit { start: Cursor, end: Cursor, text: String, cursor: Cursor },
    /// Enter Insert mode with the cursor at `cursor` (after applying `edit`: start, end, text).
    Insert { edit: Option<(Cursor, Cursor, String)>, cursor: Cursor },
    Undo(usize),
    Redo(usize),
    /// `"+p` / `"+P`: the view reads the clipboard and calls [`Vim::paste_text`].
    PasteClipboard { before: bool, count: usize },
    /// `gd`: go to the definition under the cursor (language server).
    GoToDefinition,
    /// `K`: show hover information (language server).
    Hover,
    /// `grn` (Neovim's default): rename the symbol under the cursor.
    Rename,
    /// `gra` (Neovim's default): code actions for the cursor or the visual selection.
    CodeActions,
}

#[derive(Debug, Clone)]
pub struct Vim {
    pub mode: Mode,
    pub cursor: Cursor,
    /// The other end of a visual selection.
    pub anchor: Cursor,
    /// Column kept across vertical moves (like vim's `curswant`), in characters.
    want_col: usize,
    count: Option<usize>,
    /// First key of a two-key sequence: `g`, `z`, `]`, `[`, `y`, or `w` for Ctrl-w.
    pending: Option<char>,
    /// Text typed after `:`, `/` or `?`.
    pub input: String,
    last_search: Option<(String, bool)>,
    /// Rows per page, kept up to date by the view (for Ctrl-d/u/f/b).
    pub page_rows: usize,
    /// Last `f t F T` search, for `;` and `,`.
    last_find: Option<(char, char)>,
    /// Editing keys on (file tabs); off for the read-only diff view.
    editable: bool,
    edit: edit::EditState,
}

impl Default for Vim {
    fn default() -> Self {
        Self {
            mode: Mode::Normal,
            cursor: Cursor::default(),
            anchor: Cursor::default(),
            want_col: 0,
            count: None,
            pending: None,
            input: String::new(),
            last_search: None,
            page_rows: 30,
            last_find: None,
            editable: false,
            edit: edit::EditState::default(),
        }
    }
}

impl Vim {
    /// An engine that edits (file tabs): Insert mode, operators, registers, `.`.
    pub fn editable() -> Self {
        Self { editable: true, ..Self::default() }
    }

    pub fn is_editable(&self) -> bool {
        self.editable
    }

    pub fn mode_label(&self) -> &'static str {
        match self.mode {
            Mode::Insert => "INSERT",
            Mode::Normal => "NORMAL",
            Mode::Visual(Visual::Char) => "VISUAL",
            Mode::Visual(Visual::Line) => "VISUAL LINE",
            Mode::Visual(Visual::Block) => "VISUAL BLOCK",
            Mode::Search { .. } => "SEARCH",
            Mode::Command => "COMMAND",
        }
    }

    /// The `:`/`/`/`?` line being typed, for the status bar.
    pub fn command_line(&self) -> Option<String> {
        match self.mode {
            Mode::Command => Some(format!(":{}", self.input)),
            Mode::Search { forward } => Some(format!("{}{}", if forward { '/' } else { '?' }, self.input)),
            _ => None,
        }
    }

    /// Moves the cursor (clicks, change navigation) and leaves visual mode.
    pub fn set_cursor(&mut self, cursor: Cursor, buf: &impl Buffer) {
        self.cursor = cursor;
        if matches!(self.mode, Mode::Visual(_)) {
            self.mode = Mode::Normal;
        }
        self.clamp(buf);
        self.want_col = self.char_col(buf);
    }

    /// Selects from `anchor` to `cursor` (both on characters) in Visual mode: a mouse selection.
    pub fn select(&mut self, anchor: Cursor, cursor: Cursor, kind: Visual, buf: &impl Buffer) {
        self.mode = Mode::Visual(kind);
        self.anchor = anchor;
        self.cursor = cursor;
        self.clamp(buf);
        self.want_col = self.char_col(buf);
    }

    /// The visual block between the anchor and the cursor.
    pub fn block(&self, buf: &impl Buffer) -> Block {
        let (a, c) = (char_col_at(buf, self.anchor), char_col_at(buf, self.cursor));
        Block {
            top: self.anchor.row.min(self.cursor.row),
            bottom: self.anchor.row.max(self.cursor.row),
            left: a.min(c),
            right: (self.want_col != usize::MAX).then(|| a.max(c)),
        }
    }

    /// Keeps the cursor inside the buffer (after the content changed).
    pub fn clamp(&mut self, buf: &impl Buffer) {
        let last = buf.line_count().saturating_sub(1);
        self.cursor.row = self.cursor.row.min(last);
        self.cursor.col = clamp_col(text(buf, self.cursor.row), self.cursor.col);
        self.anchor.row = self.anchor.row.min(last);
        self.anchor.col = clamp_col(text(buf, self.anchor.row), self.anchor.col);
    }

    /// The selected byte range on `row`, for drawing (`None` when not selected).
    pub fn selection_on(&self, row: usize, buf: &impl Buffer) -> Option<Range<usize>> {
        let Mode::Visual(kind) = self.mode else { return None };
        let (start, end) = ordered(self.anchor, self.cursor);
        if row < start.row || row > end.row {
            return None;
        }
        let line = text(buf, row);
        match kind {
            Visual::Line => return Some(0..line.len()),
            Visual::Block => {
                let block = self.block(buf);
                return block_segment(line, block.left, block.right);
            }
            Visual::Char => {}
        }
        let from = if row == start.row { start.col } else { 0 };
        let to = if row == end.row { next_char(line, end.col) } else { line.len() };
        Some(from.min(line.len())..to.min(line.len()))
    }

    pub fn handle(&mut self, key: Key, buf: &impl Buffer) -> Effect {
        if buf.line_count() == 0 {
            return Effect::None;
        }
        match self.mode {
            Mode::Search { forward } => self.handle_input(key, buf, Some(forward)),
            Mode::Command => self.handle_input(key, buf, None),
            // The view only sends Esc in Insert mode, through `leave_insert`.
            Mode::Insert => Effect::None,
            Mode::Normal | Mode::Visual(_) if self.editable => self.handle_editing(key, buf),
            Mode::Normal | Mode::Visual(_) => self.handle_normal(key, buf),
        }
    }

    fn handle_input(&mut self, key: Key, buf: &impl Buffer, search: Option<bool>) -> Effect {
        match key {
            Key::Escape => {
                self.mode = Mode::Normal;
                self.input.clear();
                Effect::Moved
            }
            Key::Backspace => {
                if self.input.pop().is_none() {
                    self.mode = Mode::Normal;
                }
                Effect::Moved
            }
            Key::Enter => {
                let input = std::mem::take(&mut self.input);
                self.mode = Mode::Normal;
                match search {
                    Some(forward) if input.is_empty() => self.search_again(buf, forward),
                    Some(forward) => {
                        self.last_search = Some((input, forward));
                        self.search_again(buf, true)
                    }
                    None => {
                        let command = parse_command(&input);
                        if self.editable && let Some(effect) = self.run_edit_command(&command, buf) {
                            return effect;
                        }
                        Effect::Run(command)
                    }
                }
            }
            Key::Char(c) => {
                self.input.push(c);
                Effect::Moved
            }
            _ => Effect::None,
        }
    }

    fn handle_normal(&mut self, key: Key, buf: &impl Buffer) -> Effect {
        // Second key of a sequence.
        if let Some(first) = self.pending.take() {
            return self.handle_sequence(first, key, buf);
        }
        // Counts: digits, but a lone 0 is "start of line".
        if let Key::Char(c @ '0'..='9') = key {
            if c != '0' || self.count.is_some() {
                let digit = c as usize - '0' as usize;
                self.count = Some(self.count.unwrap_or(0).saturating_mul(10).saturating_add(digit).min(100_000));
                return Effect::None;
            }
        }
        let count_given = self.count.is_some();
        let count = self.count.take().unwrap_or(1).max(1);
        let visual = matches!(self.mode, Mode::Visual(_));

        match key {
            Key::Char('h') | Key::Left => self.move_horizontal(buf, -(count as isize)),
            Key::Char('l') | Key::Right => self.move_horizontal(buf, count as isize),
            Key::Char('j') | Key::Down => self.move_vertical(buf, count as isize),
            Key::Char('k') | Key::Up => self.move_vertical(buf, -(count as isize)),
            Key::Ctrl('d') => self.move_vertical(buf, (self.page_rows / 2).max(1) as isize * count as isize),
            Key::Ctrl('u') => self.move_vertical(buf, -((self.page_rows / 2).max(1) as isize) * count as isize),
            Key::Ctrl('f') | Key::PageDown => self.move_vertical(buf, self.page_rows.max(1) as isize * count as isize),
            Key::Ctrl('b') | Key::PageUp => self.move_vertical(buf, -(self.page_rows.max(1) as isize) * count as isize),
            Key::Char('w') | Key::Char('W') => self.repeat(buf, count, Self::word_forward),
            Key::Char('b') | Key::Char('B') => self.repeat(buf, count, Self::word_backward),
            Key::Char('e') | Key::Char('E') => self.repeat(buf, count, Self::word_end),
            Key::Char('0') | Key::Home => self.set_col(buf, 0),
            Key::Char('^') => {
                let line = text(buf, self.cursor.row);
                let first = line.find(|c: char| !c.is_whitespace()).unwrap_or(0);
                self.set_col(buf, first)
            }
            Key::Char('$') | Key::End => {
                let line = text(buf, self.cursor.row);
                self.set_col(buf, line.len())
            }
            Key::Char('G') => {
                let last = buf.line_count() - 1;
                self.go_to_row(buf, if count_given { (count - 1).min(last) } else { last })
            }
            Key::Char('}') => self.repeat(buf, count, Self::paragraph_forward),
            Key::Char('{') => self.repeat(buf, count, Self::paragraph_backward),
            Key::Char('/') | Key::Char('?') => {
                self.mode = Mode::Search { forward: key == Key::Char('/') };
                self.input.clear();
                Effect::Moved
            }
            Key::Char(':') => {
                self.mode = Mode::Command;
                self.input.clear();
                if count_given {
                    // `5:` → `:.,.+4` in vim; here just start the line with the count.
                    self.input = count.to_string();
                }
                Effect::Moved
            }
            Key::Char(';') | Key::Char(',') => match self.last_find {
                Some((kind, target)) => {
                    // `,` searches the other way.
                    let kind = if key == Key::Char(',') { reverse_find(kind) } else { kind };
                    self.find_char(buf, kind, target, count, true)
                }
                None => Effect::None,
            },
            Key::Char('%') => self.match_bracket(buf),
            Key::Char('n') => self.repeat_search(buf, count, true),
            Key::Char('N') => self.repeat_search(buf, count, false),
            Key::Char('*') | Key::Char('#') => {
                let Some(word) = word_under_cursor(text(buf, self.cursor.row), self.cursor.col) else {
                    return Effect::Message("No word under the cursor".into());
                };
                self.last_search = Some((word, key == Key::Char('*')));
                self.repeat_search(buf, count, true)
            }
            Key::Char('v') | Key::Char('V') | Key::Ctrl('v') => {
                let kind = match key {
                    Key::Char('v') => Visual::Char,
                    Key::Char('V') => Visual::Line,
                    _ => Visual::Block,
                };
                self.mode = match self.mode {
                    Mode::Visual(current) if current == kind => Mode::Normal,
                    Mode::Visual(_) => Mode::Visual(kind),
                    _ => {
                        self.anchor = self.cursor;
                        Mode::Visual(kind)
                    }
                };
                Effect::Moved
            }
            // `O` in a block: to the other side on the same row (elsewhere it's `o`).
            Key::Char('O') if self.mode == Mode::Visual(Visual::Block) => {
                let (a, c) = (char_col_at(buf, self.anchor), char_col_at(buf, self.cursor));
                self.anchor.col = clamp_col(text(buf, self.anchor.row), byte_of_char(text(buf, self.anchor.row), c));
                self.cursor.col = clamp_col(text(buf, self.cursor.row), byte_of_char(text(buf, self.cursor.row), a));
                self.want_col = self.char_col(buf);
                Effect::Moved
            }
            Key::Char('o' | 'O') if visual => {
                std::mem::swap(&mut self.anchor, &mut self.cursor);
                self.want_col = self.char_col(buf);
                Effect::Moved
            }
            Key::Char('y') if visual => {
                let effect = self.yank_selection(buf);
                self.mode = Mode::Normal;
                effect
            }
            Key::Escape if visual => {
                self.mode = Mode::Normal;
                Effect::Moved
            }
            Key::Escape => Effect::FocusFileList,
            Key::Enter | Key::Char('o') => Effect::OpenFile,
            Key::Tab => Effect::FocusOtherPane,
            // A text object (`viw`, `vap`, `vi{`…).
            Key::Char(c @ ('i' | 'a')) if visual => {
                self.pending = Some(c);
                self.count = count_given.then_some(count);
                Effect::None
            }
            Key::Char(c @ ('g' | 'z' | ']' | '[' | 'y' | 'f' | 't' | 'F' | 'T')) => {
                self.pending = Some(c);
                self.count = count_given.then_some(count);
                Effect::None
            }
            Key::Ctrl('w') => {
                self.pending = Some('w');
                Effect::None
            }
            _ => Effect::None,
        }
    }

    fn handle_sequence(&mut self, first: char, key: Key, buf: &impl Buffer) -> Effect {
        let count_given = self.count.is_some();
        let count = self.count.take().unwrap_or(1).max(1);
        match (first, key) {
            ('g', Key::Char('d')) if self.editable => Effect::GoToDefinition,
            // `gr` waits for a third key: `grn`, `gra` (Neovim's LSP defaults).
            ('g', Key::Char('r')) if self.editable => {
                self.pending = Some(GR);
                Effect::None
            }
            (GR, Key::Char('n')) => Effect::Rename,
            (GR, Key::Char('a')) => Effect::CodeActions,
            (c @ ('i' | 'a'), Key::Char(object)) if matches!(self.mode, Mode::Visual(_)) => {
                self.select_object(buf, c == 'i', object, count)
            }
            ('g', Key::Char('g')) => {
                let last = buf.line_count() - 1;
                self.go_to_row(buf, if count_given { (count - 1).min(last) } else { 0 })
            }
            ('z', Key::Char('o')) => Effect::OpenFold,
            ('z', Key::Char('c')) | ('z', Key::Char('M')) => Effect::CloseFolds,
            ('z', Key::Char('a')) => Effect::ToggleFold,
            ('z', Key::Char('R')) => Effect::OpenAllFolds,
            (']', Key::Char('c')) => Effect::NextChange(count),
            ('[', Key::Char('c')) => Effect::PreviousChange(count),
            (']', Key::Char('d')) if self.editable => Effect::NextDiagnostic(count),
            ('[', Key::Char('d')) if self.editable => Effect::PreviousDiagnostic(count),
            (kind @ ('f' | 't' | 'F' | 'T'), Key::Char(target)) => {
                self.last_find = Some((kind, target));
                self.find_char(buf, kind, target, count, false)
            }
            ('y', Key::Char('y')) => {
                let last = buf.line_count() - 1;
                let end = (self.cursor.row + count - 1).min(last);
                self.yank_lines(buf, self.cursor.row, end)
            }
            ('w', Key::Char('h' | 'l' | 'w' | 'p')) | ('w', Key::Ctrl('h' | 'l' | 'w')) => Effect::SwitchSide,
            _ => Effect::None,
        }
    }

    // MARK: Motions

    fn char_col(&self, buf: &impl Buffer) -> usize {
        let line = text(buf, self.cursor.row);
        line[..self.cursor.col.min(line.len())].chars().count()
    }

    fn set_col(&mut self, buf: &impl Buffer, col: usize) -> Effect {
        self.cursor.col = clamp_col(text(buf, self.cursor.row), col);
        self.want_col = if col >= text(buf, self.cursor.row).len() { usize::MAX } else { self.char_col(buf) };
        Effect::Moved
    }

    fn move_horizontal(&mut self, buf: &impl Buffer, delta: isize) -> Effect {
        let line = text(buf, self.cursor.row);
        let mut col = self.cursor.col;
        for _ in 0..delta.unsigned_abs() {
            col = if delta > 0 { next_char(line, col) } else { prev_char(line, col) };
        }
        self.cursor.col = clamp_col(line, col);
        self.want_col = self.char_col(buf);
        Effect::Moved
    }

    fn move_vertical(&mut self, buf: &impl Buffer, delta: isize) -> Effect {
        let last = buf.line_count() as isize - 1;
        let row = (self.cursor.row as isize + delta).clamp(0, last) as usize;
        self.go_to_row_keep_col(buf, row)
    }

    fn go_to_row_keep_col(&mut self, buf: &impl Buffer, row: usize) -> Effect {
        self.cursor.row = row;
        let line = text(buf, row);
        let byte = line.char_indices().nth(self.want_col).map_or(line.len(), |(i, _)| i);
        self.cursor.col = clamp_col(line, byte);
        Effect::Moved
    }

    /// `gg` / `G`: to a row, first non-blank character.
    fn go_to_row(&mut self, buf: &impl Buffer, row: usize) -> Effect {
        self.cursor.row = row;
        let line = text(buf, row);
        self.cursor.col = clamp_col(line, line.find(|c: char| !c.is_whitespace()).unwrap_or(0));
        self.want_col = self.char_col(buf);
        Effect::Moved
    }

    fn repeat(&mut self, buf: &impl Buffer, count: usize, motion: fn(&Self, &dyn BufferRef) -> Cursor) -> Effect {
        let buf_ref = Wrap(buf);
        for _ in 0..count {
            self.cursor = motion(self, &buf_ref);
        }
        self.cursor.col = clamp_col(text(buf, self.cursor.row), self.cursor.col);
        self.want_col = self.char_col(buf);
        Effect::Moved
    }

    fn word_forward(&self, buf: &dyn BufferRef) -> Cursor {
        let mut p = self.cursor;
        let start = class_at(buf, p);
        let Some(mut next) = step(buf, p) else { return p };
        // Leave the current word.
        if start != Class::Space {
            while class_at(buf, next) == start {
                match step(buf, next) {
                    Some(n) => next = n,
                    None => return next,
                }
            }
        }
        p = next;
        // Skip blanks, stopping on an empty line.
        while class_at(buf, p) == Class::Space {
            if is_line_end(buf, p) {
                match step(buf, p) {
                    Some(n) => {
                        p = n;
                        if buf.text(p.row).is_empty() {
                            return p;
                        }
                    }
                    None => return p,
                }
            } else {
                match step(buf, p) {
                    Some(n) => p = n,
                    None => return p,
                }
            }
        }
        p
    }

    fn word_end(&self, buf: &dyn BufferRef) -> Cursor {
        let Some(mut p) = step(buf, self.cursor) else { return self.cursor };
        while class_at(buf, p) == Class::Space {
            match step(buf, p) {
                Some(n) => p = n,
                None => return p,
            }
        }
        let class = class_at(buf, p);
        while let Some(n) = step(buf, p) {
            if class_at(buf, n) != class || is_line_end(buf, n) {
                break;
            }
            p = n;
        }
        p
    }

    fn word_backward(&self, buf: &dyn BufferRef) -> Cursor {
        let Some(mut p) = step_back(buf, self.cursor) else { return self.cursor };
        while class_at(buf, p) == Class::Space {
            if buf.text(p.row).is_empty() && p != self.cursor {
                return p;
            }
            match step_back(buf, p) {
                Some(n) => p = n,
                None => return p,
            }
        }
        let class = class_at(buf, p);
        while let Some(n) = step_back(buf, p) {
            if n.row != p.row || class_at(buf, n) != class {
                break;
            }
            p = n;
        }
        p
    }

    fn paragraph_forward(&self, buf: &dyn BufferRef) -> Cursor {
        let last = buf.count() - 1;
        let mut row = self.cursor.row;
        // Skip blank lines we're on, then find the next blank line.
        while row < last && buf.text(row).trim().is_empty() {
            row += 1;
        }
        while row < last && !buf.text(row).trim().is_empty() {
            row += 1;
        }
        Cursor { row, col: 0 }
    }

    fn paragraph_backward(&self, buf: &dyn BufferRef) -> Cursor {
        let mut row = self.cursor.row;
        while row > 0 && buf.text(row).trim().is_empty() {
            row -= 1;
        }
        while row > 0 && !buf.text(row).trim().is_empty() {
            row -= 1;
        }
        Cursor { row, col: 0 }
    }

    /// `f t F T` (and `;` `,`): to `target` on the line. `t`/`T` stop just before it; repeating
    /// one (`again`) skips a target right next to the cursor.
    fn find_char(&mut self, buf: &impl Buffer, kind: char, target: char, count: usize, again: bool) -> Effect {
        let line = text(buf, self.cursor.row);
        let forward = matches!(kind, 'f' | 't');
        let till = matches!(kind, 't' | 'T');
        let mut col = self.cursor.col;
        for i in 0..count {
            let skip_adjacent = till && (again || i > 0);
            let found = if forward {
                let mut from = next_char(line, col);
                if skip_adjacent {
                    from = next_char(line, from);
                }
                line[from.min(line.len())..].find(target).map(|i| from + i)
            } else {
                let mut to = col;
                if skip_adjacent {
                    to = prev_char(line, to);
                }
                line[..to.min(line.len())].rfind(target)
            };
            let Some(at) = found else { return Effect::None };
            col = match (till, forward) {
                (false, _) => at,
                (true, true) => prev_char(line, at),
                (true, false) => next_char(line, at),
            };
        }
        self.cursor.col = col;
        self.want_col = self.char_col(buf);
        Effect::Moved
    }

    /// `%`: the bracket matching the one under (or after) the cursor on this line. Reads rows
    /// only until the match.
    fn match_bracket(&mut self, buf: &impl Buffer) -> Effect {
        let row = self.cursor.row;
        let line = text(buf, row);
        let from = self.cursor.col.min(line.len());
        let Some((col, open)) = line[from..].char_indices().find(|(_, c)| "()[]{}".contains(*c)).map(|(i, c)| (from + i, c))
        else {
            return Effect::None;
        };
        let (pair, forward) = match open {
            '(' => (')', true),
            '[' => (']', true),
            '{' => ('}', true),
            ')' => ('(', false),
            ']' => ('[', false),
            _ => ('{', false),
        };
        let mut depth = 0usize;
        let mut found = None;
        let mut visit = |at: Cursor, c: char| {
            if c == open {
                depth += 1;
            } else if c == pair {
                depth -= 1;
                if depth == 0 {
                    found = Some(at);
                    return true;
                }
            }
            false
        };
        if forward {
            'scan: for r in row..buf.line_count() {
                let l = text(buf, r);
                let first = if r == row { col } else { 0 };
                for (i, c) in l[first..].char_indices() {
                    if visit(Cursor { row: r, col: first + i }, c) {
                        break 'scan;
                    }
                }
            }
        } else {
            'scan: for r in (0..=row).rev() {
                let l = text(buf, r);
                let last = if r == row { col + open.len_utf8() } else { l.len() };
                for (i, c) in l[..last].char_indices().rev() {
                    if visit(Cursor { row: r, col: i }, c) {
                        break 'scan;
                    }
                }
            }
        }
        let Some(found) = found else { return Effect::None };
        self.cursor = found;
        self.want_col = self.char_col(buf);
        Effect::Moved
    }

    // MARK: Search

    fn repeat_search(&mut self, buf: &impl Buffer, count: usize, same_direction: bool) -> Effect {
        let mut effect = Effect::None;
        for _ in 0..count {
            effect = self.search_again(buf, same_direction);
            if matches!(effect, Effect::Message(_)) {
                break;
            }
        }
        effect
    }

    /// Searches for the last pattern, in its own direction (`same_direction`) or the opposite.
    fn search_again(&mut self, buf: &impl Buffer, same_direction: bool) -> Effect {
        let Some((pattern, forward)) = self.last_search.clone() else {
            return Effect::Message("No previous search".into());
        };
        let forward = forward == same_direction;
        match find(buf, &pattern, self.cursor, forward) {
            Some(found) => {
                self.cursor = found;
                self.want_col = self.char_col(buf);
                Effect::Moved
            }
            None => Effect::Message(format!("Pattern not found: {pattern}")),
        }
    }

    // MARK: Yank

    fn yank_selection(&self, buf: &impl Buffer) -> Effect {
        let Mode::Visual(kind) = self.mode else { return Effect::None };
        let (start, end) = ordered(self.anchor, self.cursor);
        match kind {
            Visual::Line => return self.yank_lines(buf, start.row, end.row),
            Visual::Block => {
                let text = self.block_text(buf);
                return Effect::Yank { text, lines: end.row - start.row + 1 };
            }
            Visual::Char => {}
        }
        let lines = end.row - start.row + 1;
        Effect::Yank { text: slice(buf, start, visual_end(buf, end)), lines }
    }

    /// The block's text, one line per row (empty for rows that end before it).
    fn block_text(&self, buf: &impl Buffer) -> String {
        let block = self.block(buf);
        (block.top..=block.bottom)
            .map(|row| {
                let line = buf.line(row).unwrap_or("");
                block_segment(line, block.left, block.right).map_or("", |range| &line[range])
            })
            .collect::<Vec<_>>()
            .join("\n")
    }

    fn yank_lines(&self, buf: &impl Buffer, start: usize, end: usize) -> Effect {
        let lines: Vec<&str> = (start..=end).filter_map(|row| buf.line(row)).collect();
        let count = lines.len();
        let mut text = lines.join("\n");
        text.push('\n');
        Effect::Yank { text, lines: count }
    }
}

/// `:` command parsing.
pub fn parse_command(input: &str) -> Command {
    let input = input.trim();
    if let Ok(line) = input.parse::<usize>() {
        return Command::GoToLine(line.max(1));
    }
    if let Some(substitute) = parse_substitute(input) {
        return substitute;
    }
    if input == "rename" || input == "Rename" {
        return Command::Rename(None);
    }
    if let Some(name) = input.strip_prefix("rename ").or_else(|| input.strip_prefix("Rename ")) {
        return Command::Rename(Some(name.trim().to_string()));
    }
    if let Some(file) = input.strip_prefix("e ").or_else(|| input.strip_prefix("edit ")) {
        return Command::EditFile(file.trim().to_string());
    }
    match input {
        "w" | "write" => Command::Write,
        "wq" | "x" | "xit" | "exit" => Command::WriteQuit,
        "inline" | "in" => Command::Inline,
        "split" | "sp" | "vsplit" | "vs" | "sidebyside" | "sbs" => Command::SideBySide,
        "q" | "quit" | "close" | "clo" | "tabclose" | "tabc" => Command::Quit,
        "tabnext" | "tabn" | "bnext" | "bn" => Command::NextTab,
        "tabprev" | "tabp" | "tabprevious" | "tabN" | "bprevious" | "bp" => Command::PreviousTab,
        "e" | "edit" | "open" => Command::Edit,
        other => Command::Unknown(other.to_string()),
    }
}

/// `[range]s/from/to/[g]`: ranges `%`, `a,b`, `'<,'>`; any delimiter after `s`.
fn parse_substitute(input: &str) -> Option<Command> {
    let (lines, rest) = if let Some(rest) = input.strip_prefix('%') {
        (SubstituteRange::All, rest)
    } else if let Some(rest) = input.strip_prefix("'<,'>") {
        (SubstituteRange::Visual, rest)
    } else {
        let digits = input.find(|c: char| !(c.is_ascii_digit() || c == ',')).unwrap_or(0);
        match input[..digits].split_once(',') {
            Some((a, b)) => (SubstituteRange::Lines(a.parse().ok()?, b.parse().ok()?), &input[digits..]),
            None if digits > 0 => {
                let n = input[..digits].parse().ok()?;
                (SubstituteRange::Lines(n, n), &input[digits..])
            }
            None => (SubstituteRange::Current, input),
        }
    };
    let rest = rest.strip_prefix("substitute").or_else(|| rest.strip_prefix('s'))?;
    let delimiter = rest.chars().next().filter(|c| !c.is_alphanumeric() && !c.is_whitespace())?;
    let mut parts = rest[delimiter.len_utf8()..].splitn(3, delimiter);
    let from = parts.next()?.to_string();
    let to = parts.next().unwrap_or("").to_string();
    let flags = parts.next().unwrap_or("");
    (!from.is_empty()).then(|| Command::Substitute { lines, from, to, global: flags.contains('g') })
}

/// The pending state after `gr` (a character no key sequence uses).
const GR: char = '\u{1}';

fn reverse_find(kind: char) -> char {
    match kind {
        'f' => 'F',
        'F' => 'f',
        't' => 'T',
        _ => 't',
    }
}

// MARK: Helpers

fn text<B: Buffer + ?Sized>(buf: &B, row: usize) -> &str {
    buf.line(row).unwrap_or("")
}

/// Object-safe view of a buffer for the motion functions.
trait BufferRef {
    fn count(&self) -> usize;
    fn text(&self, row: usize) -> &str;
}

struct Wrap<'a, B: Buffer>(&'a B);

impl<B: Buffer> BufferRef for Wrap<'_, B> {
    fn count(&self) -> usize {
        self.0.line_count()
    }
    fn text(&self, row: usize) -> &str {
        text(self.0, row)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Class {
    Space,
    Word,
    Punct,
}

fn class_of(c: char) -> Class {
    if c.is_whitespace() {
        Class::Space
    } else if c.is_alphanumeric() || c == '_' {
        Class::Word
    } else {
        Class::Punct
    }
}

/// The class at `p`; the end of a line counts as a blank.
fn class_at(buf: &dyn BufferRef, p: Cursor) -> Class {
    buf.text(p.row)[p.col.min(buf.text(p.row).len())..].chars().next().map_or(Class::Space, class_of)
}

fn is_line_end(buf: &dyn BufferRef, p: Cursor) -> bool {
    p.col >= buf.text(p.row).len()
}

/// The next position, treating each line end as one position.
fn step(buf: &dyn BufferRef, p: Cursor) -> Option<Cursor> {
    let line = buf.text(p.row);
    if p.col < line.len() {
        Some(Cursor { row: p.row, col: next_char(line, p.col) })
    } else if p.row + 1 < buf.count() {
        Some(Cursor { row: p.row + 1, col: 0 })
    } else {
        None
    }
}

fn step_back(buf: &dyn BufferRef, p: Cursor) -> Option<Cursor> {
    if p.col > 0 {
        let line = buf.text(p.row);
        Some(Cursor { row: p.row, col: prev_char(line, p.col.min(line.len())) })
    } else if p.row > 0 {
        let line = buf.text(p.row - 1);
        Some(Cursor { row: p.row - 1, col: line.len() })
    } else {
        None
    }
}

fn next_char(line: &str, col: usize) -> usize {
    line[col.min(line.len())..].chars().next().map_or(line.len(), |c| col + c.len_utf8())
}

fn prev_char(line: &str, col: usize) -> usize {
    line[..col.min(line.len())].chars().next_back().map_or(0, |c| col - c.len_utf8())
}

/// In normal mode the cursor sits on a character: never past the last one.
fn clamp_col(line: &str, col: usize) -> usize {
    if line.is_empty() {
        return 0;
    }
    let last = prev_char(line, line.len());
    let mut col = col.min(last);
    while !line.is_char_boundary(col) {
        col -= 1;
    }
    col
}

/// Just after the Visual selection's last position `p`: past the line break when `p` is on a
/// line's end (Vim's selection can include it).
fn visual_end<B: Buffer + ?Sized>(buf: &B, p: Cursor) -> Cursor {
    let line = text(buf, p.row);
    if p.col >= line.len() && p.row + 1 < buf.line_count() {
        Cursor { row: p.row + 1, col: 0 }
    } else {
        Cursor { row: p.row, col: next_char(line, p.col) }
    }
}

/// The Visual position of the last character before `end` (the reverse of [`visual_end`]): a
/// line's end when `end` starts the next row.
fn last_selected<B: Buffer + ?Sized>(buf: &B, end: Cursor) -> Cursor {
    if end.col == 0 && end.row > 0 {
        Cursor { row: end.row - 1, col: text(buf, end.row - 1).len() }
    } else {
        Cursor { row: end.row, col: prev_char(text(buf, end.row), end.col) }
    }
}

fn ordered(a: Cursor, b: Cursor) -> (Cursor, Cursor) {
    if (a.row, a.col) <= (b.row, b.col) { (a, b) } else { (b, a) }
}

fn word_under_cursor(line: &str, col: usize) -> Option<String> {
    let is_word = |c: char| c.is_alphanumeric() || c == '_';
    let col = col.min(line.len());
    let start = line[..col].char_indices().rev().take_while(|(_, c)| is_word(*c)).last().map_or(col, |(i, _)| i);
    let end = line[col..].char_indices().find(|(_, c)| !is_word(*c)).map_or(line.len(), |(i, _)| col + i);
    (end > start).then(|| line[start..end].to_string())
}

/// Smart-case literal search from `from` (exclusive), wrapping around the buffer.
fn find(buf: &impl Buffer, pattern: &str, from: Cursor, forward: bool) -> Option<Cursor> {
    let ignore_case = !pattern.chars().any(char::is_uppercase);
    let needle = if ignore_case { pattern.to_lowercase() } else { pattern.to_string() };
    let rows = buf.line_count();
    let matches_in = |row: usize| -> Vec<usize> {
        let Some(line) = buf.line(row) else { return Vec::new() };
        let hay = if ignore_case { line.to_lowercase() } else { line.to_string() };
        // Lowercasing can change byte lengths for some scripts; keep only boundaries that exist.
        hay.match_indices(&needle).map(|(i, _)| i).filter(|&i| line.is_char_boundary(i)).collect()
    };
    for step in 0..=rows {
        let row = if forward { (from.row + step) % rows } else { (from.row + rows * 2 - step) % rows };
        let mut hits = matches_in(row);
        if !forward {
            hits.reverse();
        }
        let hit = hits.into_iter().find(|&col| {
            if step == 0 {
                if forward { col > from.col } else { col < from.col }
            } else if step == rows {
                // Back on the starting row after wrapping: the part we skipped first.
                if forward { col <= from.col } else { col >= from.col }
            } else {
                true
            }
        });
        if let Some(col) = hit {
            return Some(Cursor { row, col });
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Lines(Vec<Option<String>>);

    impl Buffer for Lines {
        fn line_count(&self) -> usize {
            self.0.len()
        }
        fn line(&self, row: usize) -> Option<&str> {
            self.0.get(row).and_then(|l| l.as_deref())
        }
    }

    fn buf(lines: &[&str]) -> Lines {
        Lines(lines.iter().map(|l| if *l == "~" { None } else { Some(l.to_string()) }).collect())
    }

    /// Feeds a vim key string: plain chars, plus <esc> <cr> <bs> <tab> <c-x>.
    fn keys(vim: &mut Vim, b: &Lines, input: &str) -> Vec<Effect> {
        let mut effects = Vec::new();
        let mut rest = input;
        while !rest.is_empty() {
            let (key, len) = if let Some(end) = rest.strip_prefix('<').and_then(|r| r.find('>')) {
                let name = &rest[1..=end];
                let key = match name {
                    "esc" => Key::Escape,
                    "cr" => Key::Enter,
                    "bs" => Key::Backspace,
                    "tab" => Key::Tab,
                    n if n.starts_with("c-") => Key::Ctrl(n.chars().nth(2).unwrap()),
                    _ => panic!("unknown key <{name}>"),
                };
                (key, end + 2)
            } else {
                let c = rest.chars().next().unwrap();
                (Key::Char(c), c.len_utf8())
            };
            effects.push(vim.handle(key, b));
            rest = &rest[len..];
        }
        effects
    }

    fn at(vim: &Vim) -> (usize, usize) {
        (vim.cursor.row, vim.cursor.col)
    }

    #[test]
    fn hjkl_with_counts_and_sticky_column() {
        let b = buf(&["hello world", "hi", "another line"]);
        let mut v = Vim::default();
        keys(&mut v, &b, "8l");
        assert_eq!(at(&v), (0, 8));
        keys(&mut v, &b, "j");
        assert_eq!(at(&v), (1, 1), "clamped to the short line");
        keys(&mut v, &b, "j");
        assert_eq!(at(&v), (2, 8), "column remembered");
        keys(&mut v, &b, "100k");
        assert_eq!(at(&v), (0, 8));
        keys(&mut v, &b, "3h");
        assert_eq!(at(&v), (0, 5));
    }

    #[test]
    fn line_motions() {
        let b = buf(&["    let x = 1;", ""]);
        let mut v = Vim::default();
        keys(&mut v, &b, "$");
        assert_eq!(at(&v), (0, 13));
        keys(&mut v, &b, "0");
        assert_eq!(at(&v), (0, 0));
        keys(&mut v, &b, "^");
        assert_eq!(at(&v), (0, 4));
        keys(&mut v, &b, "j$");
        assert_eq!(at(&v), (1, 0), "empty line");
    }

    #[test]
    fn word_motions_cross_lines_and_punctuation() {
        let b = buf(&["let foo = bar.baz();", "", "next"]);
        let mut v = Vim::default();
        keys(&mut v, &b, "w");
        assert_eq!(at(&v), (0, 4)); // foo
        keys(&mut v, &b, "2w");
        assert_eq!(at(&v), (0, 10)); // bar (skipping "=")
        keys(&mut v, &b, "w");
        assert_eq!(at(&v), (0, 13)); // "."
        keys(&mut v, &b, "e");
        assert_eq!(at(&v), (0, 16)); // end of baz
        keys(&mut v, &b, "ww");
        assert_eq!(at(&v), (1, 0), "w stops on an empty line");
        keys(&mut v, &b, "w");
        assert_eq!(at(&v), (2, 0));
        keys(&mut v, &b, "b");
        assert_eq!(at(&v), (1, 0));
        keys(&mut v, &b, "b");
        assert_eq!(at(&v), (0, 17), "back to the `();` punctuation");
    }

    #[test]
    fn gg_and_g_with_counts() {
        let b = buf(&["a", "  b", "c", "d"]);
        let mut v = Vim::default();
        keys(&mut v, &b, "G");
        assert_eq!(at(&v), (3, 0));
        keys(&mut v, &b, "gg");
        assert_eq!(at(&v), (0, 0));
        keys(&mut v, &b, "2G");
        assert_eq!(at(&v), (1, 2), "first non-blank");
        keys(&mut v, &b, "3gg");
        assert_eq!(at(&v), (2, 0));
    }

    #[test]
    fn paragraphs_and_pages() {
        let b = buf(&["a", "b", "", "c", "d", "", "e"]);
        let mut v = Vim::default();
        keys(&mut v, &b, "}");
        assert_eq!(at(&v), (2, 0));
        keys(&mut v, &b, "}");
        assert_eq!(at(&v), (5, 0));
        keys(&mut v, &b, "{");
        assert_eq!(at(&v), (2, 0));
        v.page_rows = 4;
        keys(&mut v, &b, "gg<c-d>");
        assert_eq!(at(&v), (2, 0));
        keys(&mut v, &b, "<c-f>");
        assert_eq!(at(&v), (6, 0));
        keys(&mut v, &b, "<c-b>");
        assert_eq!(at(&v), (2, 0));
    }

    #[test]
    fn search_wraps_and_repeats() {
        let b = buf(&["foo bar", "baz Foo", "foo"]);
        let mut v = Vim::default();
        keys(&mut v, &b, "/foo<cr>");
        assert_eq!(at(&v), (1, 4), "smart case: lowercase matches Foo");
        keys(&mut v, &b, "n");
        assert_eq!(at(&v), (2, 0));
        keys(&mut v, &b, "n");
        assert_eq!(at(&v), (0, 0), "wraps around");
        keys(&mut v, &b, "N");
        assert_eq!(at(&v), (2, 0));
        keys(&mut v, &b, "/Foo<cr>");
        assert_eq!(at(&v), (1, 4), "uppercase is case-sensitive");
        let effects = keys(&mut v, &b, "/nothing<cr>");
        assert_eq!(effects.last(), Some(&Effect::Message("Pattern not found: nothing".into())));
    }

    #[test]
    fn backwards_search_and_star() {
        let b = buf(&["alpha beta", "beta gamma", "alpha"]);
        let mut v = Vim::default();
        keys(&mut v, &b, "G?beta<cr>");
        assert_eq!(at(&v), (1, 0));
        keys(&mut v, &b, "n");
        assert_eq!(at(&v), (0, 6));
        keys(&mut v, &b, "gg*");
        assert_eq!(at(&v), (2, 0), "* searches the word under the cursor");
    }

    #[test]
    fn search_line_editing_and_cancel() {
        let b = buf(&["abc"]);
        let mut v = Vim::default();
        keys(&mut v, &b, "/ab");
        assert_eq!(v.command_line().as_deref(), Some("/ab"));
        assert_eq!(v.mode_label(), "SEARCH");
        keys(&mut v, &b, "<bs>");
        assert_eq!(v.command_line().as_deref(), Some("/a"));
        keys(&mut v, &b, "<esc>");
        assert_eq!(v.mode, Mode::Normal);
        assert_eq!(v.command_line(), None);
    }

    #[test]
    fn visual_yank_charwise_and_linewise() {
        let b = buf(&["hello world", "~", "second"]);
        let mut v = Vim::default();
        let effects = keys(&mut v, &b, "wve y");
        // "w" → world, "v", "e" → end of world, " " ignored, "y" yanks.
        assert_eq!(effects.last(), Some(&Effect::Yank { text: "world".into(), lines: 1 }));
        assert_eq!(v.mode, Mode::Normal);

        let effects = keys(&mut v, &b, "ggVjjy");
        assert_eq!(
            effects.last(),
            Some(&Effect::Yank { text: "hello world\nsecond\n".into(), lines: 2 }),
            "filler rows aren't copied"
        );

        let effects = keys(&mut v, &b, "gg2yy");
        assert_eq!(effects.last(), Some(&Effect::Yank { text: "hello world\n".into(), lines: 1 }));
    }

    #[test]
    fn visual_selection_ranges_for_drawing() {
        let b = buf(&["abcdef", "ghij", "klm"]);
        let mut v = Vim::default();
        keys(&mut v, &b, "llvjl");
        assert_eq!(v.selection_on(0, &b), Some(2..6));
        assert_eq!(v.selection_on(1, &b), Some(0..4));
        assert_eq!(v.selection_on(2, &b), None);
        keys(&mut v, &b, "o");
        assert_eq!(at(&v), (0, 2), "o swaps the ends");
        keys(&mut v, &b, "<esc>");
        assert_eq!(v.selection_on(0, &b), None);
    }

    #[test]
    fn sequences_and_effects() {
        let b = buf(&["a", "b"]);
        let mut v = Vim::default();
        assert_eq!(keys(&mut v, &b, "]c").last(), Some(&Effect::NextChange(1)));
        assert_eq!(keys(&mut v, &b, "3[c").last(), Some(&Effect::PreviousChange(3)));
        assert_eq!(keys(&mut v, &b, "]d").last(), Some(&Effect::None), "no diagnostics in a diff");
        let mut e = Vim::editable();
        assert_eq!(keys(&mut e, &b, "]d").last(), Some(&Effect::NextDiagnostic(1)));
        assert_eq!(keys(&mut e, &b, "2[d").last(), Some(&Effect::PreviousDiagnostic(2)));
        assert_eq!(keys(&mut v, &b, "zo").last(), Some(&Effect::OpenFold));
        assert_eq!(keys(&mut v, &b, "zc").last(), Some(&Effect::CloseFolds));
        assert_eq!(keys(&mut v, &b, "zR").last(), Some(&Effect::OpenAllFolds));
        assert_eq!(keys(&mut v, &b, "<c-w>l").last(), Some(&Effect::SwitchSide));
        assert_eq!(keys(&mut v, &b, "<cr>").last(), Some(&Effect::OpenFile));
        assert_eq!(keys(&mut v, &b, "o").last(), Some(&Effect::OpenFile));
        assert_eq!(keys(&mut v, &b, "<tab>").last(), Some(&Effect::FocusOtherPane));
        assert_eq!(keys(&mut v, &b, "<esc>").last(), Some(&Effect::FocusFileList));
    }

    #[test]
    fn commands() {
        let b = buf(&["a"]);
        let mut v = Vim::default();
        assert_eq!(keys(&mut v, &b, ":inline<cr>").last(), Some(&Effect::Run(Command::Inline)));
        assert_eq!(keys(&mut v, &b, ":split<cr>").last(), Some(&Effect::Run(Command::SideBySide)));
        assert_eq!(keys(&mut v, &b, ":q<cr>").last(), Some(&Effect::Run(Command::Quit)));
        assert_eq!(keys(&mut v, &b, ":tabn<cr>").last(), Some(&Effect::Run(Command::NextTab)));
        assert_eq!(keys(&mut v, &b, ":tabp<cr>").last(), Some(&Effect::Run(Command::PreviousTab)));
        assert_eq!(keys(&mut v, &b, ":42<cr>").last(), Some(&Effect::Run(Command::GoToLine(42))));
        assert_eq!(keys(&mut v, &b, ":wat<cr>").last(), Some(&Effect::Run(Command::Unknown("wat".into()))));
        assert_eq!(v.mode, Mode::Normal);
    }

    #[test]
    fn handles_multibyte_text() {
        let b = buf(&["héllo wörld", "日本語"]);
        let mut v = Vim::default();
        keys(&mut v, &b, "ll");
        assert_eq!(v.cursor.col, 3, "é is two bytes");
        keys(&mut v, &b, "j$");
        assert_eq!(v.cursor.col, 6, "on the last character");
        keys(&mut v, &b, "k");
        assert!(b.line(0).unwrap().is_char_boundary(v.cursor.col));
    }

    #[test]
    fn clamp_after_the_content_shrinks() {
        let mut v = Vim::default();
        v.cursor = Cursor { row: 9, col: 40 };
        v.clamp(&buf(&["short", "x"]));
        assert_eq!(at(&v), (1, 0));
    }
}
