//! Text objects (spec 10.3): `iw aw iW aW`, `is as`, `ip ap`, quotes `" ' \``, brackets
//! `( ) b [ ] { } B < >` and tags `it at`, with counts, after an operator and in Visual mode.
//!
//! They follow Vim's `textobject.c`: which pair of quotes, how far brackets reach on their own
//! lines, the blanks `aw`/`a"`/`ap` take, growing a Visual selection on a repeat, and the
//! adjustment an operator makes to a range that ends at a line's start (`:help exclusive-linewise`).
//! Each one reads only the rows around the cursor.

use super::edit::{col_in, first_non_blank, row_end};
use super::*;

/// A text object: from `start` to just before `end`, or the whole rows `start.row..=end.row`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct TextObject {
    pub start: Cursor,
    pub end: Cursor,
    pub linewise: bool,
    /// In Visual mode: the cursor goes to the start (a paragraph selection grown upwards).
    pub reversed: bool,
}

impl TextObject {
    fn chars(start: Cursor, end: Cursor) -> Self {
        Self { start, end, linewise: false, reversed: false }
    }

    fn rows(first: usize, last: usize) -> Self {
        Self { start: Cursor { row: first, col: 0 }, end: Cursor { row: last, col: 0 }, linewise: true, reversed: false }
    }
}

/// The Visual selection an object starts from: its ends in order, the second exclusive.
#[derive(Debug, Clone, Copy)]
struct Selected {
    start: Cursor,
    end: Cursor,
    /// More than the character under the cursor is selected.
    wide: bool,
}

fn at(row: usize, col: usize) -> Cursor {
    Cursor { row, col }
}

fn blank(buf: &impl Buffer, row: usize) -> bool {
    text(buf, row).trim().is_empty()
}

/// `col` is in the line's indent (only blanks before it, and on it).
fn in_indent(line: &str, col: usize) -> bool {
    line[..col].trim().is_empty() && line[col..].starts_with(char::is_whitespace)
}

/// Vim's adjustment of an operator's exclusive range that ends in column 0 of a later row: it ends
/// at the previous row's end instead, and becomes linewise when it starts in an indent.
fn exclusive_adjust(buf: &impl Buffer, start: Cursor, end: Cursor) -> TextObject {
    if end.col == 0 && end.row > start.row {
        if text(buf, start.row)[..col_in(text(buf, start.row), start.col)].trim().is_empty() {
            return TextObject::rows(start.row, end.row - 1);
        }
        return TextObject::chars(start, row_end(buf, end.row - 1));
    }
    TextObject::chars(start, end)
}

// MARK: Words

fn word_class(c: char, big: bool) -> Class {
    match class_of(c) {
        Class::Punct if big => Class::Word,
        class => class,
    }
}

/// The class at `col` (a line's end is blank).
fn class_in(line: &str, col: usize, big: bool) -> Class {
    line[col.min(line.len())..].chars().next().map_or(Class::Space, |c| word_class(c, big))
}

/// The end (exclusive) of the run of `col`'s class.
fn run_end(line: &str, col: usize, big: bool) -> usize {
    let class = class_in(line, col, big);
    line[col..].char_indices().find(|(_, c)| word_class(*c, big) != class).map_or(line.len(), |(i, _)| col + i)
}

/// The start of the run of `col`'s class.
fn run_start(line: &str, col: usize, big: bool) -> usize {
    let class = class_in(line, col, big);
    line[..col].char_indices().rev().take_while(|(_, c)| word_class(*c, big) == class).last().map_or(col, |(i, _)| i)
}

/// From blanks at `p`: the end of the word after them, on a later row if need be (stopping at an
/// empty row, like Vim's `end_word`).
fn next_word_end(buf: &impl Buffer, mut p: Cursor, big: bool) -> Option<Cursor> {
    loop {
        let line = text(buf, p.row);
        if p.col >= line.len() {
            if p.row + 1 >= buf.line_count() {
                return None;
            }
            p = at(p.row + 1, 0);
            if text(buf, p.row).is_empty() {
                return Some(p);
            }
        } else if class_in(line, p.col, big) == Class::Space {
            p.col = run_end(line, p.col, big);
        } else {
            return Some(at(p.row, run_end(line, p.col, big)));
        }
    }
}

/// One more word unit from `p` (a count, or a Visual selection growing): `iw` takes the next run
/// of blanks or of a word, `aw` a word with the blanks after it, or blanks with the word after them.
fn word_unit(buf: &impl Buffer, mut p: Cursor, inner: bool, big: bool) -> Option<Cursor> {
    if p.col >= text(buf, p.row).len() {
        if p.row + 1 >= buf.line_count() {
            return None;
        }
        p = at(p.row + 1, 0);
    }
    let line = text(buf, p.row);
    let end = run_end(line, p.col, big);
    if inner {
        return Some(at(p.row, end));
    }
    if class_in(line, p.col, big) == Class::Space {
        return Some(next_word_end(buf, p, big).unwrap_or(at(p.row, end)));
    }
    let blanks = if class_in(line, end, big) == Class::Space && end < line.len() { run_end(line, end, big) } else { end };
    Some(at(p.row, blanks))
}

fn word(buf: &impl Buffer, cursor: Cursor, inner: bool, big: bool, count: usize, sel: Option<Selected>) -> Option<TextObject> {
    // A selection grows from its end, by `count` units.
    if let Some(sel) = sel.filter(|s| s.wide) {
        let mut end = sel.end;
        for _ in 0..count {
            end = word_unit(buf, end, inner, big)?;
        }
        return Some(TextObject::chars(sel.start, end));
    }
    let row = cursor.row;
    let line = text(buf, row);
    if line.is_empty() {
        return None;
    }
    let col = clamp_col(line, cursor.col);
    let mut start = run_start(line, col, big);
    let first = run_end(line, col, big);
    let mut end = if inner {
        at(row, first)
    } else if class_in(line, col, big) == Class::Space {
        // The blanks and the word after them.
        next_word_end(buf, at(row, first), big).unwrap_or(at(row, first))
    } else if class_in(line, first, big) == Class::Space && first < line.len() {
        // The word and the blanks after it.
        at(row, run_end(line, first, big))
    } else {
        // No blanks after it: the ones before it, but not an indent.
        if start > 0 {
            let before = prev_char(line, start);
            let blanks = run_start(line, before, big);
            if class_in(line, before, big) == Class::Space && blanks > 0 {
                start = blanks;
            }
        }
        at(row, first)
    };
    for _ in 1..count {
        end = word_unit(buf, end, inner, big)?;
    }
    Some(TextObject::chars(at(row, start), end))
}

// MARK: Sentences

/// The paragraph around `row` as one string (rows joined with `\n`), with each row's offset.
struct Flat {
    text: String,
    first: usize,
    starts: Vec<usize>,
}

impl Flat {
    fn new(buf: &impl Buffer, row: usize) -> Self {
        let (mut first, mut last) = (row, row);
        while first > 0 && !blank(buf, first - 1) {
            first -= 1;
        }
        while last + 1 < buf.line_count() && !blank(buf, last + 1) {
            last += 1;
        }
        let mut text = String::new();
        let mut starts = Vec::new();
        for r in first..=last {
            if r > first {
                text.push('\n');
            }
            starts.push(text.len());
            text.push_str(super::text(buf, r));
        }
        Self { text, first, starts }
    }

    fn offset(&self, p: Cursor) -> usize {
        let start = self.starts[p.row - self.first];
        let end = self.starts.get(p.row - self.first + 1).map_or(self.text.len(), |s| s - 1);
        (start + p.col).min(end)
    }

    fn cursor(&self, offset: usize) -> Cursor {
        let i = self.starts.partition_point(|&s| s <= offset) - 1;
        at(self.first + i, offset - self.starts[i])
    }
}

/// The end (exclusive) of the sentence starting at `i`: after `.`, `!` or `?` and any closing
/// `)`, `]`, `"` or `'`, when a blank or the paragraph's end follows (`:help sentence`).
fn sentence_end(s: &str, i: usize) -> usize {
    let bytes = s.as_bytes();
    for (k, c) in s[i..].char_indices() {
        if matches!(c, '.' | '!' | '?') {
            let mut m = i + k + 1;
            while m < s.len() && matches!(bytes[m], b')' | b']' | b'"' | b'\'') {
                m += 1;
            }
            if m >= s.len() || matches!(bytes[m], b' ' | b'\t' | b'\n') {
                return m;
            }
        }
    }
    i + s[i..].trim_end().len()
}

/// The paragraph cut into sentences and the blanks between them: `(start, end, blank)`.
fn sentences(s: &str) -> Vec<(usize, usize, bool)> {
    let mut out = Vec::new();
    let mut i = 0;
    while i < s.len() {
        let rest = &s[i..];
        let blanks = rest.len() - rest.trim_start().len();
        let end = if blanks > 0 { i + blanks } else { sentence_end(s, i).max(i + 1) };
        out.push((i, end, blanks > 0));
        i = end;
    }
    out
}

fn sentence(buf: &impl Buffer, cursor: Cursor, inner: bool, count: usize, sel: Option<Selected>) -> Option<TextObject> {
    let sel = sel.filter(|s| s.wide);
    // A selection grows from just after its end.
    let from = sel.map_or(cursor, |s| s.end);
    if blank(buf, from.row) {
        return None;
    }
    let flat = Flat::new(buf, from.row);
    let parts = sentences(&flat.text);
    let offset = flat.offset(from);
    let i = parts.iter().position(|&(_, end, _)| offset < end).unwrap_or(parts.len() - 1);
    let on_blanks = parts[i].2;
    // `is` counts sentences and the blanks between them; `as` a sentence with its blanks.
    let units = if inner { count } else { 2 * count - usize::from(!on_blanks) };
    let last = i + units - 1;
    if last >= parts.len() {
        return None;
    }
    let mut start = parts[i].0;
    let mut end = parts[last].1;
    if !inner && !on_blanks {
        match parts.get(last + 1) {
            Some(&(_, after, true)) => end = after,
            // No blanks after the sentence: the ones before it, not an indent.
            _ if i > 0 && parts[i - 1].2 && parts[i - 1].0 > 0 => start = parts[i - 1].0,
            _ => {}
        }
    }
    let start = sel.map_or(flat.cursor(start), |s| s.start);
    Some(TextObject::chars(start, flat.cursor(end)))
}

// MARK: Paragraphs

/// A Visual paragraph selection grown by `count` units from the cursor, away from the anchor.
fn extend_paragraphs(buf: &impl Buffer, cursor: Cursor, anchor: Cursor, inner: bool, count: usize) -> Option<TextObject> {
    let last = buf.line_count() - 1;
    let white = |row: usize| blank(buf, row);
    let up = cursor.row < anchor.row;
    let bound = if up { 0 } else { last };
    let step = |r: usize| if up { r - 1 } else { r + 1 };
    let mut row = cursor.row;
    for _ in 0..count {
        if row == bound {
            return None;
        }
        let mut previous = None;
        for _ in 0..2 {
            row = step(row);
            let is_white = white(row);
            if previous == Some(is_white) {
                row = if up { row + 1 } else { row - 1 };
                break;
            }
            while row != bound && white(step(row)) == is_white {
                row = step(row);
            }
            if inner || row == bound {
                break;
            }
            previous = Some(is_white);
        }
    }
    let (first, end) = if up { (row, anchor.row) } else { (anchor.row, row) };
    Some(TextObject { reversed: up, ..TextObject::rows(first, end) })
}

/// `ip` / `ap`, Vim's `current_par`: a run of non-blank rows or of blank rows. `ip` counts both
/// kinds; `ap` takes a paragraph with the blank rows after it (or, at the end, before it).
fn paragraph(buf: &impl Buffer, cursor: Cursor, visual: Option<(Cursor, bool)>, inner: bool, count: usize) -> Option<TextObject> {
    let white = |row: usize| blank(buf, row);
    // A Visual selection over several rows grows from the cursor.
    if let Some((anchor, _)) = visual.filter(|(a, _)| a.row != cursor.row) {
        return extend_paragraphs(buf, cursor, anchor, inner, count);
    }
    let last = buf.line_count() - 1;
    let mut start = cursor.row;
    let white_in_front = white(start);
    while start > 0 && white(start - 1) == white_in_front {
        start -= 1;
    }
    // The last row taken so far: the blank rows the cursor is on, or none (the row before).
    let mut end = start as isize - 1;
    while ((end + 1) as usize) <= last && white((end + 1) as usize) {
        end += 1;
    }
    let mut i = if inner && white_in_front { count - 1 } else { count };
    while i > 0 {
        i -= 1;
        if end == last as isize {
            return None;
        }
        let do_white = inner && white((end + 1) as usize);
        if !inner || !do_white {
            end += 1;
            while (end as usize) < last && !white(end as usize + 1) {
                end += 1;
            }
        }
        if i == 0 && white_in_front && !inner {
            break;
        }
        if !inner || do_white {
            while (end as usize) < last && white(end as usize + 1) {
                end += 1;
            }
        }
    }
    let end = end as usize;
    // `Vip` on a block's first row (`vipip`): the selection grows instead.
    if let Some((anchor, true)) = visual
        && start == cursor.row
    {
        return extend_paragraphs(buf, cursor, anchor, inner, count);
    }
    if !inner && !white_in_front && !white(end) {
        while start > 0 && white(start - 1) {
            start -= 1;
        }
    }
    Some(TextObject::rows(start, end))
}

// MARK: Quotes

/// The first `quote` at or after `from`; with `escape`, a `\` hides the character after it.
fn next_quote(line: &str, from: usize, quote: char, escape: bool) -> Option<usize> {
    let mut chars = line.get(from..)?.char_indices();
    while let Some((i, c)) = chars.next() {
        if escape && c == '\\' {
            chars.next()?;
        } else if c == quote {
            return Some(from + i);
        }
    }
    None
}

/// The last unescaped `quote` before `col`.
fn prev_quote(line: &str, col: usize, quote: char) -> Option<usize> {
    let bytes = line.as_bytes();
    let mut i = col.min(line.len());
    while i > 0 {
        i = prev_char(line, i);
        let escapes = bytes[..i].iter().rev().take_while(|&&b| b == b'\\').count();
        if escapes % 2 == 1 {
            i -= escapes;
        } else if line[i..].starts_with(quote) {
            return Some(i);
        }
    }
    None
}

/// Vim's `current_quote`, on the cursor's row. On a quote, quotes pair up from the line's start;
/// elsewhere the quote before the cursor opens (else the first after it). A count of 2 (or `i"`
/// again on a selected inside) takes the quotes too.
fn quote(buf: &impl Buffer, cursor: Cursor, inner: bool, quote: char, count: usize, sel: Option<Selected>) -> Option<TextObject> {
    let row = cursor.row;
    let line = text(buf, row);
    let wide = sel.filter(|s| s.wide);
    if wide.is_some_and(|s| s.start.row != s.end.row || s.end.row != row) {
        return None;
    }
    let from = wide.map_or(cursor.col, |s| s.start.col);
    let col = col_in(line, from);
    let (open, close) = if line[col..].starts_with(quote) {
        let mut open = 0;
        loop {
            open = next_quote(line, open, quote, false).filter(|&o| o <= col)?;
            let close = next_quote(line, open + 1, quote, true)?;
            if col <= close {
                break (open, close);
            }
            open = close + 1;
        }
    } else {
        let open = match prev_quote(line, col, quote) {
            Some(open) => open,
            None => next_quote(line, col, quote, false)?,
        };
        (open, next_quote(line, open + 1, quote, true)?)
    };
    let after_close = close + quote.len_utf8();
    let inside = (open + quote.len_utf8(), close);
    let selected_inside = wide.is_some_and(|s| (s.start.col, s.end.col) == inside);
    let (mut start, mut end) = if inner && count < 2 && !selected_inside { inside } else { (open, after_close) };
    if !inner {
        let trailing = line[end..].len() - line[end..].trim_start_matches([' ', '\t']).len();
        if trailing > 0 {
            end += trailing;
        } else {
            start = line[..start].trim_end_matches([' ', '\t']).len();
        }
    }
    if let Some(s) = wide {
        start = start.min(s.start.col);
        end = end.max(s.end.col);
    }
    Some(TextObject::chars(at(row, start), at(row, end)))
}

// MARK: Brackets

/// The unmatched `open` before `before` (not at it), reading rows upwards.
fn find_open(buf: &impl Buffer, open: char, close: char, before: Cursor) -> Option<Cursor> {
    let mut depth = 0usize;
    for r in (0..=before.row).rev() {
        let line = text(buf, r);
        let limit = if r == before.row { col_in(line, before.col) } else { line.len() };
        for (i, c) in line[..limit].char_indices().rev() {
            if c == close {
                depth += 1;
            } else if c == open {
                if depth == 0 {
                    return Some(at(r, i));
                }
                depth -= 1;
            }
        }
    }
    None
}

/// The `close` matching the `open` at `opener`, reading rows downwards.
fn find_close(buf: &impl Buffer, open: char, close: char, opener: Cursor) -> Option<Cursor> {
    let mut depth = 0usize;
    for r in opener.row..buf.line_count() {
        let line = text(buf, r);
        let from = if r == opener.row { opener.col + open.len_utf8() } else { 0 };
        for (i, c) in line[from..].char_indices() {
            if c == open {
                depth += 1;
            } else if c == close {
                if depth == 0 {
                    return Some(at(r, from + i));
                }
                depth -= 1;
            }
        }
    }
    None
}

/// The range of the block from `open_at` to `close_at`. Inside: after an opener that ends its row
/// the next row starts it, and a closer with only blanks before it ends it at its row's start.
fn block_range(buf: &impl Buffer, inner: bool, open: char, open_at: Cursor, close_at: Cursor) -> (Cursor, Cursor) {
    if !inner {
        return (open_at, at(close_at.row, next_char(text(buf, close_at.row), close_at.col)));
    }
    let mut start = at(open_at.row, open_at.col + open.len_utf8());
    if start.col >= text(buf, start.row).len() && start.row + 1 < buf.line_count() {
        start = at(start.row + 1, 0);
    }
    let before_close = &text(buf, close_at.row)[..close_at.col];
    let end = if before_close.trim().is_empty() && close_at.row > open_at.row { at(close_at.row, 0) } else { close_at };
    (start, end.max(start))
}

/// Vim's `current_block`: the `count`th block around the cursor (on an opener or closer, its
/// own). In Visual mode, an inside no bigger than the selection grows to the next block out.
fn block(buf: &impl Buffer, cursor: Cursor, inner: bool, (open, close): (char, char), count: usize, sel: Option<Selected>) -> Option<TextObject> {
    let wide = sel.filter(|s| s.wide);
    let from = match wide {
        Some(s) => s.start,
        None => {
            let line = text(buf, cursor.row);
            let mut p = at(cursor.row, col_in(line, cursor.col));
            if open == '{' && in_indent(line, p.col) {
                p.col = first_non_blank(line);
            }
            if line[p.col..].starts_with(open) {
                p.col += open.len_utf8();
            }
            p
        }
    };
    let mut open_at = None;
    let mut p = from;
    for _ in 0..count {
        let Some(found) = find_open(buf, open, close, p) else { break };
        open_at = Some(found);
        p = found;
    }
    let mut open_at = open_at?;
    let mut close_at = find_close(buf, open, close, open_at)?;
    let (mut start, mut end) = block_range(buf, inner, open, open_at, close_at);
    if let Some(s) = sel.filter(|_| inner)
        && start >= s.start
        && end <= s.end
        && start != end
    {
        open_at = find_open(buf, open, close, open_at)?;
        close_at = find_close(buf, open, close, open_at)?;
        (start, end) = block_range(buf, inner, open, open_at, close_at);
    }
    Some(if sel.is_some() { TextObject::chars(start, end) } else { exclusive_adjust(buf, start, end) })
}

// MARK: Tags

#[derive(Debug, Clone)]
struct Tag {
    /// At its `<`.
    start: Cursor,
    /// Just after its `>`.
    end: Cursor,
    name: String,
    closing: bool,
}

/// The tags on a row: `<name …>` and `</name>` (not `<x/>`, `<!…>` or `<?…>`).
fn tags_on(line: &str, row: usize) -> Vec<Tag> {
    let mut tags = Vec::new();
    let mut i = 0;
    while let Some(lt) = line[i..].find('<').map(|k| i + k) {
        let Some(gt) = line[lt..].find('>').map(|k| lt + k) else { break };
        let inside = &line[lt + 1..gt];
        let closing = inside.starts_with('/');
        let body = if closing { &inside[1..] } else { inside };
        let name: String = body.chars().take_while(|c| !c.is_whitespace() && *c != '/').collect::<String>().to_lowercase();
        let opener_ok = !closing && !inside.ends_with('/') && !matches!(inside.chars().next(), None | Some('!' | '?' | ' ' | '\t'));
        if !name.is_empty() && (closing || opener_ok) {
            tags.push(Tag { start: at(row, lt), end: at(row, gt + 1), name, closing });
        }
        i = gt + 1;
    }
    tags
}

/// The unclosed opening tag starting before `before`, reading rows upwards.
fn find_open_tag(buf: &impl Buffer, before: Cursor) -> Option<Tag> {
    let mut depth = 0usize;
    for r in (0..=before.row).rev() {
        for tag in tags_on(text(buf, r), r).into_iter().rev().filter(|t| t.start < before) {
            if tag.closing {
                depth += 1;
            } else if depth == 0 {
                return Some(tag);
            } else {
                depth -= 1;
            }
        }
    }
    None
}

/// The closing tag matching `open`, reading rows downwards.
fn find_close_tag(buf: &impl Buffer, open: &Tag) -> Option<Tag> {
    let mut depth = 0usize;
    for r in open.end.row..buf.line_count() {
        for tag in tags_on(text(buf, r), r).into_iter().filter(|t| t.start >= open.end && t.name == open.name) {
            if !tag.closing {
                depth += 1;
            } else if depth == 0 {
                return Some(tag);
            } else {
                depth -= 1;
            }
        }
    }
    None
}

/// Vim's `current_tagblock`: the `count`th element around the cursor (on a tag, its element),
/// skipping opening tags that are never closed (`<br>`). In Visual mode, `it` on a selected inside
/// takes the tags too, and `at` again takes the element around.
fn tag_block(buf: &impl Buffer, cursor: Cursor, inner: bool, count: usize, sel: Option<Selected>) -> Option<TextObject> {
    let wide = sel.filter(|s| s.wide);
    // Where to search back from, and the end the element must reach (exclusive).
    let (origin, reach) = match wide {
        Some(s) => (s.start, s.end),
        None => {
            let line = text(buf, cursor.row);
            let mut col = col_in(line, cursor.col);
            if in_indent(line, col) {
                col = first_non_blank(line);
            }
            let p = at(cursor.row, col);
            match tags_on(line, cursor.row).into_iter().find(|t| t.start <= p && p < t.end) {
                Some(t) if !t.closing => (at(t.end.row, t.end.col - 1), p),
                Some(t) => (t.start, t.start),
                None => (p, p),
            }
        }
    };
    let mut include = !inner;
    let (mut origin, mut times) = (origin, count);
    loop {
        let mut open = None;
        for _ in 0..times {
            let found = find_open_tag(buf, open.as_ref().map_or(origin, |t: &Tag| t.start))?;
            open = Some(found);
        }
        let open = open?;
        let Some(close) = find_close_tag(buf, &open).filter(|c| c.end > reach) else {
            // Never closed, or closed before the cursor: an element further out.
            (origin, times) = (open.start, 1);
            continue;
        };
        let (start, end) = if include { (open.start, close.end) } else { (open.end, close.start) };
        if !include && wide.is_some_and(|s| (s.start, s.end) == (start, end)) {
            include = true;
            (origin, times) = (wide.map_or(origin, |s| s.start), count);
            continue;
        }
        return Some(if sel.is_some() || include { TextObject::chars(start, end) } else { exclusive_adjust(buf, start, end) });
    }
}

// MARK: Entry points

impl Vim {
    /// The text object `object` (`w`, `p`, `"`, `{`, `t`…) with `count`, for an operator, or
    /// in Visual mode (`visual`) from the selection.
    pub(super) fn text_object(&self, buf: &impl Buffer, inner: bool, object: char, count: usize, visual: bool) -> Option<TextObject> {
        let count = count.max(1);
        let sel = visual.then(|| {
            let (start, last) = ordered(self.anchor, self.cursor);
            Selected { start, end: visual_end(buf, last), wide: self.anchor != self.cursor }
        });
        let cursor = self.cursor;
        match object {
            'w' | 'W' => word(buf, cursor, inner, object == 'W', count, sel),
            's' => sentence(buf, cursor, inner, count, sel),
            'p' => paragraph(buf, cursor, visual.then_some((self.anchor, self.mode == Mode::Visual(Visual::Line))), inner, count),
            '"' | '\'' | '`' => quote(buf, cursor, inner, object, count, sel),
            't' => tag_block(buf, cursor, inner, count, sel),
            '(' | ')' | 'b' => block(buf, cursor, inner, ('(', ')'), count, sel),
            '[' | ']' => block(buf, cursor, inner, ('[', ']'), count, sel),
            '{' | '}' | 'B' => block(buf, cursor, inner, ('{', '}'), count, sel),
            '<' | '>' => block(buf, cursor, inner, ('<', '>'), count, sel),
            _ => None,
        }
    }

    /// `i`/`a` and an object in Visual mode: selects it (whole rows for a paragraph).
    pub(super) fn select_object(&mut self, buf: &impl Buffer, inner: bool, object: char, count: usize) -> Effect {
        let Some(found) = self.text_object(buf, inner, object, count, true) else { return Effect::None };
        let (start, end) = if found.linewise {
            self.mode = Mode::Visual(Visual::Line);
            (found.start, found.end)
        } else {
            if found.end <= found.start {
                return Effect::None;
            }
            self.mode = Mode::Visual(Visual::Char);
            (found.start, last_selected(buf, found.end))
        };
        (self.anchor, self.cursor) = if found.reversed { (end, start) } else { (start, end) };
        self.want_col = self.char_col(buf);
        Effect::Moved
    }
}
