//! Editing for [`Vim::editable`] engines (spec 10.3).
//!
//! Every change is returned as a single [`Effect::Edit`] (one undo step in the editor) or
//! [`Effect::Insert`], in row/column positions, and reads only the rows it touches: an edit's
//! cost doesn't grow with the file. Typing in Insert mode happens in the editor;
//! [`Vim::leave_insert`] reads back what was typed so `.` can repeat it.

use super::*;

/// A yank/delete register.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Register {
    pub text: String,
    /// Whole lines (pasted on their own lines).
    pub linewise: bool,
    /// A visual block's lines (pasted as a block).
    pub block: bool,
}

/// `I`, `A` or `c` in a visual block: what's typed on the first row goes to these rows on Esc.
#[derive(Debug, Clone)]
struct BlockInsert {
    rows: Vec<usize>,
    /// The character column to insert at (short lines are padded), or `None` for the line end.
    col: Option<usize>,
}

/// Editing state (lives in [`Vim`]).
#[derive(Debug, Clone, Default)]
pub(super) struct EditState {
    /// `d c y > <` waiting for a motion.
    operator: Option<char>,
    /// Count typed before the operator (`2dw`).
    op_count: usize,
    /// While an operator waits: `i`/`a` (text object) or `g f t F T` (two-key motion).
    motion_prefix: Option<char>,
    /// The register named with `"x` for the next command.
    register: Option<char>,
    awaiting_register: bool,
    /// After `r`: the replacement character.
    awaiting_replace: bool,
    registers: HashMap<char, Register>,
    /// Keys of the command being typed, for `.`.
    keys: Vec<Key>,
    /// The last change: its keys and, if it entered Insert mode, what was typed.
    last_change: Option<(Vec<Key>, Option<String>)>,
    /// A change that entered Insert mode, waiting for its typed text.
    insert_keys: Option<Vec<Key>>,
    /// Where Insert mode started, to read back the typed text.
    insert_start: Cursor,
    replaying: bool,
    /// Rows of the last visual selection, for `:'<,'>`.
    visual_rows: Option<(usize, usize)>,
    block_insert: Option<BlockInsert>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum MotionKind {
    /// The character under the end isn't included (`w`, `h`, `b`).
    Exclusive,
    /// It is (`e`, `$`, `f`).
    Inclusive,
    /// Whole lines (`j`, `k`, `G`, `gg`).
    Linewise,
}

/// Byte offset of a position in the whole text (lines joined with `\n`). Reads every row above:
/// for tests and the views, not the editing paths.
pub fn offset(buf: &impl Buffer, p: Cursor) -> usize {
    (0..p.row.min(buf.line_count())).map(|r| text(buf, r).len() + 1).sum::<usize>() + p.col.min(text(buf, p.row).len())
}

/// Position of a byte offset in a text.
pub fn cursor_at(text: &str, offset: usize) -> Cursor {
    let offset = offset.min(text.len());
    let before = &text[..offset];
    let row = before.matches('\n').count();
    let col = offset - before.rfind('\n').map_or(0, |i| i + 1);
    Cursor { row, col }
}

/// A column kept inside a line, on a character boundary.
pub(super) fn col_in(line: &str, col: usize) -> usize {
    let mut col = col.min(line.len());
    while !line.is_char_boundary(col) {
        col -= 1;
    }
    col
}

/// The text from `start` to `end` (exclusive, `\n` between lines), reading only those rows.
pub fn slice(buf: &impl Buffer, start: Cursor, end: Cursor) -> String {
    if end <= start {
        return String::new();
    }
    let first = text(buf, start.row);
    if start.row == end.row {
        return first[col_in(first, start.col)..col_in(first, end.col).max(col_in(first, start.col))].to_string();
    }
    let mut out = first[col_in(first, start.col)..].to_string();
    for row in start.row + 1..end.row {
        out.push('\n');
        out.push_str(text(buf, row));
    }
    let last = text(buf, end.row);
    out.push('\n');
    out.push_str(&last[..col_in(last, end.col)]);
    out
}

/// Where the cursor is after typing `inserted` at `at`.
fn advance(at: Cursor, inserted: &str) -> Cursor {
    match inserted.rfind('\n') {
        Some(i) => Cursor { row: at.row + inserted.matches('\n').count(), col: inserted.len() - i - 1 },
        None => Cursor { row: at.row, col: at.col + inserted.len() },
    }
}

/// The start of `inserted`'s last character once typed at `at` (where the Normal-mode cursor sits
/// after an edit); `at` when it's empty.
fn last_char_of(at: Cursor, inserted: &str) -> Cursor {
    match inserted.chars().next_back() {
        Some(c) => advance(at, &inserted[..inserted.len() - c.len_utf8()]),
        None => at,
    }
}

/// The byte in `inserted` (typed at `at`) that position `p` is on: 0 before it, its length after.
fn index_in(inserted: &str, at: Cursor, p: Cursor) -> usize {
    if p <= at {
        return 0;
    }
    let line_start = match p.row - at.row {
        0 => return (p.col - at.col).min(inserted.len()),
        rows => match inserted.match_indices('\n').nth(rows - 1) {
            Some((i, _)) => i + 1,
            None => return inserted.len(),
        },
    };
    (line_start + p.col).min(inserted.len())
}

/// Rows `first..=last` replaced by `lines` (more lines than rows add lines after `last`).
fn rows_edit(buf: &impl Buffer, first: usize, last: usize, lines: Vec<String>) -> (Cursor, Cursor, String) {
    (Cursor { row: first, col: 0 }, Cursor { row: last, col: text(buf, last).len() }, lines.join("\n"))
}

/// The end of a row.
pub(super) fn row_end(buf: &impl Buffer, row: usize) -> Cursor {
    Cursor { row, col: text(buf, row).len() }
}

pub(super) fn first_non_blank(line: &str) -> usize {
    line.find(|c: char| !c.is_whitespace()).unwrap_or(0)
}

fn indent_of(line: &str) -> &str {
    &line[..line.len() - line.trim_start().len()]
}

impl Vim {
    /// Normal / Visual keys of an editable engine.
    pub(super) fn handle_editing(&mut self, key: Key, buf: &impl Buffer) -> Effect {
        if !self.edit.replaying {
            self.edit.keys.push(key);
        }
        let effect = self.edit_key(key, buf);
        if !self.is_pending() {
            let keys = std::mem::take(&mut self.edit.keys);
            if !self.edit.replaying {
                match &effect {
                    Effect::Edit { .. } => self.edit.last_change = Some((keys, None)),
                    Effect::Insert { .. } => self.edit.insert_keys = Some(keys),
                    _ => {}
                }
            }
        }
        if let Effect::Insert { cursor, .. } = &effect {
            self.edit.insert_start = *cursor;
            self.mode = Mode::Insert;
        }
        effect
    }

    fn is_pending(&self) -> bool {
        self.pending.is_some()
            || self.count.is_some()
            || self.edit.operator.is_some()
            || self.edit.motion_prefix.is_some()
            || self.edit.awaiting_register
            || self.edit.awaiting_replace
            || self.edit.register.is_some()
    }

    fn edit_key(&mut self, key: Key, buf: &impl Buffer) -> Effect {
        if self.edit.awaiting_register {
            self.edit.awaiting_register = false;
            if let Key::Char(c) = key {
                self.edit.register = Some(c);
            }
            return Effect::None;
        }
        if self.edit.awaiting_replace {
            self.edit.awaiting_replace = false;
            let count = self.count.take().unwrap_or(1).max(1);
            return match key {
                Key::Char(c) if matches!(self.mode, Mode::Visual(_)) => self.visual_replace(buf, c),
                Key::Char(c) => self.replace_chars(buf, c, count),
                _ => Effect::None,
            };
        }
        if let Some(op) = self.edit.operator {
            return self.operator_key(op, key, buf);
        }
        // Counts and two-key sequences (`gg`, `f x`…) are the motion code's.
        if let Key::Char(c @ '0'..='9') = key
            && (c != '0' || self.count.is_some())
        {
            return self.handle_normal(key, buf);
        }
        if self.pending.is_some() {
            return self.handle_normal(key, buf);
        }

        let visual = matches!(self.mode, Mode::Visual(_));
        match key {
            Key::Char('"') => {
                self.edit.awaiting_register = true;
                Effect::None
            }
            Key::Char(c @ ('i' | 'a' | 'I' | 'A' | 'o' | 'O')) if !visual => {
                self.count = None;
                self.enter_insert(c, buf)
            }
            Key::Char('s') if !visual => self.run_keys(&[Key::Char('c'), Key::Char('l')], buf),
            Key::Char('S') if !visual => self.run_keys(&[Key::Char('c'), Key::Char('c')], buf),
            Key::Char('C') if !visual => self.run_keys(&[Key::Char('c'), Key::Char('$')], buf),
            Key::Char('D') if !visual => self.run_keys(&[Key::Char('d'), Key::Char('$')], buf),
            Key::Char('Y') if !visual => self.run_keys(&[Key::Char('y'), Key::Char('y')], buf),
            Key::Char('x') if !visual => self.run_keys(&[Key::Char('d'), Key::Char('l')], buf),
            Key::Char('X') if !visual => self.run_keys(&[Key::Char('d'), Key::Char('h')], buf),
            Key::Char(c @ ('I' | 'A')) if self.mode == Mode::Visual(Visual::Block) => {
                self.count = None;
                self.block_insert(c == 'A', buf)
            }
            Key::Char(c @ ('d' | 'x' | 'c' | 'y' | '>' | '<')) if visual => {
                let op = if c == 'x' { 'd' } else { c };
                self.visual_operator(op, buf)
            }
            Key::Char(c @ ('d' | 'c' | 'y' | '>' | '<')) => {
                self.edit.op_count = self.count.take().unwrap_or(1).max(1);
                self.edit.operator = Some(c);
                Effect::None
            }
            Key::Char(c @ ('p' | 'P')) => {
                let count = self.count.take().unwrap_or(1).max(1);
                self.paste(buf, c == 'P', count)
            }
            Key::Char('r') => {
                self.edit.awaiting_replace = true;
                Effect::None
            }
            Key::Char('J') => {
                let count = self.count.take().unwrap_or(2).max(2);
                if visual {
                    let (start, end) = ordered(self.anchor, self.cursor);
                    self.mode = Mode::Normal;
                    self.join_lines(buf, start.row, (end.row - start.row + 1).max(2))
                } else {
                    self.join_lines(buf, self.cursor.row, count)
                }
            }
            Key::Char('~') if visual => self.visual_case(buf, CaseChange::Toggle),
            Key::Char('u') if visual => self.visual_case(buf, CaseChange::Lower),
            Key::Char('U') if visual => self.visual_case(buf, CaseChange::Upper),
            Key::Char('~') => {
                let count = self.count.take().unwrap_or(1).max(1);
                self.toggle_case_chars(buf, count)
            }
            Key::Char('u') => Effect::Undo(self.count.take().unwrap_or(1).max(1)),
            Key::Ctrl('r') => Effect::Redo(self.count.take().unwrap_or(1).max(1)),
            Key::Char('.') if !visual => {
                self.count = None;
                self.repeat_last_change(buf)
            }
            Key::Char(':') if visual => {
                let (start, end) = ordered(self.anchor, self.cursor);
                self.edit.visual_rows = Some((start.row, end.row));
                self.mode = Mode::Command;
                self.input = "'<,'>".into();
                Effect::Moved
            }
            // Not the diff view's meanings: Esc cancels, Enter goes down a line.
            Key::Escape if !visual => {
                self.count = None;
                self.edit.register = None;
                Effect::None
            }
            Key::Enter if !visual => {
                let count = self.count.take().unwrap_or(1).max(1);
                self.move_vertical(buf, count as isize);
                let line = text(buf, self.cursor.row);
                self.set_col(buf, first_non_blank(line))
            }
            Key::Ctrl('w') => Effect::None,
            Key::Char('K') if !visual => Effect::Hover,
            _ => self.handle_normal(key, buf),
        }
    }

    /// Feeds keys as if typed (`x` is `dl`, `D` is `d$`…), keeping the count.
    fn run_keys(&mut self, keys: &[Key], buf: &impl Buffer) -> Effect {
        let mut effect = Effect::None;
        for &key in keys {
            effect = self.edit_key(key, buf);
        }
        effect
    }

    // MARK: Insert mode

    fn enter_insert(&mut self, how: char, buf: &impl Buffer) -> Effect {
        self.edit.block_insert = None;
        let row = self.cursor.row;
        let line = text(buf, row);
        let at = |col: usize| Cursor { row, col };
        match how {
            'i' => Effect::Insert { edit: None, cursor: at(col_in(line, self.cursor.col)) },
            'a' => {
                let col = if line.is_empty() { 0 } else { next_char(line, self.cursor.col) };
                Effect::Insert { edit: None, cursor: at(col) }
            }
            'I' => Effect::Insert { edit: None, cursor: at(first_non_blank(line)) },
            'A' => Effect::Insert { edit: None, cursor: at(line.len()) },
            'o' => {
                let indent = indent_of(line);
                let end = at(line.len());
                Effect::Insert { edit: Some((end, end, format!("\n{indent}"))), cursor: Cursor { row: row + 1, col: indent.len() } }
            }
            _ => {
                // 'O'
                let indent = indent_of(line).to_string();
                let cursor = at(indent.len());
                Effect::Insert { edit: Some((at(0), at(0), format!("{indent}\n"))), cursor }
            }
        }
    }

    /// Esc in Insert mode. `caret` is the editor's cursor; what was typed since Insert mode
    /// began is kept for `.`. The cursor steps back onto the last typed character.
    pub fn leave_insert(&mut self, buf: &impl Buffer, caret: Cursor) -> Effect {
        if self.mode != Mode::Insert {
            return Effect::None;
        }
        self.mode = Mode::Normal;
        let start = self.edit.insert_start;
        let typed = (caret >= start).then(|| slice(buf, start, caret));
        if let Some(keys) = self.edit.insert_keys.take() {
            self.edit.last_change = Some((keys, typed.clone().filter(|t| !t.is_empty())));
        }
        // A block insert: the same text on the block's other rows, the cursor where it began.
        if let (Some(block), Some(typed)) = (self.edit.block_insert.take(), typed)
            && !typed.is_empty()
            && !typed.contains('\n')
            && let (Some(&first), Some(&last)) = (block.rows.first(), block.rows.last())
        {
            let lines = (first..=last)
                .map(|row| {
                    let line = buf.line(row).unwrap_or("");
                    if !block.rows.contains(&row) {
                        return line.to_string();
                    }
                    match block.col {
                        None => format!("{line}{typed}"),
                        Some(col) => {
                            let chars = line.chars().count();
                            if chars < col {
                                format!("{line}{}{typed}", " ".repeat(col - chars))
                            } else {
                                let at = byte_of_char(line, col);
                                format!("{}{typed}{}", &line[..at], &line[at..])
                            }
                        }
                    }
                })
                .collect();
            self.cursor = start;
            self.clamp(buf);
            self.want_col = self.char_col(buf);
            let (from, to, text) = rows_edit(buf, first, last, lines);
            return Effect::Edit { start: from, end: to, text, cursor: start };
        }
        let line = text(buf, caret.row);
        let mut cursor = Cursor { row: caret.row, col: col_in(line, caret.col) };
        if cursor.col > 0 {
            cursor.col = prev_char(line, cursor.col);
        }
        self.cursor = cursor;
        self.clamp(buf);
        self.want_col = self.char_col(buf);
        Effect::Moved
    }

    // MARK: Visual block

    /// `I` / `A` in a block: Insert mode on the first row, before / after the block.
    fn block_insert(&mut self, append: bool, buf: &impl Buffer) -> Effect {
        let block = self.block(buf);
        self.edit.visual_rows = Some((block.top, block.bottom));
        self.mode = Mode::Normal;
        let col = if append { block.right.map(|right| right + 1) } else { Some(block.left) };
        // `I` skips lines that end before the block; `A` pads them.
        let rows = (block.top + 1..=block.bottom)
            .filter(|&row| append || col.is_none_or(|col| text(buf, row).chars().count() >= col))
            .collect();
        self.edit.block_insert = Some(BlockInsert { rows, col });
        let line = text(buf, block.top);
        let at = |col: usize| Cursor { row: block.top, col };
        let chars = line.chars().count();
        match col {
            Some(col) if chars < col && append => {
                let pad = " ".repeat(col - chars);
                Effect::Insert { cursor: at(line.len() + pad.len()), edit: Some((at(line.len()), at(line.len()), pad)) }
            }
            Some(col) => Effect::Insert { edit: None, cursor: at(byte_of_char(line, col)) },
            None => Effect::Insert { edit: None, cursor: at(line.len()) },
        }
    }

    /// `d c y > <` on a block.
    fn block_operator(&mut self, op: char, buf: &impl Buffer) -> Effect {
        let block = self.block(buf);
        self.edit.visual_rows = Some((block.top, block.bottom));
        if matches!(op, '>' | '<') {
            self.mode = Mode::Normal;
            return self.apply_lines(op, (block.top, block.bottom), buf);
        }
        let taken = self.block_text(buf);
        self.mode = Mode::Normal;
        self.store_register(Register { text: taken.clone(), linewise: false, block: true });
        let top = text(buf, block.top);
        if op == 'y' {
            self.cursor = Cursor { row: block.top, col: clamp_col(top, byte_of_char(top, block.left)) };
            self.want_col = self.char_col(buf);
            return Effect::Yank { text: taken, lines: block.bottom - block.top + 1 };
        }
        let rows: Vec<usize> = (block.top + 1..=block.bottom)
            .filter(|&row| block_segment(text(buf, row), block.left, block.right).is_some())
            .collect();
        let (start, end, new, first) = self.map_block(buf, &block, |_, _| String::new());
        let col = byte_of_char(&first, block.left);
        let at = |col: usize| Cursor { row: block.top, col };
        if op == 'c' {
            self.edit.block_insert = Some(BlockInsert { rows, col: Some(block.left) });
            return Effect::Insert { cursor: at(col), edit: Some((start, end, new)) };
        }
        Effect::Edit { cursor: at(clamp_col(&first, col)), start, end, text: new }
    }

    /// Replaces each row's part of the block with `f(index, part)`: the edit, and the new first row.
    fn map_block(&self, buf: &impl Buffer, block: &Block, f: impl Fn(usize, &str) -> String) -> (Cursor, Cursor, String, String) {
        let lines: Vec<String> = (block.top..=block.bottom)
            .enumerate()
            .map(|(i, row)| {
                let line = text(buf, row);
                match block_segment(line, block.left, block.right) {
                    Some(seg) => format!("{}{}{}", &line[..seg.start], f(i, &line[seg.clone()]), &line[seg.end..]),
                    None => line.to_string(),
                }
            })
            .collect();
        let first = lines[0].clone();
        let (start, end, text) = rows_edit(buf, block.top, block.bottom, lines);
        (start, end, text, first)
    }

    /// Where the cursor goes after a block edit: the block's left column on its first row.
    fn block_cursor(block: &Block, first: &str) -> Cursor {
        Cursor { row: block.top, col: clamp_col(first, byte_of_char(first, block.left)) }
    }

    /// `r` in Visual mode: every selected character becomes `c`.
    fn visual_replace(&mut self, buf: &impl Buffer, c: char) -> Effect {
        let Mode::Visual(kind) = self.mode else { return Effect::None };
        if kind == Visual::Block {
            let block = self.block(buf);
            self.mode = Mode::Normal;
            let (start, end, text, first) = self.map_block(buf, &block, |_, part| c.to_string().repeat(part.chars().count()));
            return Effect::Edit { start, end, text, cursor: Self::block_cursor(&block, &first) };
        }
        let (start, end) = self.visual_range(kind, buf);
        self.mode = Mode::Normal;
        let text: String = slice(buf, start, end).chars().map(|ch| if ch == '\n' { ch } else { c }).collect();
        Effect::Edit { start, end, text, cursor: start }
    }

    /// A characterwise or linewise selection: from its start to just after its end.
    fn visual_range(&self, kind: Visual, buf: &impl Buffer) -> (Cursor, Cursor) {
        let (start, end) = ordered(self.anchor, self.cursor);
        if kind == Visual::Line {
            (Cursor { row: start.row, col: 0 }, row_end(buf, end.row))
        } else {
            let start = Cursor { row: start.row, col: col_in(text(buf, start.row), start.col) };
            (start, visual_end(buf, end))
        }
    }

    // MARK: Operators

    fn operator_key(&mut self, op: char, key: Key, buf: &impl Buffer) -> Effect {
        if let Some(prefix) = self.edit.motion_prefix.take() {
            let total = self.edit.op_count * self.count.take().unwrap_or(1).max(1);
            return match (prefix, key) {
                ('i' | 'a', Key::Char(object)) => match self.text_object(buf, prefix == 'i', object, total, false) {
                    Some(found) if found.linewise => self.apply_lines(op, (found.start.row, found.end.row), buf),
                    // An empty object (`di(` on `()`) changes nothing, but `ci(` types there.
                    Some(found) if found.end > found.start || op == 'c' => self.apply_operator(op, found.start, found.end, buf),
                    _ => self.cancel_operator(),
                },
                (_, Key::Escape) => self.cancel_operator(),
                (prefix, key) => self.operator_motion(op, &[Key::Char(prefix), key], total, buf),
            };
        }
        match key {
            Key::Char(c @ '0'..='9') if c != '0' || self.count.is_some() => self.handle_normal(key, buf),
            Key::Escape => self.cancel_operator(),
            // `dd`, `cc`, `yy`, `>>`, `<<`: whole lines.
            Key::Char(c) if c == op => {
                let total = self.edit.op_count * self.count.take().unwrap_or(1).max(1);
                let last = buf.line_count() - 1;
                let rows = (self.cursor.row, (self.cursor.row + total - 1).min(last));
                self.apply_lines(op, rows, buf)
            }
            Key::Char(c @ ('i' | 'a' | 'g' | 'f' | 't' | 'F' | 'T')) => {
                self.edit.motion_prefix = Some(c);
                Effect::None
            }
            key => {
                let total = self.edit.op_count * self.count.take().unwrap_or(1).max(1);
                self.operator_motion(op, &[key], total, buf)
            }
        }
    }

    fn cancel_operator(&mut self) -> Effect {
        self.edit.operator = None;
        self.edit.motion_prefix = None;
        self.edit.register = None;
        self.count = None;
        Effect::None
    }

    /// Where a motion would take the cursor, without moving it.
    fn probe(&self, keys: &[Key], count: usize, buf: &impl Buffer) -> Option<Cursor> {
        let mut probe = self.clone();
        probe.editable = false;
        probe.mode = Mode::Normal;
        probe.pending = None;
        probe.count = (count > 1).then_some(count);
        let mut effect = Effect::None;
        for &key in keys {
            effect = probe.handle_normal(key, buf);
        }
        (effect == Effect::Moved && probe.pending.is_none()).then_some(probe.cursor)
    }

    fn operator_motion(&mut self, op: char, keys: &[Key], count: usize, buf: &impl Buffer) -> Effect {
        let first = keys[0];
        let kind = match keys {
            [Key::Char('j' | 'k' | 'G') | Key::Up | Key::Down] => MotionKind::Linewise,
            [Key::Char('g'), Key::Char('g')] => MotionKind::Linewise,
            [Key::Char('e' | 'E' | '$' | '%') | Key::End] => MotionKind::Inclusive,
            [Key::Char('f' | 't'), _] => MotionKind::Inclusive,
            _ => MotionKind::Exclusive,
        };
        // `cw` on a word changes to its end, like `ce`.
        let on_word = class_at(&Wrap(buf), self.cursor) != Class::Space;
        let (keys, kind) = if op == 'c' && on_word && matches!(first, Key::Char('w' | 'W')) {
            (vec![Key::Char('e')], MotionKind::Inclusive)
        } else {
            (keys.to_vec(), kind)
        };
        // `l` after an operator may reach the line's end (`3x` on the last three characters).
        let target = if matches!(keys.as_slice(), [Key::Char('l') | Key::Right | Key::Char(' ')]) {
            let line = text(buf, self.cursor.row);
            let mut col = self.cursor.col;
            for _ in 0..count {
                col = next_char(line, col);
            }
            Some(Cursor { row: self.cursor.row, col })
        } else {
            self.probe(&keys, count, buf)
        };
        let Some(mut target) = target else { return self.cancel_operator() };
        if kind == MotionKind::Linewise {
            let rows = (self.cursor.row.min(target.row), self.cursor.row.max(target.row));
            return self.apply_lines(op, rows, buf);
        }
        // `dw` on the last word of a line (or of the text) stops at the line's end.
        if matches!(first, Key::Char('w' | 'W')) {
            let last_row = buf.line_count() - 1;
            let line = text(buf, last_row);
            // Stuck on the text's last character inside a word (not on a word that starts there).
            let mid_word = target.col > 0
                && class_at(&Wrap(buf), Cursor { row: last_row, col: prev_char(line, target.col) }) == class_at(&Wrap(buf), target);
            let at_text_end = target.row == last_row && next_char(line, target.col) >= line.len() && mid_word;
            if target.row > self.cursor.row || at_text_end {
                target = Cursor { row: self.cursor.row, col: text(buf, self.cursor.row).len() };
            }
        }
        let (start, end) = ordered(self.cursor, target);
        let end_line = text(buf, end.row);
        let end = Cursor { row: end.row, col: if kind == MotionKind::Inclusive { next_char(end_line, end.col) } else { col_in(end_line, end.col) } };
        let start = Cursor { row: start.row, col: col_in(text(buf, start.row), start.col) };
        if end <= start && op != 'c' {
            return self.cancel_operator();
        }
        self.apply_operator(op, start, end, buf)
    }

    /// Visual-mode `d c y > <` on the selection.
    fn visual_operator(&mut self, op: char, buf: &impl Buffer) -> Effect {
        let Mode::Visual(kind) = self.mode else { return Effect::None };
        if kind == Visual::Block {
            return self.block_operator(op, buf);
        }
        let linewise = kind == Visual::Line;
        let (start, end) = ordered(self.anchor, self.cursor);
        self.edit.visual_rows = Some((start.row, end.row));
        self.mode = Mode::Normal;
        if linewise || matches!(op, '>' | '<') {
            return self.apply_lines(op, (start.row, end.row), buf);
        }
        let end = visual_end(buf, end);
        let start = Cursor { row: start.row, col: col_in(text(buf, start.row), start.col) };
        self.apply_operator(op, start, end, buf)
    }

    /// An operator on whole lines `rows` (inclusive).
    fn apply_lines(&mut self, op: char, rows: (usize, usize), buf: &impl Buffer) -> Effect {
        self.edit.operator = None;
        let (a, b) = rows;
        let first = Cursor { row: a, col: 0 };
        let mut yanked = slice(buf, first, row_end(buf, b));
        yanked.push('\n');
        match op {
            'y' => {
                let lines = b - a + 1;
                self.store(yanked.clone(), true);
                self.cursor.row = a;
                self.clamp(buf);
                Effect::Yank { text: yanked, lines }
            }
            'd' => {
                self.store(yanked, true);
                // Take the newline after the lines, or before them at the end of the text. The
                // cursor goes to the first non-blank of the line that takes their place.
                let (start, end, row, row_text) = if b + 1 < buf.line_count() {
                    (first, Cursor { row: b + 1, col: 0 }, a, text(buf, b + 1))
                } else if a > 0 {
                    (row_end(buf, a - 1), row_end(buf, b), a - 1, text(buf, a - 1))
                } else {
                    (first, row_end(buf, b), 0, "")
                };
                Effect::Edit { cursor: Cursor { row, col: first_non_blank(row_text) }, start, end, text: String::new() }
            }
            'c' => {
                self.store(yanked, true);
                let indent = indent_of(text(buf, a)).to_string();
                let cursor = Cursor { row: a, col: indent.len() };
                Effect::Insert { edit: Some((first, row_end(buf, b), indent)), cursor }
            }
            '>' | '<' => {
                let lines: Vec<String> = (a..=b)
                    .map(|row| {
                        let line = text(buf, row);
                        if op == '>' {
                            if line.is_empty() { String::new() } else { format!("    {line}") }
                        } else {
                            let strip = line.len() - line.trim_start_matches(' ').len();
                            let strip = if line.starts_with('\t') { 1 } else { strip.min(4) };
                            line[strip..].to_string()
                        }
                    })
                    .collect();
                let cursor = Cursor { row: a, col: first_non_blank(&lines[0]) };
                Effect::Edit { start: first, end: row_end(buf, b), text: lines.join("\n"), cursor }
            }
            _ => Effect::None,
        }
    }

    /// A characterwise operator on the text from `start` to `end` (exclusive).
    fn apply_operator(&mut self, op: char, start: Cursor, end: Cursor, buf: &impl Buffer) -> Effect {
        self.edit.operator = None;
        let end = end.max(start);
        let taken = slice(buf, start, end);
        match op {
            'y' => {
                let lines = end.row - start.row + 1;
                self.store(taken.clone(), false);
                self.cursor = start;
                self.want_col = self.char_col(buf);
                Effect::Yank { text: taken, lines }
            }
            'd' => {
                self.store(taken, false);
                // Stay on a character: deleting to the end of a line moves back one.
                let (first, last) = (text(buf, start.row), text(buf, end.row));
                let joined_line = format!("{}{}", &first[..col_in(first, start.col)], &last[col_in(last, end.col)..]);
                let cursor = Cursor { row: start.row, col: clamp_col(&joined_line, start.col) };
                Effect::Edit { start, end, text: String::new(), cursor }
            }
            'c' => {
                self.store(taken, false);
                Effect::Insert { edit: Some((start, end, String::new())), cursor: start }
            }
            '>' | '<' => self.apply_lines(op, (start.row, end.row), buf),
            _ => Effect::None,
        }
    }

    /// Puts deleted or yanked text in the named register (if any) and the unnamed one.
    fn store(&mut self, text: String, linewise: bool) {
        self.store_register(Register { text, linewise, block: false });
    }

    fn store_register(&mut self, register: Register) {
        let linewise = register.linewise;
        match self.edit.register.take() {
            Some(name @ 'A'..='Z') => {
                let entry = self.edit.registers.entry(name.to_ascii_lowercase()).or_default();
                entry.text.push_str(&register.text);
                entry.linewise |= linewise;
                let appended = entry.clone();
                self.edit.registers.insert('"', appended);
            }
            Some(name) if name != '"' && name != '+' && name != '*' => {
                self.edit.registers.insert(name, register.clone());
                self.edit.registers.insert('"', register);
            }
            _ => {
                self.edit.registers.insert('"', register);
            }
        }
    }

    pub fn register(&self, name: char) -> Option<&Register> {
        self.edit.registers.get(&name)
    }

    // MARK: Small edits

    /// `p` / `P` from the selected register (`"+` asks the view for the clipboard).
    fn paste(&mut self, buf: &impl Buffer, before: bool, count: usize) -> Effect {
        let name = self.edit.register.take().unwrap_or('"');
        if matches!(name, '+' | '*') {
            return Effect::PasteClipboard { before, count };
        }
        let Some(register) = self.edit.registers.get(&name.to_ascii_lowercase()).cloned() else {
            return Effect::Message(format!("Register {name} is empty"));
        };
        self.paste_register(&register, before, count, buf)
    }

    /// Pastes `text` (the clipboard, for `"+p`): whole lines when it ends with a newline.
    pub fn paste_text(&mut self, text: &str, before: bool, count: usize, buf: &impl Buffer) -> Effect {
        let register = Register { text: text.to_string(), linewise: text.ends_with('\n'), block: false };
        self.paste_register(&register, before, count, buf)
    }

    fn paste_register(&mut self, register: &Register, before: bool, count: usize, buf: &impl Buffer) -> Effect {
        // In Visual mode the selection is replaced (and goes to the unnamed register).
        // A block: one line of text replaces every row's part; anything else goes on the first.
        if self.mode == Mode::Visual(Visual::Block) {
            let block = self.block(buf);
            let replaced = self.block_text(buf);
            self.mode = Mode::Normal;
            let pasted = register.text.trim_end_matches('\n').to_string();
            let each_row = !pasted.contains('\n');
            let (start, end, text, first) = self.map_block(buf, &block, |i, _| if each_row || i == 0 { pasted.clone() } else { String::new() });
            self.edit.registers.insert('"', Register { text: replaced, linewise: false, block: true });
            return Effect::Edit { start, end, text, cursor: Self::block_cursor(&block, &first) };
        }
        if let Mode::Visual(kind) = self.mode {
            let linewise = kind == Visual::Line;
            let (start, end) = self.visual_range(kind, buf);
            self.mode = Mode::Normal;
            let replaced = slice(buf, start, end);
            let text = register.text.trim_end_matches(if linewise && register.linewise { "\n" } else { "" }).to_string();
            self.edit.registers.insert('"', Register { text: replaced, linewise, block: false });
            return Effect::Edit { start, end, text, cursor: start };
        }
        if register.block {
            return self.paste_block(register, before, count, buf);
        }
        let content = register.text.repeat(count);
        let row = self.cursor.row;
        let line = text(buf, row);
        if register.linewise {
            let body = content.strip_suffix('\n').unwrap_or(&content);
            let (at, text, first) = if before {
                (Cursor { row, col: 0 }, format!("{body}\n"), Cursor { row, col: 0 })
            } else {
                (row_end(buf, row), format!("\n{body}"), Cursor { row: row + 1, col: 0 })
            };
            let cursor = advance(first, &body[..first_non_blank(body)]);
            Effect::Edit { start: at, end: at, text, cursor }
        } else {
            let col = if before || line.is_empty() { col_in(line, self.cursor.col) } else { next_char(line, self.cursor.col) };
            let at = Cursor { row, col };
            let cursor = last_char_of(at, &content);
            Effect::Edit { start: at, end: at, text: content, cursor }
        }
    }

    /// Pastes a blockwise register as a block at the cursor's column (after it for `p`), on
    /// the following rows: short lines are padded, lines are added past the end.
    fn paste_block(&mut self, register: &Register, before: bool, count: usize, buf: &impl Buffer) -> Effect {
        let pieces: Vec<String> = register.text.split('\n').map(|piece| piece.repeat(count)).collect();
        let width = pieces.iter().map(|p| p.chars().count()).max().unwrap_or(0);
        let top = self.cursor.row;
        let line = text(buf, top);
        let col = char_col_at(buf, self.cursor) + usize::from(!before && !line.is_empty());
        let last = buf.line_count() - 1;
        let lines: Vec<String> = pieces
            .iter()
            .enumerate()
            .map(|(i, piece)| {
                let line = if top + i <= last { text(buf, top + i) } else { "" };
                let chars = line.chars().count();
                if chars < col {
                    format!("{line}{}{piece}", " ".repeat(col - chars))
                } else {
                    // Text after the block stays in its column.
                    let at = byte_of_char(line, col);
                    let pad = if at < line.len() { " ".repeat(width - piece.chars().count()) } else { String::new() };
                    format!("{}{piece}{pad}{}", &line[..at], &line[at..])
                }
            })
            .collect();
        let cursor = Cursor { row: top, col: byte_of_char(&lines[0], col) };
        let (start, end, text) = rows_edit(buf, top, (top + pieces.len() - 1).min(last), lines);
        Effect::Edit { cursor, start, end, text }
    }

    /// `r`: replaces `count` characters with `c`.
    fn replace_chars(&mut self, buf: &impl Buffer, c: char, count: usize) -> Effect {
        let line = text(buf, self.cursor.row);
        let start = self.cursor.col.min(line.len());
        let mut end = start;
        for _ in 0..count {
            if end >= line.len() {
                return Effect::None; // not enough characters, like vim
            }
            end = next_char(line, end);
        }
        let at = |col: usize| Cursor { row: self.cursor.row, col };
        let text = c.to_string().repeat(count);
        let cursor = at(start + text.len() - c.len_utf8());
        Effect::Edit { start: at(start), end: at(end), text, cursor }
    }

    /// `J`: joins `count` lines from `row`, with one space between (none before `)`).
    fn join_lines(&mut self, buf: &impl Buffer, row: usize, count: usize) -> Effect {
        let last = (row + count - 1).min(buf.line_count() - 1);
        if last == row {
            return Effect::None;
        }
        let mut joined_line = text(buf, row).trim_end().to_string();
        let mut cursor_col = joined_line.len();
        for r in row + 1..=last {
            let next = text(buf, r).trim_start();
            cursor_col = joined_line.len();
            if !next.is_empty() && !next.starts_with(')') && !joined_line.is_empty() {
                joined_line.push(' ');
            }
            joined_line.push_str(next);
        }
        Effect::Edit { start: Cursor { row, col: 0 }, end: row_end(buf, last), text: joined_line, cursor: Cursor { row, col: cursor_col } }
    }

    fn toggle_case_chars(&mut self, buf: &impl Buffer, count: usize) -> Effect {
        let line = text(buf, self.cursor.row);
        let start = self.cursor.col.min(line.len());
        let mut end = start;
        for _ in 0..count {
            if end < line.len() {
                end = next_char(line, end);
            }
        }
        if end == start {
            return Effect::None;
        }
        let at = |col: usize| Cursor { row: self.cursor.row, col };
        let text = change_case(&line[start..end], CaseChange::Toggle);
        Effect::Edit { start: at(start), end: at(end), text, cursor: at(clamp_col(line, end)) }
    }

    fn visual_case(&mut self, buf: &impl Buffer, change: CaseChange) -> Effect {
        let Mode::Visual(kind) = self.mode else { return Effect::None };
        if kind == Visual::Block {
            let block = self.block(buf);
            self.mode = Mode::Normal;
            let (start, end, text, first) = self.map_block(buf, &block, |_, part| change_case(part, change));
            return Effect::Edit { start, end, text, cursor: Self::block_cursor(&block, &first) };
        }
        let (start, end) = self.visual_range(kind, buf);
        self.mode = Mode::Normal;
        let text = change_case(&slice(buf, start, end), change);
        Effect::Edit { start, end, text, cursor: start }
    }

    // MARK: Repeat and commands

    /// `.`: replays the last change's keys, then what it typed in Insert mode.
    fn repeat_last_change(&mut self, buf: &impl Buffer) -> Effect {
        let Some((keys, typed)) = self.edit.last_change.clone() else { return Effect::None };
        self.edit.replaying = true;
        let mut effect = Effect::None;
        for key in keys {
            effect = self.handle_editing(key, buf);
        }
        self.edit.replaying = false;
        self.edit.keys.clear();
        match effect {
            Effect::Insert { edit, cursor } => {
                self.mode = Mode::Normal;
                let typed = typed.unwrap_or_default();
                let (start, end, text) = match edit {
                    // The typed text goes where the cursor was, inside the pre-edit's text.
                    Some((start, end, pre)) => {
                        let at = index_in(&pre, start, cursor);
                        (start, end, format!("{}{}{}", &pre[..at], typed, &pre[at..]))
                    }
                    None => (cursor, cursor, typed.clone()),
                };
                Effect::Edit { start, end, text, cursor: last_char_of(cursor, &typed) }
            }
            effect => effect,
        }
    }

    /// `:s` edits the text itself; other commands go to the view.
    pub(super) fn run_edit_command(&mut self, command: &Command, buf: &impl Buffer) -> Option<Effect> {
        let Command::Substitute { lines, from, to, global } = command else { return None };
        let last = buf.line_count() - 1;
        let (a, b) = match lines {
            SubstituteRange::Current => (self.cursor.row, self.cursor.row),
            SubstituteRange::All => (0, last),
            SubstituteRange::Lines(a, b) => (a.saturating_sub(1).min(last), b.saturating_sub(1).min(last)),
            SubstituteRange::Visual => self.edit.visual_rows.unwrap_or((self.cursor.row, self.cursor.row)),
        };
        let (a, b) = (a.min(b), a.max(b));
        let mut changed_row = None;
        let new_lines: Vec<String> = (a..=b)
            .map(|row| {
                let line = text(buf, row);
                let new = if *global { line.replace(from.as_str(), to) } else { line.replacen(from.as_str(), to, 1) };
                if new != line {
                    changed_row = Some(row);
                }
                new
            })
            .collect();
        let Some(row) = changed_row else { return Some(Effect::Message(format!("Pattern not found: {from}"))) };
        let cursor = Cursor { row, col: first_non_blank(&new_lines[row - a]) };
        Some(Effect::Edit { start: Cursor { row: a, col: 0 }, end: row_end(buf, b), text: new_lines.join("\n"), cursor })
    }
}

#[derive(Clone, Copy)]
enum CaseChange {
    Toggle,
    Lower,
    Upper,
}

fn change_case(text: &str, change: CaseChange) -> String {
    match change {
        CaseChange::Lower => text.to_lowercase(),
        CaseChange::Upper => text.to_uppercase(),
        CaseChange::Toggle => text
            .chars()
            .map(|c| if c.is_uppercase() { c.to_lowercase().collect::<String>() } else { c.to_uppercase().collect() })
            .collect(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A text buffer that applies the engine's edits, like the editor does.
    struct Text(Vec<String>);

    impl Buffer for Text {
        fn line_count(&self) -> usize {
            self.0.len()
        }
        fn line(&self, row: usize) -> Option<&str> {
            self.0.get(row).map(String::as_str)
        }
    }

    impl Text {
        fn new(text: &str) -> Self {
            Text(text.split('\n').map(str::to_string).collect())
        }
        fn string(&self) -> String {
            self.0.join("\n")
        }
        /// The text with `start..end` replaced, as the editor applies an edit.
        fn edited(&self, start: Cursor, end: Cursor, text: &str) -> Self {
            let mut s = self.string();
            s.replace_range(offset(self, start)..offset(self, end), text);
            Text::new(&s)
        }
    }

    /// Types `keys` (vim notation: `<esc>`, `<cr>`, `<c-r>`; anything else is a character) into
    /// a buffer holding `text`, with the cursor at `|`. Insert-mode text is typed into the buffer
    /// as the editor would. Returns the text with `|` at the cursor.
    fn run(text: &str, keys: &str) -> String {
        let mut vim = Vim::editable();
        let at = text.find('|').expect("cursor marker");
        let mut buf = Text::new(&text.replace('|', ""));
        vim.cursor = cursor_at(&buf.string(), at);
        let mut caret = 0usize; // Insert mode's cursor
        let mut undo: Vec<String> = Vec::new();
        let mut redo: Vec<String> = Vec::new();
        let mut chars = keys.chars().peekable();
        while let Some(c) = chars.next() {
            let key = if c == '<' {
                let name: String = chars.by_ref().take_while(|&c| c != '>').collect();
                match name.as_str() {
                    "esc" => Key::Escape,
                    "cr" => Key::Enter,
                    "bs" => Key::Backspace,
                    "lt" => Key::Char('<'),
                    other if other.starts_with("c-") => Key::Ctrl(other.chars().nth(2).unwrap()),
                    other => panic!("unknown key <{other}>"),
                }
            } else {
                Key::Char(c)
            };
            if vim.mode == Mode::Insert {
                match key {
                    Key::Escape => {
                        let at = cursor_at(&buf.string(), caret);
                        if let Effect::Edit { start, end, text, cursor } = vim.leave_insert(&buf, at) {
                            buf = buf.edited(start, end, &text);
                            vim.cursor = cursor;
                        }
                    }
                    Key::Char(c) => {
                        let mut s = buf.string();
                        s.insert(caret, c);
                        caret += c.len_utf8();
                        buf = Text::new(&s);
                    }
                    Key::Enter => {
                        let mut s = buf.string();
                        s.insert(caret, '\n');
                        caret += 1;
                        buf = Text::new(&s);
                    }
                    _ => {}
                }
                continue;
            }
            match vim.handle(key, &buf) {
                Effect::Edit { start, end, text, cursor } => {
                    undo.push(buf.string());
                    redo.clear();
                    buf = buf.edited(start, end, &text);
                    vim.cursor = cursor;
                }
                Effect::Insert { edit, cursor } => {
                    undo.push(buf.string());
                    if let Some((start, end, text)) = edit {
                        buf = buf.edited(start, end, &text);
                    }
                    caret = offset(&buf, cursor);
                }
                Effect::Undo(_) => {
                    if let Some(previous) = undo.pop() {
                        redo.push(buf.string());
                        buf = Text::new(&previous);
                        vim.clamp(&buf);
                    }
                }
                Effect::Redo(_) => {
                    if let Some(next) = redo.pop() {
                        undo.push(buf.string());
                        buf = Text::new(&next);
                        vim.clamp(&buf);
                    }
                }
                _ => {}
            }
        }
        let mut s = buf.string();
        let at = if vim.mode == Mode::Insert { caret } else { offset(&buf, vim.cursor) };
        s.insert(at, '|');
        s
    }

    #[test]
    fn insert_mode_entries() {
        assert_eq!(run("he|llo", "iX<esc>"), "he|Xllo");
        assert_eq!(run("he|llo", "aX<esc>"), "hel|Xlo");
        assert_eq!(run("  he|llo", "I- <esc>"), "  -| hello", "Esc steps back onto the last typed character");
        assert_eq!(run("he|llo", "A!<esc>"), "hello|!");
        assert_eq!(run("  fn a() {|", "olet x;<esc>"), "  fn a() {\n  let x|;");
        assert_eq!(run("  b|", "Oa<esc>"), "  |a\n  b");
    }

    #[test]
    fn delete_change_and_yank_with_motions() {
        assert_eq!(run("one |two three", "dw"), "one |three");
        assert_eq!(run("one |two three", "2dw"), "one| ");
        assert_eq!(run("one |two three", "de"), "one | three");
        assert_eq!(run("one |two three", "d$"), "one| ");
        assert_eq!(run("one two |three", "db"), "one |three");
        assert_eq!(run("one |two three", "cwX<esc>"), "one |X three");
        assert_eq!(run("a = |foo(1);", "dt("), "a = |(1);");
        assert_eq!(run("a = |foo(1);", "df("), "a = |1);");
        assert_eq!(run("one |two", "x"), "one |wo");
        assert_eq!(run("one |two", "3x"), "one| ");
        assert_eq!(run("on|e", "X"), "o|e");
        assert_eq!(run("last |word\nnext", "dw"), "last| \nnext", "dw stops at the line end");
    }

    #[test]
    fn line_operators() {
        assert_eq!(run("a\n|b\nc", "dd"), "a\n|c");
        assert_eq!(run("a\nb\n|c", "dd"), "a\n|b", "the last line takes the newline before it");
        assert_eq!(run("a\n|b\nc\nd", "2dd"), "a\n|d");
        assert_eq!(run("a\n|b\nc\nd", "dj"), "a\n|d");
        assert_eq!(run("  |x\ny", "ccz<esc>"), "  |z\ny", "cc keeps the indent");
        assert_eq!(run("|a\nb", "yyp"), "a\n|a\nb");
        assert_eq!(run("a\n|b", "yyP"), "a\n|b\nb");
        assert_eq!(run("|a\nb", ">>"), "    |a\nb");
        assert_eq!(run("    |a", "<lt><lt>"), "|a");
        assert_eq!(run("|one\n  two\nthree", "2J"), "one| two\nthree");
        assert_eq!(run("|one\n  two\nthree", "3J"), "one two| three");
    }

    #[test]
    fn text_objects() {
        assert_eq!(run("say |hello there", "diw"), "say | there");
        assert_eq!(run("say |hello there", "daw"), "say |there");
        assert_eq!(run("x = \"ab|c\";", "di\""), "x = \"|\";");
        assert_eq!(run("x = \"ab|c\";", "ci\"q<esc>"), "x = \"|q\";");
        assert_eq!(run("x = \"ab|c\";", "da\""), "x =|;", "no blanks after: the ones before");
        assert_eq!(run("f(a, (b|), c)", "di("), "f(a, (|), c)");
        assert_eq!(run("f(a, |(b), c)", "di("), "f(a, (|), c)", "on the opener");
        assert_eq!(run("f(a|b)", "da("), "|f");
    }

    /// Text objects as Vim has them (`:help text-objects`).
    #[test]
    fn word_objects() {
        assert_eq!(run("say| hello", "daw"), "sa|y", "on blanks: the blanks and the word after");
        assert_eq!(run("one |two", "daw"), "on|e", "no blanks after: the ones before");
        assert_eq!(run("  |foo", "daw"), " | ", "but not an indent");
        assert_eq!(run("|a b c", "d3iw"), "| c", "iw counts blanks too");
        assert_eq!(run("|a b c", "d2aw"), "|c");
        assert_eq!(run("a.b |c.d e", "diW"), "a.b | e");
        assert_eq!(run("a.b |c.d e", "daW"), "a.b |e");
        assert_eq!(run("say |hello there", "viwd"), "say | there");
        assert_eq!(run("say |hello there", "vawd"), "say |there");
        assert_eq!(run("|ab cd", "viwiwd"), "|cd", "iw again grows the selection");
        assert_eq!(run("|ab cd", "v2iwd"), "|cd");
    }

    #[test]
    fn sentence_objects() {
        assert_eq!(run("One. |Two three. Four.", "dis"), "One. | Four.");
        assert_eq!(run("One. |Two three. Four.", "das"), "One. |Four.");
        assert_eq!(run("One. |Two.", "das"), "One|.", "the last one takes the blanks before it");
        assert_eq!(run("A b.\nC |d. E.", "dis"), "A b.\n| E.", "across rows");
        assert_eq!(run("|One! (Two.) Three?", "d2as"), "|Three?");
        assert_eq!(run("One. |Two. Three.", "visd"), "One. | Three.");
    }

    #[test]
    fn paragraph_objects() {
        assert_eq!(run("a\n\n|b\nc\n\nd", "dip"), "a\n\n|\nd");
        assert_eq!(run("a\n\n|b\nc\n\nd", "dap"), "a\n\n|d");
        assert_eq!(run("a\n\n|b", "dap"), "|a", "no blanks after: the ones before");
        assert_eq!(run("a\n|\n\nb", "dap"), "|a", "on blanks: them and the paragraph after");
        assert_eq!(run("|a\n\nb\n\nc", "d2ap"), "|c");
        assert_eq!(run("|a\n\nb", "d3ip"), "|", "ip counts blank rows too");
        assert_eq!(run("|a\nb\n\nc", "yipP"), "|a\nb\na\nb\n\nc", "a linewise yank");
        assert_eq!(run("a\n|b\nc\n\nd", "vipd"), "|\nd", "vip selects (no paste)");
        assert_eq!(run("|a\n\nb", "v3ipd"), "|");
        assert_eq!(run("|a\n\nb\n\nc", "vipipd"), "|b\n\nc", "ip again grows the selection");
        assert_eq!(run("|a\n\nb\n\nc", "vapapd"), "|c");
        assert_eq!(run("a\n\nb\n\n|c", "vapapd"), "a\n\n|b", "grows from the cursor: nothing below");
        assert_eq!(run("a\n\nb\n\n|c", "vapoapd"), "|a", "upwards, the cursor at the top");
    }

    #[test]
    fn quote_objects() {
        assert_eq!(run("x = \"ab|c\";", "di\""), "x = \"|\";");
        assert_eq!(run("x \"a|b\" y", "da\""), "x |y", "blanks after");
        assert_eq!(run("x \"a|b\"", "da\""), "|x", "else blanks before");
        assert_eq!(run("x \"a|b\" y", "d2i\""), "x | y", "a count of 2 takes the quotes, not blanks");
        assert_eq!(run("|\"a\" \"b\"", "di\""), "\"|\" \"b\"", "on a quote: pairs from the line start");
        assert_eq!(run("\"a\" \"|b\"", "di\""), "\"a\" \"|\"");
        assert_eq!(run("\"a\" |x \"b\"", "di\""), "\"a\"|\"b\"", "Vim: the quote before the cursor opens");
        assert_eq!(run("|x \"a\"", "di\""), "x \"|\"", "none before: the first after");
        assert_eq!(run("\"a\\\"|b\"", "di\""), "\"|\"", "an escaped quote");
        assert_eq!(run("f('a|b')", "di'"), "f('|')");
        assert_eq!(run("x \"a|b\" y", "vi\"d"), "x \"|\" y");
        assert_eq!(run("x \"|ab\" y", "vi\"i\"d"), "x | y", "i\" again takes the quotes");
        assert_eq!(run("|\"\"", "ci\"z<esc>"), "\"|z\"", "an empty inside");
    }

    #[test]
    fn bracket_objects() {
        assert_eq!(run("{\n  x|\n}", "di{"), "{\n|}", "inside on their own rows: whole rows");
        assert_eq!(run("{\n  x|\n}", "vi{d"), "{\n|}");
        assert_eq!(run("{\n  |x\n}", "ci{z<esc>"), "{\n  |z\n}", "linewise, keeping the indent");
        assert_eq!(run("f(a,\n  |b\n)", "di("), "f|(\n)", "starting after the opener: to the row's end");
        assert_eq!(run("{|}", "ci{z<esc>"), "{|z}");
        assert_eq!(run("{|}", "di{"), "{|}", "nothing inside");
        assert_eq!(run("x {\n  |a\n} y", "va{d"), "x | y");
        assert_eq!(run("f(a(b|))", "d2i("), "f(|)");
        assert_eq!(run("f(a(b|))", "d2a("), "|f");
        assert_eq!(run("f((ab|c))", "vi(d"), "f((|))");
        assert_eq!(run("f((ab|c))", "vi(i(d"), "f(|)", "i( again: the block around");
        assert_eq!(run("f((a|))", "va(a(d"), "|f");
        assert_eq!(run("a[|1]", "di]"), "a[|]");
        assert_eq!(run("<a|b>", "di>"), "<|>");
        assert_eq!(run("  |  {\n    x\n  }", "di{"), "    {\n  |}", "from the indent before a {{");
        assert_eq!(run("|x (y)", "di("), "|x (y)", "not inside a block");
    }

    #[test]
    fn tag_objects() {
        assert_eq!(run("<a><b>x|y</b></a>", "dit"), "<a><b>|</b></a>");
        assert_eq!(run("<a><b>x|y</b></a>", "dat"), "<a>|</a>");
        assert_eq!(run("<a><b>x|y</b></a>", "d2it"), "<a>|</a>");
        assert_eq!(run("<a>|<b>x</b></a>", "dit"), "<a><b>|</b></a>", "on an opening tag");
        assert_eq!(run("<a><b>x</|b></a>", "dit"), "<a><b>|</b></a>", "on a closing tag");
        assert_eq!(run("<p><br>x|</p>", "dit"), "<p>|</p>", "an unclosed tag is skipped");
        assert_eq!(run("<div class=\"c\">|x<img/></div>", "dit"), "<div class=\"c\">|</div>");
        assert_eq!(run("<DIV>|x</div>", "dit"), "<DIV>|</div>", "names ignore case");
        assert_eq!(run("<div>\n  |x\n</div>", "dit"), "<div|>\n</div>", "Vim keeps the rows");
        assert_eq!(run("<div>\n  |x\n</div>", "vitd"), "<div>|</div>");
        assert_eq!(run("<a><b>|xy</b></a>", "vititd"), "<a>|</a>", "it again: the tags too");
        assert_eq!(run("<a><b>|xy</b></a>", "vatatd"), "|", "at again: the element around");
    }

    #[test]
    fn text_objects_in_the_diff_view() {
        let mut vim = Vim::default();
        let buf = Text::new("say hello there");
        vim.cursor = Cursor { row: 0, col: 5 };
        for key in ['v', 'i', 'w'] {
            vim.handle(Key::Char(key), &buf);
        }
        assert_eq!(vim.handle(Key::Char('y'), &buf), Effect::Yank { text: "hello".into(), lines: 1 });
    }

    #[test]
    fn registers_paste_and_replace() {
        assert_eq!(run("|ab", "ylp"), "a|ab");
        assert_eq!(run("|one two", "\"ayiwwviw\"ap"), "one |one", "visual paste from a named register");
        assert_eq!(run("|one two", "dwP"), "one| two");
        assert_eq!(run("|abc", "3rx"), "xx|x");
        assert_eq!(run("|abc", "4rx"), "|abc", "not enough characters");
        assert_eq!(run("|abc", "~~"), "AB|c");
        assert_eq!(run("|one two", "veU"), "|ONE two");
    }

    #[test]
    fn dot_repeats_the_last_change() {
        assert_eq!(run("|a b c", "dw."), "|c");
        assert_eq!(run("|one two three", "cwX<esc>w."), "X |X three");
        assert_eq!(run("|a\nb", "A;<esc>j."), "a;\nb|;");
        assert_eq!(run("|x", "ofoo<esc>."), "x\nfoo\nfo|o");
    }

    #[test]
    fn undo_and_redo() {
        assert_eq!(run("|a b", "dwu"), "|a b");
        assert_eq!(run("|a b", "dwu<c-r>"), "|b");
    }

    #[test]
    fn visual_operators() {
        assert_eq!(run("|hello world", "vld"), "|llo world");
        assert_eq!(run("a\n|b\nc", "Vjd"), "|a");
        assert_eq!(run("|a\nb", "Vj>"), "    |a\n    b");
        assert_eq!(run("|ab cd", "vecX<esc>"), "|X cd");
    }

    #[test]
    fn visual_block() {
        assert_eq!(run("|abc\ndef\nghi", "<c-v>jld"), "|c\nf\nghi");
        assert_eq!(run("|abc\ndef", "<c-v>jlOd"), "|c\nf", "O swaps sides, same block");
        assert_eq!(run("|abc\ndef", "<c-v>jlcX<esc>"), "|Xc\nXf");
        assert_eq!(run("|abc\ndef", "<c-v>jlrx"), "|xxc\nxxf");
        assert_eq!(run("|abc\ndef", "<c-v>jlU"), "|ABc\nDEf");
        assert_eq!(run("|abc\ndef", "<c-v>jIX<esc>"), "|Xabc\nXdef");
        assert_eq!(run("|abc\n\nabc", "l<c-v>jjIX<esc>"), "a|Xbc\n\naXbc", "I skips short lines");
        assert_eq!(run("|ab\nc\nabc", "<c-v>jjlA!<esc>"), "ab|!\nc !\nab!c", "A pads short lines");
        assert_eq!(run("|a\nbcd", "<c-v>j$A;<esc>"), "a|;\nbcd;", "$A appends at each line's end");
        assert_eq!(run("|ab\ncd", "<c-v>jy$p"), "ab|a\ncdc", "a block yank pastes as a block");
        assert_eq!(run("|ab\ncd", "<c-v>jdjp"), "b\nd|a\n c", "past the end: lines added, short lines padded");
        assert_eq!(run("|abc", "vlrx"), "|xxc", "r in characterwise Visual");
    }

    #[test]
    fn substitute() {
        assert_eq!(run("|a a\na a", ":s/a/b/<cr>"), "|b a\na a");
        assert_eq!(run("|a a\na a", ":%s/a/b/g<cr>"), "b b\n|b b");
        assert_eq!(run("|x\nx\nx", ":2,3s/x/y/<cr>"), "x\ny\n|y");
        assert_eq!(run("|x\nx\nx", "Vj:s/x/z/<cr>"), "z\n|z\nx");
    }

    /// Edits that span rows: positions across line breaks (the engine reads only these rows).
    #[test]
    fn edits_across_lines() {
        assert_eq!(run("fn f() |{\n  a\n}", "%"), "fn f() {\n  a\n|}", "% to another row");
        assert_eq!(run("{\n  a\n|}", "%"), "|{\n  a\n}");
        assert_eq!(run("a|b\ncd", "vjd"), "a|d", "a characterwise delete over a line break");
        // (`run` places the cursor without a remembered column, so `j` lands on column 0.)
        assert_eq!(run("a|b\ncd", "vjy$p"), "abb\n|c\ncd", "a multi-line yank pastes after the cursor, the cursor on its last character");
        assert_eq!(run("x {\n  |a\n} y", "ca{z<esc>"), "x |z y");
        assert_eq!(run("|b", "Oa<esc>j."), "a\n|a\nb", "`.` repeats O with its text");
        assert_eq!(run("|one\ntwo", "yjGp"), "one\ntwo\n|one\ntwo");
    }

    #[test]
    fn motions_f_t_and_percent() {
        assert_eq!(run("|a,b,c", "f,"), "a|,b,c");
        assert_eq!(run("|a,b,c", "f,;"), "a,b|,c");
        assert_eq!(run("|a,b,c", "t,"), "|a,b,c", "t stops before; already there");
        assert_eq!(run("|ab,c", "t,"), "a|b,c");
        assert_eq!(run("|f(a(b))", "%"), "f(a(b)|)");
        assert_eq!(run("f(a(b)|)", "%"), "f|(a(b))");
    }

    #[test]
    fn language_server_keys() {
        let mut vim = Vim::editable();
        let buf = Text::new("fn main() {}");
        assert_eq!(vim.handle(Key::Char('g'), &buf), Effect::None);
        assert_eq!(vim.handle(Key::Char('d'), &buf), Effect::GoToDefinition);
        assert_eq!(vim.handle(Key::Char('K'), &buf), Effect::Hover);
        assert_eq!(vim.handle(Key::Char('g'), &buf), Effect::None);
        assert_eq!(vim.handle(Key::Char('r'), &buf), Effect::None, "gr waits for a third key");
        assert_eq!(vim.handle(Key::Char('n'), &buf), Effect::Rename);
        for key in ['g', 'r'] {
            vim.handle(Key::Char(key), &buf);
        }
        assert_eq!(vim.handle(Key::Char('a'), &buf), Effect::CodeActions);
        // In Visual mode too (code actions for the selection), and the mode stays.
        vim.handle(Key::Char('v'), &buf);
        for key in ['l', 'g', 'r'] {
            vim.handle(Key::Char(key), &buf);
        }
        assert_eq!(vim.handle(Key::Char('a'), &buf), Effect::CodeActions);
        assert!(matches!(vim.mode, Mode::Visual(_)));
        // `gr` then anything else does nothing.
        vim.handle(Key::Escape, &buf);
        for key in ['g', 'r'] {
            vim.handle(Key::Char(key), &buf);
        }
        assert_eq!(vim.handle(Key::Char('x'), &buf), Effect::None);
        assert_eq!(buf.string(), "fn main() {}", "gr x didn't delete");
        let mut read_only = Vim::default();
        read_only.handle(Key::Char('g'), &buf);
        assert_eq!(read_only.handle(Key::Char('d'), &buf), Effect::None, "not in the diff view");
    }

    #[test]
    fn substitute_commands_parse() {
        assert_eq!(
            parse_command("%s/foo/bar/g"),
            Command::Substitute { lines: SubstituteRange::All, from: "foo".into(), to: "bar".into(), global: true }
        );
        assert_eq!(parse_command("w"), Command::Write);
        assert_eq!(parse_command("x"), Command::WriteQuit);
        assert_eq!(parse_command("e src/main.rs"), Command::EditFile("src/main.rs".into()));
    }
}
