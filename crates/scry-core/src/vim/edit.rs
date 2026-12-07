//! Editing for [`Vim::editable`] engines (spec: section 2, vim mode in file tabs).
//!
//! Every change is computed on the whole text (lines joined with `\n`) and returned as a single
//! [`Effect::Edit`] (one undo step in the editor) or [`Effect::Insert`]. Typing in Insert mode
//! happens in the editor; [`Vim::leave_insert`] reads back what was typed so `.` can repeat it.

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
    /// Where Insert mode started (byte offset), to read back the typed text.
    insert_start: usize,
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

/// The whole text, lines joined with `\n`.
pub(super) fn joined(buf: &impl Buffer) -> String {
    (0..buf.line_count()).map(|r| text(buf, r)).collect::<Vec<_>>().join("\n")
}

/// Byte offset of a position in the joined text.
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

/// Start offset of each line, plus the text's length at the end.
/// Rows `first..=last` replaced by `lines` (more lines than rows add lines after `last`).
fn rows_edit(buf: &impl Buffer, first: usize, last: usize, lines: Vec<String>) -> (Range<usize>, String) {
    let start = offset(buf, Cursor { row: first, col: 0 });
    let end = offset(buf, Cursor { row: last, col: text(buf, last).len() });
    (start..end, lines.join("\n"))
}

fn line_starts(text: &str) -> Vec<usize> {
    let mut starts = vec![0];
    starts.extend(text.match_indices('\n').map(|(i, _)| i + 1));
    starts
}

fn first_non_blank(line: &str) -> usize {
    line.find(|c: char| !c.is_whitespace()).unwrap_or(0)
}

fn indent_of(line: &str) -> &str {
    &line[..line.len() - line.trim_start().len()]
}

/// Offset of the last character before `end` (where the Normal-mode cursor sits after an edit).
fn last_char_before(text: &str, start: usize, end: usize) -> usize {
    if end <= start { start } else { text[..end].char_indices().next_back().map_or(start, |(i, _)| i.max(start)) }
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
        let start = offset(buf, Cursor { row, col: 0 });
        match how {
            'i' => Effect::Insert { edit: None, cursor: offset(buf, self.cursor) },
            'a' => {
                let col = if line.is_empty() { 0 } else { next_char(line, self.cursor.col) };
                Effect::Insert { edit: None, cursor: start + col }
            }
            'I' => Effect::Insert { edit: None, cursor: start + first_non_blank(line) },
            'A' => Effect::Insert { edit: None, cursor: start + line.len() },
            'o' => {
                let at = start + line.len();
                let insert = format!("\n{}", indent_of(line));
                let cursor = at + insert.len();
                Effect::Insert { edit: Some((at..at, insert)), cursor }
            }
            _ => {
                // 'O'
                let indent = indent_of(line).to_string();
                let cursor = start + indent.len();
                Effect::Insert { edit: Some((start..start, format!("{indent}\n"))), cursor }
            }
        }
    }

    /// Esc in Insert mode. `caret` is the editor's cursor offset; what was typed since Insert
    /// mode began is kept for `.`. The cursor steps back onto the last typed character.
    pub fn leave_insert(&mut self, buf: &impl Buffer, caret: usize) -> Effect {
        if self.mode != Mode::Insert {
            return Effect::None;
        }
        self.mode = Mode::Normal;
        let text = joined(buf);
        let caret = caret.min(text.len());
        let start = self.edit.insert_start.min(text.len());
        let typed = (caret >= start && text.is_char_boundary(start) && text.is_char_boundary(caret))
            .then(|| text[start..caret].to_string());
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
            self.cursor = cursor_at(&text, start);
            self.clamp(buf);
            self.want_col = self.char_col(buf);
            let (range, text) = rows_edit(buf, first, last, lines);
            return Effect::Edit { range, text, cursor: start };
        }
        let mut cursor = cursor_at(&text, caret);
        if cursor.col > 0 {
            cursor.col = prev_char(&text[caret - cursor.col..], cursor.col);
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
        let base = offset(buf, Cursor { row: block.top, col: 0 });
        let chars = line.chars().count();
        match col {
            Some(col) if chars < col && append => {
                let at = base + line.len();
                let pad = " ".repeat(col - chars);
                Effect::Insert { cursor: at + pad.len(), edit: Some((at..at, pad)) }
            }
            Some(col) => Effect::Insert { edit: None, cursor: base + byte_of_char(line, col) },
            None => Effect::Insert { edit: None, cursor: base + line.len() },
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
        let (range, new, first) = self.map_block(buf, &block, |_, _| String::new());
        let col = byte_of_char(&first, block.left);
        if op == 'c' {
            self.edit.block_insert = Some(BlockInsert { rows, col: Some(block.left) });
            return Effect::Insert { cursor: range.start + col, edit: Some((range, new)) };
        }
        Effect::Edit { cursor: range.start + clamp_col(&first, col), range, text: new }
    }

    /// Replaces each row's part of the block with `f(index, part)`: the edit, and the new first row.
    fn map_block(&self, buf: &impl Buffer, block: &Block, f: impl Fn(usize, &str) -> String) -> (Range<usize>, String, String) {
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
        let (range, text) = rows_edit(buf, block.top, block.bottom, lines);
        (range, text, first)
    }

    /// `r` in Visual mode: every selected character becomes `c`.
    fn visual_replace(&mut self, buf: &impl Buffer, c: char) -> Effect {
        let Mode::Visual(kind) = self.mode else { return Effect::None };
        if kind == Visual::Block {
            let block = self.block(buf);
            self.mode = Mode::Normal;
            let (range, text, first) = self.map_block(buf, &block, |_, part| c.to_string().repeat(part.chars().count()));
            let cursor = range.start + clamp_col(&first, byte_of_char(&first, block.left));
            return Effect::Edit { range, text, cursor };
        }
        let range = self.visual_range(kind, buf);
        self.mode = Mode::Normal;
        let all = joined(buf);
        let text: String = all[range.clone()].chars().map(|ch| if ch == '\n' { ch } else { c }).collect();
        Effect::Edit { cursor: range.start, range, text }
    }

    /// A characterwise or linewise selection as a byte range of the joined text.
    fn visual_range(&self, kind: Visual, buf: &impl Buffer) -> Range<usize> {
        let (start, end) = ordered(self.anchor, self.cursor);
        if kind == Visual::Line {
            let all = joined(buf);
            let starts = line_starts(&all);
            starts[start.row]..starts.get(end.row + 1).map_or(all.len(), |s| s - 1)
        } else {
            offset(buf, start)..offset(buf, Cursor { row: end.row, col: next_char(text(buf, end.row), end.col) })
        }
    }

    // MARK: Operators

    fn operator_key(&mut self, op: char, key: Key, buf: &impl Buffer) -> Effect {
        if let Some(prefix) = self.edit.motion_prefix.take() {
            let total = self.edit.op_count * self.count.take().unwrap_or(1).max(1);
            return match (prefix, key) {
                ('i' | 'a', Key::Char(object)) => match self.text_object(buf, prefix == 'i', object) {
                    Some(range) => self.apply_operator(op, range, buf),
                    None => self.cancel_operator(),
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
        let mut end_offset = offset(buf, end);
        if kind == MotionKind::Inclusive {
            end_offset = offset(buf, Cursor { row: end.row, col: next_char(text(buf, end.row), end.col) });
        }
        let start_offset = offset(buf, start);
        if end_offset <= start_offset && op != 'c' {
            return self.cancel_operator();
        }
        self.apply_operator(op, start_offset..end_offset, buf)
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
        let end = offset(buf, Cursor { row: end.row, col: next_char(text(buf, end.row), end.col) });
        self.apply_operator(op, offset(buf, start)..end, buf)
    }

    /// An operator on whole lines `rows` (inclusive).
    fn apply_lines(&mut self, op: char, rows: (usize, usize), buf: &impl Buffer) -> Effect {
        self.edit.operator = None;
        let all = joined(buf);
        let starts = line_starts(&all);
        let (a, b) = rows;
        let line_end = |row: usize| starts.get(row + 1).map_or(all.len(), |s| s - 1);
        let mut yanked = all[starts[a]..line_end(b)].to_string();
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
                // Take the newline after the lines, or before them at the end of the text.
                let range = if b + 1 < starts.len() {
                    starts[a]..starts[b + 1]
                } else if a > 0 {
                    starts[a] - 1..all.len()
                } else {
                    0..all.len()
                };
                let mut new = all.clone();
                new.replace_range(range.clone(), "");
                let row = a.min(new.matches('\n').count());
                let row_start = line_starts(&new)[row];
                let row_text = new[row_start..].split('\n').next().unwrap_or("");
                Effect::Edit { cursor: row_start + first_non_blank(row_text), range, text: String::new() }
            }
            'c' => {
                self.store(yanked, true);
                let indent = indent_of(&all[starts[a]..line_end(a)]).to_string();
                let range = starts[a]..line_end(b);
                let cursor = starts[a] + indent.len();
                Effect::Insert { edit: Some((range, indent)), cursor }
            }
            '>' | '<' => {
                let lines: Vec<String> = all[starts[a]..line_end(b)]
                    .split('\n')
                    .map(|line| {
                        if op == '>' {
                            if line.is_empty() { String::new() } else { format!("    {line}") }
                        } else {
                            let strip = line.len() - line.trim_start_matches(' ').len();
                            let strip = if line.starts_with('\t') { 1 } else { strip.min(4) };
                            line[strip..].to_string()
                        }
                    })
                    .collect();
                let text = lines.join("\n");
                let cursor = starts[a] + first_non_blank(&lines[0]);
                Effect::Edit { range: starts[a]..line_end(b), text, cursor }
            }
            _ => Effect::None,
        }
    }

    /// A characterwise operator on byte `range` of the joined text.
    fn apply_operator(&mut self, op: char, range: Range<usize>, buf: &impl Buffer) -> Effect {
        self.edit.operator = None;
        let all = joined(buf);
        let taken = all[range.clone()].to_string();
        match op {
            'y' => {
                let lines = taken.matches('\n').count() + 1;
                self.store(taken.clone(), false);
                self.cursor = cursor_at(&all, range.start);
                self.want_col = self.char_col(buf);
                Effect::Yank { text: taken, lines }
            }
            'd' => {
                self.store(taken, false);
                let mut new = all.clone();
                new.replace_range(range.clone(), "");
                // Stay on a character: deleting to the end of a line moves back one.
                let at = cursor_at(&new, range.start);
                let line = new[range.start - at.col..].split('\n').next().unwrap_or("");
                let cursor = range.start - at.col + clamp_col(line, at.col);
                Effect::Edit { range, text: String::new(), cursor }
            }
            'c' => {
                self.store(taken, false);
                let cursor = range.start;
                Effect::Insert { edit: Some((range, String::new())), cursor }
            }
            '>' | '<' => {
                let rows = (cursor_at(&all, range.start).row, cursor_at(&all, range.end.max(range.start)).row);
                self.apply_lines(op, rows, buf)
            }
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

    // MARK: Text objects

    /// `iw aw`, quotes `" ' \``, brackets `( ) b [ ] { } B < >`: a byte range of the joined text.
    fn text_object(&self, buf: &impl Buffer, inner: bool, object: char) -> Option<Range<usize>> {
        let all = joined(buf);
        let at = offset(buf, self.cursor);
        match object {
            'w' | 'W' => {
                let row_start = at - self.cursor.col;
                let line = text(buf, self.cursor.row);
                let col = self.cursor.col.min(line.len().saturating_sub(1));
                let class = line[col..].chars().next().map_or(Class::Space, class_of);
                let same = |c: char| class_of(c) == class;
                let start = line[..col].char_indices().rev().take_while(|(_, c)| same(*c)).last().map_or(col, |(i, _)| i);
                let mut end = line[col..].char_indices().find(|(_, c)| !same(*c)).map_or(line.len(), |(i, _)| col + i);
                let mut start = start;
                if !inner {
                    // The word plus the blanks after it (or before it, at the end of a line).
                    let after = line[end..].len() - line[end..].trim_start().len();
                    if after > 0 && class != Class::Space {
                        end += after;
                    } else {
                        let before = line[..start].len() - line[..start].trim_end().len();
                        start -= before;
                    }
                }
                Some(row_start + start..row_start + end)
            }
            '"' | '\'' | '`' => {
                let row_start = at - self.cursor.col;
                let line = text(buf, self.cursor.row);
                let quotes: Vec<usize> = line.match_indices(object).map(|(i, _)| i).collect();
                let col = self.cursor.col;
                // The pair around the cursor, else the first pair after it.
                let pair = quotes.chunks(2).find(|p| p.len() == 2 && p[0] <= col && col <= p[1]).or_else(|| {
                    quotes.windows(2).find(|p| p[0] <= col && col <= p[1]).or_else(|| quotes.chunks(2).find(|p| p.len() == 2 && p[0] > col))
                })?;
                let (open, close) = (pair[0], pair[1]);
                Some(if inner { row_start + open + 1..row_start + close } else { row_start + open..row_start + close + 1 })
            }
            _ => {
                let (open, close) = match object {
                    '(' | ')' | 'b' => ('(', ')'),
                    '[' | ']' => ('[', ']'),
                    '{' | '}' | 'B' => ('{', '}'),
                    '<' | '>' => ('<', '>'),
                    _ => return None,
                };
                // Search back for the unmatched opener, then forward for its closer.
                let mut depth = 0i32;
                let mut start = None;
                let on_open = all[at..].starts_with(open);
                let back_from = if on_open { at + 1 } else { at };
                for (i, c) in all[..back_from].char_indices().rev() {
                    if c == close && i != at {
                        depth += 1;
                    } else if c == open {
                        if depth == 0 {
                            start = Some(i);
                            break;
                        }
                        depth -= 1;
                    }
                }
                let start = start?;
                let mut depth = 0i32;
                let mut end = None;
                for (i, c) in all[start + 1..].char_indices() {
                    if c == open {
                        depth += 1;
                    } else if c == close {
                        if depth == 0 {
                            end = Some(start + 1 + i);
                            break;
                        }
                        depth -= 1;
                    }
                }
                let end = end?;
                Some(if inner { start + 1..end } else { start..end + 1 })
            }
        }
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
            let (range, text, first) = self.map_block(buf, &block, |i, _| if each_row || i == 0 { pasted.clone() } else { String::new() });
            self.edit.registers.insert('"', Register { text: replaced, linewise: false, block: true });
            let cursor = range.start + clamp_col(&first, byte_of_char(&first, block.left));
            return Effect::Edit { range, text, cursor };
        }
        if let Mode::Visual(kind) = self.mode {
            let linewise = kind == Visual::Line;
            let range = self.visual_range(kind, buf);
            self.mode = Mode::Normal;
            let all = joined(buf);
            let replaced = all[range.clone()].to_string();
            let text = register.text.trim_end_matches(if linewise && register.linewise { "\n" } else { "" }).to_string();
            self.edit.registers.insert('"', Register { text: replaced, linewise, block: false });
            let cursor = range.start;
            return Effect::Edit { range, text, cursor };
        }
        if register.block {
            return self.paste_block(register, before, count, buf);
        }
        let content = register.text.repeat(count);
        let all = joined(buf);
        let row_start = offset(buf, Cursor { row: self.cursor.row, col: 0 });
        let line = text(buf, self.cursor.row);
        if register.linewise {
            let body = content.strip_suffix('\n').unwrap_or(&content);
            let (at, text, first) = if before {
                (row_start, format!("{body}\n"), row_start)
            } else {
                let at = row_start + line.len();
                (at, format!("\n{body}"), at + 1)
            };
            let cursor = first + first_non_blank(body);
            let _ = all;
            Effect::Edit { range: at..at, text, cursor }
        } else {
            let at = if before || line.is_empty() { offset(buf, self.cursor) } else { row_start + next_char(line, self.cursor.col) };
            let end = at + content.len();
            let mut new = all.clone();
            new.insert_str(at, &content);
            let cursor = last_char_before(&new, at, end);
            Effect::Edit { range: at..at, text: content, cursor }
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
        let cursor_col = byte_of_char(&lines[0], col);
        let (range, text) = rows_edit(buf, top, (top + pieces.len() - 1).min(last), lines);
        Effect::Edit { cursor: range.start + cursor_col, range, text }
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
        let base = offset(buf, Cursor { row: self.cursor.row, col: 0 });
        let text = c.to_string().repeat(count);
        let cursor = base + start + text.len() - c.len_utf8();
        Effect::Edit { range: base + start..base + end, text, cursor }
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
        let start = offset(buf, Cursor { row, col: 0 });
        let end = offset(buf, Cursor { row: last, col: text(buf, last).len() });
        Effect::Edit { range: start..end, text: joined_line, cursor: start + cursor_col }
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
        let base = offset(buf, Cursor { row: self.cursor.row, col: 0 });
        let text = change_case(&line[start..end], CaseChange::Toggle);
        let cursor = base + clamp_col(line, end);
        Effect::Edit { range: base + start..base + end, text, cursor }
    }

    fn visual_case(&mut self, buf: &impl Buffer, change: CaseChange) -> Effect {
        let Mode::Visual(kind) = self.mode else { return Effect::None };
        if kind == Visual::Block {
            let block = self.block(buf);
            self.mode = Mode::Normal;
            let (range, text, first) = self.map_block(buf, &block, |_, part| change_case(part, change));
            let cursor = range.start + clamp_col(&first, byte_of_char(&first, block.left));
            return Effect::Edit { range, text, cursor };
        }
        let range = self.visual_range(kind, buf);
        self.mode = Mode::Normal;
        let all = joined(buf);
        let text = change_case(&all[range.clone()], change);
        let cursor = range.start;
        Effect::Edit { range, text, cursor }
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
                let (range, text) = match edit {
                    // The typed text goes where the cursor was, inside the pre-edit's text.
                    Some((range, pre)) => {
                        let at = cursor.saturating_sub(range.start).min(pre.len());
                        (range, format!("{}{}{}", &pre[..at], typed, &pre[at..]))
                    }
                    None => (cursor..cursor, typed.clone()),
                };
                let typed_end = cursor + typed.len();
                let mut preview = joined(buf);
                preview.replace_range(range.clone(), &text);
                let cursor = last_char_before(&preview, cursor, typed_end);
                Effect::Edit { range, text, cursor }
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
        let start = offset(buf, Cursor { row: a, col: 0 });
        let end = offset(buf, Cursor { row: b, col: text(buf, b).len() });
        let row_line = &new_lines[row - a];
        let row_start = start + new_lines[..row - a].iter().map(|l| l.len() + 1).sum::<usize>();
        let cursor = row_start + first_non_blank(row_line);
        Some(Effect::Edit { range: start..end, text: new_lines.join("\n"), cursor })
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
                        if let Effect::Edit { range, text, cursor } = vim.leave_insert(&buf, caret) {
                            let mut s = buf.string();
                            s.replace_range(range, &text);
                            buf = Text::new(&s);
                            vim.cursor = cursor_at(&s, cursor);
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
                Effect::Edit { range, text, cursor } => {
                    undo.push(buf.string());
                    redo.clear();
                    let mut s = buf.string();
                    s.replace_range(range, &text);
                    buf = Text::new(&s);
                    vim.cursor = cursor_at(&s, cursor);
                }
                Effect::Insert { edit, cursor } => {
                    undo.push(buf.string());
                    if let Some((range, text)) = edit {
                        let mut s = buf.string();
                        s.replace_range(range, &text);
                        buf = Text::new(&s);
                    }
                    caret = cursor;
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
        assert_eq!(run("x = \"ab|c\";", "da\""), "x = |;");
        assert_eq!(run("f(a, (b|), c)", "di("), "f(a, (|), c)");
        assert_eq!(run("f(a, |(b), c)", "di("), "f(a, (|), c)", "on the opener");
        assert_eq!(run("{\n  x|\n}", "di{"), "{|}");
        assert_eq!(run("f(a|b)", "da("), "|f");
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
