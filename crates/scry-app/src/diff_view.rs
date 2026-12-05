//! The diff editor (spec: Diff view): side-by-side or inline rows with line numbers, VS Code's diff
//! colors, word-level highlights, folded unchanged regions, change navigation and an overview ruler.
//! Only visible rows are drawn (virtualized list), so large files scroll smoothly.

use std::collections::HashSet;
use std::ops::Range;
use std::sync::Arc;

use gpui::{
    AnyElement, Context, FocusHandle, HighlightStyle, IntoElement, Render, Rgba, ScrollStrategy, SharedString,
    StyledText, UniformListScrollHandle, Window, div, prelude::*, px, relative, uniform_list,
};
use scry_core::{DisplayRow, FOLD_CONTEXT, FileDiff, LineSpans, Row, RowKind, Token, fold_unchanged};

use crate::icons::{self, icon};
use crate::project::DiffMode;
use crate::theme::{MONO_FONT, Theme};

const ROW_HEIGHT: f32 = 19.0;
const CODE_SIZE: f32 = 12.0;
const TAB_WIDTH: usize = 4;
const RULER_WIDTH: f32 = 10.0;

/// A computed diff plus syntax highlighting for each side (when the language is supported).
pub struct DiffData {
    pub diff: FileDiff,
    pub old_syntax: Option<LineSpans>,
    pub new_syntax: Option<LineSpans>,
}

impl std::ops::Deref for DiffData {
    type Target = FileDiff;
    fn deref(&self) -> &FileDiff {
        &self.diff
    }
}

/// What the diff card is showing.
#[derive(Clone)]
pub enum DiffContent {
    /// No file selected.
    Empty,
    Loading,
    Binary,
    TooLarge(usize),
    Diff(Arc<DiffData>),
}

/// Double-click on a line: open the file there (1-based line on the new side).
pub enum DiffViewEvent {
    OpenAt(usize),
}

impl gpui::EventEmitter<DiffViewEvent> for DiffView {}

pub struct DiffView {
    content: DiffContent,
    mode: DiffMode,
    rows: Vec<DisplayRow>,
    /// Display-row indexes where a block of changes starts (targets for ]c / [c).
    change_starts: Vec<usize>,
    current_change: Option<usize>,
    expanded: HashSet<usize>,
    scroll: UniformListScrollHandle,
    focus: FocusHandle,
}

impl DiffView {
    pub fn new(cx: &mut Context<Self>) -> Self {
        Self {
            content: DiffContent::Empty,
            mode: DiffMode::SideBySide,
            rows: Vec::new(),
            change_starts: Vec::new(),
            current_change: None,
            expanded: HashSet::new(),
            scroll: UniformListScrollHandle::new(),
            focus: cx.focus_handle(),
        }
    }

    /// Shows a new file (or state), scrolled to its first change.
    pub fn set_content(&mut self, content: DiffContent, cx: &mut Context<Self>) {
        self.content = content;
        self.expanded.clear();
        self.rebuild();
        self.current_change = None;
        if let Some(&first) = self.change_starts.first() {
            self.current_change = Some(0);
            self.scroll.scroll_to_item(first.saturating_sub(FOLD_CONTEXT), ScrollStrategy::Top);
        } else {
            self.scroll.scroll_to_item(0, ScrollStrategy::Top);
        }
        cx.notify();
    }

    /// Replaces the diff after a live change without moving the view: scroll position, open folds
    /// and the current change are kept when possible.
    pub fn update_content(&mut self, content: DiffContent, cx: &mut Context<Self>) {
        let was_diff = matches!(self.content, DiffContent::Diff(_));
        self.content = content;
        self.rebuild();
        if !was_diff {
            // e.g. it was "Binary" or loading before: behave like a fresh load.
            if let Some(&first) = self.change_starts.first() {
                self.current_change = Some(0);
                self.scroll.scroll_to_item(first.saturating_sub(FOLD_CONTEXT), ScrollStrategy::Top);
            }
        }
        cx.notify();
    }

    pub fn set_mode(&mut self, mode: DiffMode, cx: &mut Context<Self>) {
        if mode != self.mode {
            self.mode = mode;
            self.expanded.clear();
            self.rebuild();
            if let Some(start) = self.current_change.and_then(|i| self.change_starts.get(i)) {
                self.scroll.scroll_to_item(*start, ScrollStrategy::Center);
            }
            cx.notify();
        }
    }

    pub fn focus(&self, window: &mut Window) {
        window.focus(&self.focus);
    }

    pub fn is_focused(&self, window: &Window) -> bool {
        self.focus.is_focused(window)
    }

    /// The 1-based new-side line of the current change, for "open in editor".
    pub fn current_line(&self) -> Option<usize> {
        let row = *self.change_starts.get(self.current_change?)?;
        self.new_line_near(row)
    }

    /// The new-side line at display row `index`; for a deleted line, the next line that exists on
    /// the new side (or the previous one at the end of the file). 1-based.
    fn new_line_near(&self, index: usize) -> Option<usize> {
        let new_line = |r: &DisplayRow| match r {
            DisplayRow::Line(row) => row.new,
            DisplayRow::Fold { .. } => None,
        };
        self.rows[index..]
            .iter()
            .find_map(new_line)
            .or_else(|| self.rows[..index].iter().rev().find_map(new_line))
            .map(|n| n + 1)
    }

    /// "change 2 of 5" for the breadcrumb.
    pub fn change_position(&self) -> Option<(usize, usize)> {
        let total = self.change_starts.len();
        (total > 0).then(|| (self.current_change.map_or(0, |i| i + 1), total))
    }

    pub fn next_change(&mut self, cx: &mut Context<Self>) {
        let next = self.current_change.map_or(0, |i| (i + 1).min(self.change_starts.len().saturating_sub(1)));
        self.go_to_change(next, cx);
    }

    pub fn previous_change(&mut self, cx: &mut Context<Self>) {
        let previous = self.current_change.map_or(0, |i| i.saturating_sub(1));
        self.go_to_change(previous, cx);
    }

    fn go_to_change(&mut self, index: usize, cx: &mut Context<Self>) {
        if let Some(&row) = self.change_starts.get(index) {
            self.current_change = Some(index);
            self.scroll.scroll_to_item(row, ScrollStrategy::Center);
            cx.notify();
        }
    }

    fn rebuild(&mut self) {
        self.rows = match &self.content {
            DiffContent::Diff(diff) => {
                let rows = match self.mode {
                    DiffMode::SideBySide => diff.side_by_side(),
                    DiffMode::Inline => diff.inline(),
                };
                fold_unchanged(rows, FOLD_CONTEXT, &self.expanded)
            }
            _ => Vec::new(),
        };
        let is_change = |r: &DisplayRow| matches!(r, DisplayRow::Line(row) if row.kind != RowKind::Equal);
        self.change_starts = (0..self.rows.len())
            .filter(|&i| is_change(&self.rows[i]) && (i == 0 || !is_change(&self.rows[i - 1])))
            .collect();
        if let Some(current) = self.current_change {
            self.current_change = (current < self.change_starts.len()).then_some(current);
        }
    }

    fn expand(&mut self, fold_start: usize, cx: &mut Context<Self>) {
        self.expanded.insert(fold_start);
        self.rebuild();
        cx.notify();
    }
}

impl Render for DiffView {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = Theme::get(cx).clone();
        let root = div()
            .id("diff-view")
            .key_context("DiffView")
            .track_focus(&self.focus)
            .on_click(cx.listener(|this, _, window, _| window.focus(&this.focus)))
            .relative()
            .flex()
            .flex_col()
            .flex_1()
            .min_h_0()
            .bg(theme.card_bg);

        let diff = match &self.content {
            DiffContent::Diff(diff) => diff.clone(),
            DiffContent::Empty => {
                return root.child(message(&theme, "No file selected", Some("Select a changed file in Source Control to see its diff.")));
            }
            DiffContent::Loading => return root,
            DiffContent::Binary => return root.child(message(&theme, "Binary file", None)),
            DiffContent::TooLarge(bytes) => {
                let mb = *bytes as f64 / 1_048_576.0;
                return root.child(message(&theme, "File too large to diff", Some(&format!("{mb:.1} MB"))));
            }
        };
        if diff.is_empty() {
            return root.child(message(&theme, "No textual changes", Some("The file differs only in mode or line endings, or not at all.")));
        }

        // Gutter wide enough for the largest line number.
        let digits = diff.old_lines.len().max(diff.new_lines.len()).max(1).to_string().len();
        let gutter = px(digits as f32 * 7.5 + 18.);
        let mode = self.mode;

        let list = uniform_list(
            "diff-rows",
            self.rows.len(),
            cx.processor(move |this, range: Range<usize>, _window, cx| {
                let theme = Theme::get(cx).clone();
                range.map(|i| this.render_row(i, &diff, mode, gutter, &theme, cx)).collect::<Vec<_>>()
            }),
        )
        .track_scroll(self.scroll.clone())
        .flex_1()
        .font_family(MONO_FONT)
        .text_size(px(CODE_SIZE));

        root.child(list).child(self.render_ruler(&theme))
    }
}

impl DiffView {
    fn render_row(&self, index: usize, diff: &DiffData, mode: DiffMode, gutter: gpui::Pixels, theme: &Theme, cx: &mut Context<Self>) -> AnyElement {
        let row = match &self.rows[index] {
            DisplayRow::Line(row) => row,
            DisplayRow::Fold { start, hidden } => {
                let start = *start;
                let label = format!("{hidden} unchanged {}", if *hidden == 1 { "line" } else { "lines" });
                return div()
                    .id(("fold", index))
                    .flex()
                    .items_center()
                    .gap_1p5()
                    .h(px(ROW_HEIGHT))
                    .pl(gutter)
                    .bg(theme.diff_fold_bg)
                    .text_color(theme.description)
                    .cursor_pointer()
                    .hover(|s| s.text_color(theme.foreground))
                    .child(icon(icons::ELLIPSIS, 14.).text_color(theme.description))
                    .child(label)
                    .on_click(cx.listener(move |this, _, _, cx| this.expand(start, cx)))
                    .into_any_element();
            }
        };

        let content = match mode {
            DiffMode::SideBySide => div()
                .flex()
                .h(px(ROW_HEIGHT))
                .w_full()
                .child(half(theme, gutter, side(diff, row, Side::Old), row.kind, Side::Old))
                .child(div().w(px(1.)).h_full().bg(theme.card_border))
                .child(half(theme, gutter, side(diff, row, Side::New), row.kind, Side::New))
                .into_any_element(),
            DiffMode::Inline => inline_row(theme, gutter, diff, row),
        };
        // Double-click a line to open the file there.
        div()
            .id(("diff-row", index))
            .child(content)
            .on_click(cx.listener(move |this, event: &gpui::ClickEvent, _, cx| {
                if event.click_count() == 2 {
                    if let Some(line) = this.new_line_near(index) {
                        cx.emit(DiffViewEvent::OpenAt(line));
                    }
                }
            }))
            .into_any_element()
    }

    /// Change markers along the right edge, positioned like the rows they stand for.
    fn render_ruler(&self, theme: &Theme) -> impl IntoElement {
        let total = self.rows.len().max(1) as f32;
        let mut ruler = div().absolute().top_0().bottom_0().right_0().w(px(RULER_WIDTH));
        let mut index = 0;
        while index < self.rows.len() {
            let kind = match &self.rows[index] {
                DisplayRow::Line(row) if row.kind != RowKind::Equal => row.kind,
                _ => {
                    index += 1;
                    continue;
                }
            };
            let start = index;
            while index < self.rows.len() && matches!(&self.rows[index], DisplayRow::Line(r) if r.kind == kind) {
                index += 1;
            }
            let color = match kind {
                RowKind::Insert => theme.git_added,
                RowKind::Delete => theme.git_deleted,
                _ => theme.git_modified,
            };
            ruler = ruler.child(
                div()
                    .absolute()
                    .left(px(3.))
                    .w(px(RULER_WIDTH - 5.))
                    .top(relative(start as f32 / total))
                    .h(relative(((index - start) as f32 / total).max(0.004)))
                    .min_h(px(2.))
                    .bg(color),
            );
        }
        ruler
    }
}

#[derive(Clone, Copy, PartialEq)]
enum Side {
    Old,
    New,
}

/// One side of a row: its line number, text and word highlights (all `None` for a filler).
struct LineSide<'a> {
    number: Option<usize>,
    text: Option<&'a str>,
    highlights: &'a [Range<usize>],
    syntax: &'a [(Range<usize>, Token)],
}

fn side<'a>(diff: &'a DiffData, row: &'a Row, which: Side) -> LineSide<'a> {
    let (number, lines, highlights, syntax) = match which {
        Side::Old => (row.old, &diff.old_lines, &row.old_highlights, &diff.old_syntax),
        Side::New => (row.new, &diff.new_lines, &row.new_highlights, &diff.new_syntax),
    };
    let syntax = match (number, syntax) {
        (Some(n), Some(lines)) => lines.get(n).map(Vec::as_slice).unwrap_or(&[]),
        _ => &[],
    };
    LineSide { number, text: number.map(|n| lines[n].as_str()), highlights, syntax }
}

/// One half of a side-by-side row.
fn half(theme: &Theme, gutter: gpui::Pixels, line: LineSide, kind: RowKind, which: Side) -> impl IntoElement {
    let changed = match (kind, which) {
        (RowKind::Modify, _) => true,
        (RowKind::Delete, Side::Old) | (RowKind::Insert, Side::New) => true,
        _ => false,
    };
    let (line_bg, text_bg) = match which {
        Side::Old => (theme.diff_removed_line, theme.diff_removed_text),
        Side::New => (theme.diff_inserted_line, theme.diff_inserted_text),
    };
    let bg = if line.text.is_none() {
        Some(theme.diff_filler) // the other side has a line here; keep both columns aligned
    } else if changed {
        Some(line_bg)
    } else {
        None
    };

    div()
        .flex()
        .flex_1()
        .min_w_0()
        .h_full()
        .overflow_hidden()
        .when_some(bg, |d, bg| d.bg(bg))
        .child(line_number(theme, gutter, line.number))
        .child(code(theme, &line, text_bg))
}

fn inline_row(theme: &Theme, gutter: gpui::Pixels, diff: &DiffData, row: &Row) -> AnyElement {
    let (marker, bg, text_bg, line) = match row.kind {
        RowKind::Delete => ("−", Some(theme.diff_removed_line), theme.diff_removed_text, side(diff, row, Side::Old)),
        RowKind::Insert => ("+", Some(theme.diff_inserted_line), theme.diff_inserted_text, side(diff, row, Side::New)),
        _ => (" ", None, theme.diff_inserted_text, side(diff, row, Side::New)),
    };
    div()
        .flex()
        .h(px(ROW_HEIGHT))
        .w_full()
        .overflow_hidden()
        .when_some(bg, |d, bg| d.bg(bg))
        .child(line_number(theme, gutter, row.old))
        .child(line_number(theme, gutter, row.new))
        .child(div().flex_none().w(px(14.)).text_color(theme.line_number).child(marker))
        .child(code(theme, &line, text_bg))
        .into_any_element()
}

fn line_number(theme: &Theme, gutter: gpui::Pixels, number: Option<usize>) -> impl IntoElement {
    div()
        .flex()
        .flex_none()
        .justify_end()
        .w(gutter)
        .pr_3()
        .text_color(theme.line_number)
        .child(number.map(|n| (n + 1).to_string()).unwrap_or_default())
}

/// A line of code: syntax colors plus the stronger word-level diff backgrounds on top.
fn code(theme: &Theme, line: &LineSide, highlight_bg: Rgba) -> impl IntoElement {
    let content: AnyElement = match line.text {
        Some(text) => {
            let syntax_ranges: Vec<Range<usize>> = line.syntax.iter().map(|(r, _)| r.clone()).collect();
            let (expanded, word_ranges) = expand_tabs(text, line.highlights);
            let (_, syntax_ranges) = expand_tabs(text, &syntax_ranges);
            let word_style = HighlightStyle { background_color: Some(highlight_bg.into()), ..Default::default() };
            let syntax = syntax_ranges.into_iter().zip(line.syntax.iter()).map(|(range, (_, token))| {
                (range, HighlightStyle { color: Some(theme.token_color(*token).into()), ..Default::default() })
            });
            let highlights: Vec<_> =
                gpui::combine_highlights(syntax, word_ranges.into_iter().map(|r| (r, word_style))).collect();
            StyledText::new(SharedString::from(expanded)).with_highlights(highlights).into_any_element()
        }
        None => div().into_any_element(),
    };
    div()
        .flex_1()
        .min_w_0()
        .pr(px(RULER_WIDTH + 4.))
        .whitespace_nowrap()
        .overflow_hidden()
        .text_color(theme.code_fg)
        .child(content)
}

/// Replaces tabs with spaces up to the next tab stop, shifting the highlight ranges to match.
fn expand_tabs(text: &str, highlights: &[Range<usize>]) -> (String, Vec<Range<usize>>) {
    if !text.contains('\t') {
        return (text.to_string(), highlights.to_vec());
    }
    let mut out = String::with_capacity(text.len() + 8);
    // map[i] = position in `out` of byte i in `text` (plus one past the end).
    let mut map = Vec::with_capacity(text.len() + 1);
    let mut column = 0;
    for (i, ch) in text.char_indices() {
        while map.len() < i {
            map.push(out.len());
        }
        map.push(out.len());
        if ch == '\t' {
            let spaces = TAB_WIDTH - column % TAB_WIDTH;
            out.extend(std::iter::repeat_n(' ', spaces));
            column += spaces;
        } else {
            out.push(ch);
            column += 1;
        }
    }
    while map.len() <= text.len() {
        map.push(out.len());
    }
    let highlights = highlights.iter().map(|r| map[r.start]..map[r.end]).collect();
    (out, highlights)
}

fn message(theme: &Theme, title: &str, detail: Option<&str>) -> impl IntoElement {
    div()
        .flex()
        .flex_col()
        .flex_1()
        .items_center()
        .justify_center()
        .gap_1()
        .child(div().text_size(px(16.)).text_color(theme.description).child(title.to_string()))
        .when_some(detail, |d, detail| {
            d.child(div().text_size(px(12.)).text_color(theme.disabled).child(detail.to_string()))
        })
}

#[cfg(test)]
mod tests {
    use super::expand_tabs;

    #[test]
    fn expands_tabs_to_tab_stops_and_shifts_highlights() {
        let (text, ranges) = expand_tabs("\tab\tc", &[1..3, 4..5]);
        assert_eq!(text, "    ab  c");
        assert_eq!(ranges, [4..6, 8..9]);
    }

    #[test]
    fn leaves_text_without_tabs_alone() {
        let (text, ranges) = expand_tabs("let x = 1;", &[4..5]);
        assert_eq!((text.as_str(), ranges), ("let x = 1;", vec![4..5]));
    }
}
