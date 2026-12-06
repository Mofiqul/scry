//! Line diff (imara-diff, histogram) plus word-level highlights inside changed lines (similar),
//! laid out as rows for the side-by-side and inline views (spec: Diff view).

use std::ops::Range;

use imara_diff::{Algorithm, Diff, InternedInput};
use similar::{ChangeTag, TextDiff};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RowKind {
    /// Unchanged line, present on both sides.
    Equal,
    /// Line only on the new side.
    Insert,
    /// Line only on the old side.
    Delete,
    /// A changed line, paired with its counterpart (side-by-side only).
    Modify,
}

/// One displayed row. Line numbers are 0-based indexes into `FileDiff::old_lines` / `new_lines`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Row {
    pub kind: RowKind,
    pub old: Option<usize>,
    pub new: Option<usize>,
    /// Byte ranges inside the old line that changed (word-level highlight).
    pub old_highlights: Vec<Range<usize>>,
    /// Byte ranges inside the new line that changed.
    pub new_highlights: Vec<Range<usize>>,
}

impl Row {
    fn equal(old: usize, new: usize) -> Self {
        Row { kind: RowKind::Equal, old: Some(old), new: Some(new), old_highlights: vec![], new_highlights: vec![] }
    }
}

/// A hunk: one contiguous block of changes, as old/new line ranges.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Hunk {
    pub old: Range<usize>,
    pub new: Range<usize>,
}

/// A git gutter mark (VS Code's quick diff): what happened to lines of the new text.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LineChangeKind {
    Added,
    /// A hunk with both old and new lines.
    Modified,
    /// Lines removed; the mark sits above `lines.start`.
    Deleted,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LineChange {
    pub kind: LineChangeKind,
    /// 0-based lines of the new text (empty for `Deleted`).
    pub lines: Range<usize>,
}

/// The git gutter's marks for `new` compared with `old` (line diff only, no word highlights).
pub fn line_changes(old: &str, new: &str) -> Vec<LineChange> {
    let input = InternedInput::new(old, new);
    let mut diff = Diff::compute(Algorithm::Histogram, &input);
    diff.postprocess_lines(&input);
    diff.hunks()
        .map(|h| {
            let lines = h.after.start as usize..h.after.end as usize;
            let kind = match (h.before.is_empty(), h.after.is_empty()) {
                (true, _) => LineChangeKind::Added,
                (false, true) => LineChangeKind::Deleted,
                (false, false) => LineChangeKind::Modified,
            };
            LineChange { kind, lines }
        })
        .collect()
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FileDiff {
    /// Lines without their line endings.
    pub old_lines: Vec<String>,
    pub new_lines: Vec<String>,
    pub hunks: Vec<Hunk>,
}

impl FileDiff {
    pub fn compute(old: &str, new: &str) -> Self {
        let input = InternedInput::new(old, new);
        let mut diff = Diff::compute(Algorithm::Histogram, &input);
        diff.postprocess_lines(&input);
        let hunks = diff
            .hunks()
            .map(|h| Hunk {
                old: h.before.start as usize..h.before.end as usize,
                new: h.after.start as usize..h.after.end as usize,
            })
            .collect();
        Self { old_lines: split_lines(old), new_lines: split_lines(new), hunks }
    }

    pub fn is_empty(&self) -> bool {
        self.hunks.is_empty()
    }

    /// Lines added and removed, for summaries like "+12 −3".
    pub fn stats(&self) -> (usize, usize) {
        self.hunks.iter().fold((0, 0), |(a, d), h| (a + h.new.len(), d + h.old.len()))
    }

    /// Side-by-side rows: changed lines are paired up as `Modify` rows (with word highlights);
    /// leftovers become `Delete` (left only) or `Insert` (right only), so both columns stay aligned.
    pub fn side_by_side(&self) -> Vec<Row> {
        let mut rows = Vec::new();
        let (mut old, mut new) = (0, 0);
        for hunk in &self.hunks {
            while old < hunk.old.start {
                rows.push(Row::equal(old, new));
                old += 1;
                new += 1;
            }
            let pairs = hunk.old.len().min(hunk.new.len());
            for i in 0..pairs {
                let (o, n) = (hunk.old.start + i, hunk.new.start + i);
                let (old_highlights, new_highlights) = word_highlights(&self.old_lines[o], &self.new_lines[n]);
                rows.push(Row { kind: RowKind::Modify, old: Some(o), new: Some(n), old_highlights, new_highlights });
            }
            for o in hunk.old.start + pairs..hunk.old.end {
                rows.push(Row { kind: RowKind::Delete, old: Some(o), new: None, old_highlights: vec![], new_highlights: vec![] });
            }
            for n in hunk.new.start + pairs..hunk.new.end {
                rows.push(Row { kind: RowKind::Insert, old: None, new: Some(n), old_highlights: vec![], new_highlights: vec![] });
            }
            old = hunk.old.end;
            new = hunk.new.end;
        }
        while old < self.old_lines.len() && new < self.new_lines.len() {
            rows.push(Row::equal(old, new));
            old += 1;
            new += 1;
        }
        rows
    }

    /// Inline rows: each hunk's removed lines, then its added lines (VS Code's inline diff).
    /// Word highlights carry over from the side-by-side pairing.
    pub fn inline(&self) -> Vec<Row> {
        let mut rows = Vec::new();
        let mut pending_adds: Vec<Row> = Vec::new();
        for row in self.side_by_side() {
            match row.kind {
                RowKind::Equal => {
                    rows.append(&mut pending_adds);
                    rows.push(row);
                }
                RowKind::Delete => rows.push(row),
                RowKind::Insert => pending_adds.push(row),
                RowKind::Modify => {
                    rows.push(Row {
                        kind: RowKind::Delete,
                        old: row.old,
                        new: None,
                        old_highlights: row.old_highlights,
                        new_highlights: vec![],
                    });
                    pending_adds.push(Row {
                        kind: RowKind::Insert,
                        old: None,
                        new: row.new,
                        old_highlights: vec![],
                        new_highlights: row.new_highlights,
                    });
                }
            }
        }
        rows.append(&mut pending_adds);
        rows
    }
}

/// A row as displayed: a line, or a fold standing in for a run of hidden unchanged lines
/// (VS Code's "hide unchanged regions").
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DisplayRow {
    Line(Row),
    /// `hidden` unchanged rows starting at row index `start` (in the unfolded row list).
    /// `start` doubles as the fold's id for expanding it.
    Fold { start: usize, hidden: usize },
}

/// Unchanged lines kept visible around each change.
pub const FOLD_CONTEXT: usize = 3;
/// Shorter unchanged runs aren't worth folding.
const MIN_FOLDED: usize = 4;

/// Collapses long runs of `Equal` rows, keeping `context` lines next to each change.
/// Folds whose `start` is in `expanded` stay open. A diff without changes isn't folded.
pub fn fold_unchanged(rows: Vec<Row>, context: usize, expanded: &std::collections::HashSet<usize>) -> Vec<DisplayRow> {
    if rows.iter().all(|r| r.kind == RowKind::Equal) {
        return rows.into_iter().map(DisplayRow::Line).collect();
    }
    let len = rows.len();
    let mut out = Vec::with_capacity(len);
    let mut rows = rows.into_iter().enumerate().peekable();
    while let Some((index, row)) = rows.next() {
        if row.kind != RowKind::Equal {
            out.push(DisplayRow::Line(row));
            continue;
        }
        // Collect the whole run of unchanged rows.
        let mut run = vec![row];
        while let Some((_, next)) = rows.next_if(|(_, r)| r.kind == RowKind::Equal) {
            run.push(next);
        }
        let at_start = index == 0;
        let at_end = index + run.len() == len;
        let keep_before = if at_start { 0 } else { context };
        let keep_after = if at_end { 0 } else { context };
        let hidden = run.len().saturating_sub(keep_before + keep_after);
        let fold_start = index + keep_before;
        if hidden < MIN_FOLDED || expanded.contains(&fold_start) {
            out.extend(run.into_iter().map(DisplayRow::Line));
            continue;
        }
        let mut run = run.into_iter();
        out.extend(run.by_ref().take(keep_before).map(DisplayRow::Line));
        out.push(DisplayRow::Fold { start: fold_start, hidden });
        out.extend(run.skip(hidden).map(DisplayRow::Line));
    }
    out
}

/// Splits text into lines without endings (`\n` or `\r\n`); a trailing newline adds no empty line.
fn split_lines(text: &str) -> Vec<String> {
    text.lines().map(str::to_string).collect()
}

/// Word-level changes between two paired lines, as byte ranges on each side.
/// Lines that share nothing get no inner highlight (the whole line is already marked).
fn word_highlights(old: &str, new: &str) -> (Vec<Range<usize>>, Vec<Range<usize>>) {
    let diff = TextDiff::from_words(old, new);
    let (mut old_ranges, mut new_ranges) = (Vec::new(), Vec::new());
    let (mut old_pos, mut new_pos) = (0, 0);
    let mut shared = false;
    for change in diff.iter_all_changes() {
        let len = change.value().len();
        match change.tag() {
            ChangeTag::Equal => {
                shared |= !change.value().trim().is_empty();
                old_pos += len;
                new_pos += len;
            }
            ChangeTag::Delete => {
                push_merged(&mut old_ranges, old_pos..old_pos + len);
                old_pos += len;
            }
            ChangeTag::Insert => {
                push_merged(&mut new_ranges, new_pos..new_pos + len);
                new_pos += len;
            }
        }
    }
    if shared { (old_ranges, new_ranges) } else { (vec![], vec![]) }
}

/// Appends a range, merging it into the previous one when they touch.
fn push_merged(ranges: &mut Vec<Range<usize>>, range: Range<usize>) {
    match ranges.last_mut() {
        Some(last) if last.end == range.start => last.end = range.end,
        _ => ranges.push(range),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn git_gutter_marks() {
        use LineChangeKind::*;
        let old = "a\nb\nc\nd\n";
        assert_eq!(line_changes(old, old), vec![]);
        assert_eq!(line_changes(old, "a\nnew\nb\nc\nd\n"), vec![LineChange { kind: Added, lines: 1..2 }]);
        assert_eq!(line_changes(old, "a\nB\nc\nd\n"), vec![LineChange { kind: Modified, lines: 1..2 }]);
        assert_eq!(line_changes(old, "a\nd\n"), vec![LineChange { kind: Deleted, lines: 1..1 }]);
        assert_eq!(line_changes(old, "a\nb\nc\n"), vec![LineChange { kind: Deleted, lines: 3..3 }], "at the end");
        assert_eq!(line_changes("", "x\ny"), vec![LineChange { kind: Added, lines: 0..2 }]);
    }

    fn kinds(rows: &[Row]) -> Vec<RowKind> {
        rows.iter().map(|r| r.kind).collect()
    }

    #[test]
    fn identical_text_has_no_hunks() {
        let diff = FileDiff::compute("a\nb\n", "a\nb\n");
        assert!(diff.is_empty());
        assert_eq!(kinds(&diff.side_by_side()), [RowKind::Equal, RowKind::Equal]);
    }

    #[test]
    fn pure_insert_and_delete() {
        let diff = FileDiff::compute("a\nc\n", "a\nb\nc\n");
        assert_eq!(kinds(&diff.side_by_side()), [RowKind::Equal, RowKind::Insert, RowKind::Equal]);
        assert_eq!(diff.stats(), (1, 0));

        let diff = FileDiff::compute("a\nb\nc\n", "a\nc\n");
        let rows = diff.side_by_side();
        assert_eq!(kinds(&rows), [RowKind::Equal, RowKind::Delete, RowKind::Equal]);
        assert_eq!((rows[1].old, rows[1].new), (Some(1), None));
    }

    #[test]
    fn pairs_changed_lines_and_aligns_leftovers() {
        let diff = FileDiff::compute("keep\nold 1\nold 2\nend\n", "keep\nnew 1\nend\n");
        let rows = diff.side_by_side();
        assert_eq!(kinds(&rows), [RowKind::Equal, RowKind::Modify, RowKind::Delete, RowKind::Equal]);
        // Both sides stay aligned on the trailing equal line.
        assert_eq!((rows[3].old, rows[3].new), (Some(3), Some(2)));
    }

    #[test]
    fn word_highlights_mark_only_the_changed_word() {
        let diff = FileDiff::compute("let b = 2;\n", "let b = 3;\n");
        let row = &diff.side_by_side()[0];
        assert_eq!(row.kind, RowKind::Modify);
        let old = &diff.old_lines[0];
        let new = &diff.new_lines[0];
        let old_words: Vec<&str> = row.old_highlights.iter().map(|r| &old[r.clone()]).collect();
        let new_words: Vec<&str> = row.new_highlights.iter().map(|r| &new[r.clone()]).collect();
        assert_eq!(old_words, ["2;"]);
        assert_eq!(new_words, ["3;"]);
    }

    #[test]
    fn unrelated_lines_get_no_word_highlights() {
        let diff = FileDiff::compute("alpha\n", "omega\n");
        let row = &diff.side_by_side()[0];
        assert!(row.old_highlights.is_empty() && row.new_highlights.is_empty());
    }

    #[test]
    fn inline_puts_removed_lines_before_added_lines() {
        let diff = FileDiff::compute("x\na\nb\ny\n", "x\nA\nB\ny\n");
        let rows = diff.inline();
        assert_eq!(
            kinds(&rows),
            [RowKind::Equal, RowKind::Delete, RowKind::Delete, RowKind::Insert, RowKind::Insert, RowKind::Equal]
        );
        assert_eq!(rows[1].old, Some(1));
        assert_eq!(rows[3].new, Some(1));
    }

    #[test]
    fn new_and_deleted_files() {
        let added = FileDiff::compute("", "a\nb\n");
        assert_eq!(kinds(&added.side_by_side()), [RowKind::Insert, RowKind::Insert]);
        let deleted = FileDiff::compute("a\n", "");
        assert_eq!(kinds(&deleted.side_by_side()), [RowKind::Delete]);
    }

    #[test]
    fn handles_crlf_and_missing_final_newline() {
        let diff = FileDiff::compute("a\r\nb", "a\r\nb\n");
        assert_eq!(diff.old_lines, ["a", "b"]);
        assert_eq!(diff.new_lines, ["a", "b"]);
    }

    fn numbered(n: usize) -> String {
        (1..=n).map(|i| format!("line {i}\n")).collect()
    }

    fn shape(rows: &[DisplayRow]) -> Vec<String> {
        rows.iter()
            .map(|r| match r {
                DisplayRow::Line(row) => format!("{:?}", row.kind),
                DisplayRow::Fold { start, hidden } => format!("Fold({start},{hidden})"),
            })
            .collect()
    }

    #[test]
    fn folds_long_unchanged_runs_around_a_change() {
        // 20 lines, line 10 changed: keep 3 lines of context on each side.
        let old = numbered(20);
        let new = old.replace("line 10\n", "LINE 10\n");
        let diff = FileDiff::compute(&old, &new);
        let rows = fold_unchanged(diff.side_by_side(), FOLD_CONTEXT, &Default::default());
        assert_eq!(
            shape(&rows),
            ["Fold(0,6)", "Equal", "Equal", "Equal", "Modify", "Equal", "Equal", "Equal", "Fold(13,7)"]
        );
    }

    #[test]
    fn expanded_folds_stay_open() {
        let old = numbered(20);
        let new = old.replace("line 10\n", "LINE 10\n");
        let diff = FileDiff::compute(&old, &new);
        let expanded = [0usize].into_iter().collect();
        let rows = fold_unchanged(diff.side_by_side(), FOLD_CONTEXT, &expanded);
        assert_eq!(rows.len(), 9 + 6 - 1, "the first fold is replaced by its 6 lines");
        assert!(matches!(rows.last(), Some(DisplayRow::Fold { start: 13, hidden: 7 })));
    }

    #[test]
    fn short_runs_and_identical_files_are_not_folded() {
        let diff = FileDiff::compute("a\nb\nc\nd\ne\n", "a\nb\nX\nd\ne\n");
        let rows = fold_unchanged(diff.side_by_side(), FOLD_CONTEXT, &Default::default());
        assert!(rows.iter().all(|r| matches!(r, DisplayRow::Line(_))));

        let same = FileDiff::compute(&numbered(50), &numbered(50));
        let rows = fold_unchanged(same.side_by_side(), FOLD_CONTEXT, &Default::default());
        assert_eq!(rows.len(), 50);
    }

    #[test]
    fn hunks_drive_next_change_navigation() {
        let diff = FileDiff::compute("1\n2\n3\n4\n5\n6\n", "1\nX\n3\n4\n5\nY\n");
        assert_eq!(diff.hunks.len(), 2);
        assert_eq!(diff.hunks[0].new, 1..2);
        assert_eq!(diff.hunks[1].new, 5..6);
    }
}
