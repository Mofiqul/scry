//! The diff editor (spec Article 8): side-by-side or inline rows with line numbers, VS Code's diff
//! colors, syntax and word-level highlights, folded unchanged regions, change navigation, an
//! overview ruler, and a cursor and selection that an extension's keys move (vim, spec 10.2, 13.3).
//! Only visible rows are drawn (virtualized list), so large files scroll smoothly.

use std::collections::HashSet;
use std::ops::Range;
use std::sync::Arc;

use gpui::{
    AnyElement, ClipboardItem, Context, FocusHandle, HighlightStyle, IntoElement, KeyDownEvent, Render,
    Rgba, ScrollStrategy, SharedString, StyledText, UniformListScrollHandle, Window, canvas, div, prelude::*, px,
    relative, uniform_list,
};
use scry_core::{DisplayRow, FOLD_CONTEXT, FileDiff, LineSpans, Row, RowKind, Token, fold_unchanged};

use crate::actions::{CloseTab, ShowInline, ShowSideBySide};
use crate::extensions::{Extensions, Position, Selection, SelectionCause, SurfaceKind};
use crate::icons::{self, icon};
use crate::project::DiffMode;
use crate::settings::Fonts;
use crate::theme::Theme;

const TAB_WIDTH: usize = 4;
const RULER_WIDTH: f32 = 10.0;
/// The gap between the two sides of a side-by-side diff, where the ribbons are drawn.
const RIBBON_WIDTH: f32 = 26.0;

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

pub enum DiffViewEvent {
    /// Open the file at this 1-based new-side line (double-click, Enter / `o`, `:e`).
    OpenAt(usize),
    /// A short status-bar message (copied lines, search misses, unknown commands), and whether
    /// it's an error.
    Message(String, bool),
}

impl gpui::EventEmitter<DiffViewEvent> for DiffView {}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Side {
    Old,
    New,
}

/// One change block's connector between the sides: from its start row, `left` rows have an old
/// line and `right` rows have a new line (the rest are fillers keeping the sides aligned).
#[derive(Clone, Copy, Debug, PartialEq)]
struct Ribbon {
    start: usize,
    left: usize,
    right: usize,
}

pub struct DiffView {
    content: DiffContent,
    ribbons: Vec<Ribbon>,
    mode: DiffMode,
    rows: Vec<DisplayRow>,
    /// Display-row indexes where a block of changes starts (targets for ]c / [c).
    change_starts: Vec<usize>,
    current_change: Option<usize>,
    expanded: HashSet<usize>,
    expand_all: bool,
    scroll: UniformListScrollHandle,
    focus: FocusHandle,
    /// The cursor: a display row and a byte column on the active side.
    cursor: Position,
    /// The extension's selection (vim's Visual mode), drawn row by row.
    selections: Vec<Selection>,
    /// The extension taking this view's keys (vim, spec 13.3), since it was opened here.
    ext_owner: Option<usize>,
    /// This view's surface id for extensions.
    ext_id: u64,
    /// The extension's status-bar badge and command line.
    ext_status: Option<crate::extensions::Status>,
    /// A key is being handled: a cursor the extension moves scrolls into view.
    in_key: bool,
    /// The side the cursor is on in side-by-side mode.
    active_side: Side,
    /// Horizontal scroll of the code (both sides together), in pixels.
    h_scroll: f32,
    /// Monospace character width, measured from the font.
    char_width: f32,
    /// Row height for the configured code font size (see `Fonts::diff_row_height`).
    row_height: f32,
    /// Longest line, in columns (tabs expanded).
    max_columns: usize,
    /// Width of the line-number gutter and of the list, from the last frame.
    gutter_width: f32,
    list_width: f32,
}

/// The lines the cursor moves over: the active side of each display row.
struct ViewBuffer<'a> {
    rows: &'a [DisplayRow],
    data: Option<&'a DiffData>,
    mode: DiffMode,
    side: Side,
}

impl ViewBuffer<'_> {
    fn line_count(&self) -> usize {
        if self.data.is_some() { self.rows.len() } else { 0 }
    }

    /// `None` for rows without text on this side (fillers, folds).
    fn line(&self, row: usize) -> Option<&str> {
        let data = self.data?;
        let DisplayRow::Line(row) = self.rows.get(row)? else { return None };
        let (number, lines) = match (self.mode, self.side) {
            // Inline rows carry one side each: removed lines are old, everything else new.
            (DiffMode::Inline, _) if row.kind == RowKind::Delete => (row.old, &data.old_lines),
            (DiffMode::Inline, _) => (row.new, &data.new_lines),
            (DiffMode::SideBySide, Side::Old) => (row.old, &data.old_lines),
            (DiffMode::SideBySide, Side::New) => (row.new, &data.new_lines),
        };
        number.map(|n| lines[n].as_str())
    }
}

impl DiffView {
    pub fn new(cx: &mut Context<Self>) -> Self {
        Self {
            content: DiffContent::Empty,
            ribbons: Vec::new(),
            mode: DiffMode::SideBySide,
            rows: Vec::new(),
            change_starts: Vec::new(),
            current_change: None,
            expanded: HashSet::new(),
            expand_all: false,
            scroll: UniformListScrollHandle::new(),
            focus: cx.focus_handle(),
            cursor: Position::default(),
            selections: Vec::new(),
            ext_owner: None,
            ext_id: cx.entity_id().as_u64(),
            ext_status: None,
            in_key: false,
            active_side: Side::New,
            h_scroll: 0.0,
            char_width: 7.2,
            row_height: Fonts::default().diff_row_height(),
            max_columns: 0,
            gutter_width: 40.0,
            list_width: 600.0,
        }
    }

    /// Width of the visible code column (one side in side-by-side mode).
    fn code_width(&self) -> f32 {
        let column = match self.mode {
            DiffMode::SideBySide => (self.list_width - RIBBON_WIDTH) / 2.0 - self.gutter_width,
            DiffMode::Inline => self.list_width - 2.0 * self.gutter_width - 14.0,
        };
        (column - RULER_WIDTH - 4.0).max(40.0)
    }

    fn max_h_scroll(&self) -> f32 {
        (self.max_columns as f32 * self.char_width - self.code_width() + self.char_width * 2.0).max(0.0)
    }

    fn set_h_scroll(&mut self, value: f32) {
        self.h_scroll = value.clamp(0.0, self.max_h_scroll());
    }

    /// Scrolls sideways just enough to show the cursor.
    fn reveal_cursor_column(&mut self) {
        let Some(data) = self.data() else { return };
        let buf = ViewBuffer { rows: &self.rows, data: Some(&data), mode: self.mode, side: self.active_side };
        let Some(line) = buf.line(self.cursor.row) else { return };
        let column = display_columns(&line[..self.cursor.col.min(line.len())]);
        let x = column as f32 * self.char_width;
        let width = self.code_width();
        if x < self.h_scroll {
            self.set_h_scroll(x - self.char_width * 4.0);
        } else if x + self.char_width > self.h_scroll + width {
            self.set_h_scroll(x + self.char_width * 5.0 - width);
        }
    }

    fn update_max_columns(&mut self) {
        self.max_columns = match &self.content {
            DiffContent::Diff(data) => {
                data.old_lines.iter().chain(data.new_lines.iter()).map(|l| display_columns(l)).max().unwrap_or(0)
            }
            _ => 0,
        };
    }

    fn on_scroll_wheel(&mut self, event: &gpui::ScrollEvent, _: &mut Window, cx: &mut Context<Self>) {
        let dx = f32::from(event.delta.pixel_delta(px(self.row_height)).x);
        if dx != 0.0 && self.max_columns > 0 {
            let before = self.h_scroll;
            self.set_h_scroll(self.h_scroll - dx);
            if self.h_scroll != before {
                cx.notify();
            }
        }
    }

    fn data(&self) -> Option<Arc<DiffData>> {
        match &self.content {
            DiffContent::Diff(data) => Some(data.clone()),
            _ => None,
        }
    }

    /// An extension has this view's keys: its cursor is drawn.
    fn ext_keys(&self) -> bool {
        self.ext_owner.is_some()
    }

    /// Shows a new file (or state), with the cursor on its first change.
    pub fn set_content(&mut self, content: DiffContent, cx: &mut Context<Self>) {
        self.content = content;
        self.h_scroll = 0.0;
        self.update_max_columns();
        self.expanded.clear();
        self.expand_all = false;
        self.rebuild();
        self.current_change = None;
        // A new file: the cursor at the top (or the first change), and the extension starts over
        // there (vim: Normal mode; the last search is kept, like vim).
        self.cursor = Position::default();
        self.selections.clear();
        if let Some(&first) = self.change_starts.first() {
            self.current_change = Some(0);
            self.set_cursor_row(first);
            self.scroll.scroll_to_item(first.saturating_sub(FOLD_CONTEXT), ScrollStrategy::Top);
        } else {
            self.scroll.scroll_to_item(0, ScrollStrategy::Top);
        }
        self.sync_extension(cx);
        self.with_ext(None, cx, |host, owner, id, surface| host.selection_changed(owner, id, surface, SelectionCause::Reset));
        cx.notify();
    }

    /// Replaces the diff after a live change without moving the view: scroll position, open folds,
    /// the cursor's line and the current change are kept when possible.
    pub fn update_content(&mut self, content: DiffContent, cx: &mut Context<Self>) {
        let was_diff = matches!(self.content, DiffContent::Diff(_));
        let cursor_line = self.cursor_new_line();
        self.content = content;
        self.update_max_columns();
        self.set_h_scroll(self.h_scroll);
        self.rebuild();
        if !was_diff {
            if let Some(&first) = self.change_starts.first() {
                self.current_change = Some(0);
                self.set_cursor_row(first);
                self.scroll.scroll_to_item(first.saturating_sub(FOLD_CONTEXT), ScrollStrategy::Top);
            }
        } else if let Some(line) = cursor_line {
            self.relocate_cursor(line);
        }
        self.clamp_cursor();
        self.cursor_moved(cx);
        cx.notify();
    }

    pub fn set_mode(&mut self, mode: DiffMode, cx: &mut Context<Self>) {
        if mode != self.mode {
            let cursor_line = self.cursor_new_line();
            self.mode = mode;
            self.expanded.clear();
            self.expand_all = false;
            self.rebuild();
            if let Some(line) = cursor_line {
                self.relocate_cursor(line);
            }
            self.scroll.scroll_to_item(self.cursor.row, ScrollStrategy::Center);
            self.cursor_moved(cx);
            cx.notify();
        }
    }

    pub fn focus(&self, window: &mut Window, cx: &mut gpui::App) {
        window.focus(&self.focus, cx);
    }

    pub fn is_focused(&self, window: &Window) -> bool {
        self.focus.is_focused(window)
    }

    /// The extension's status-bar badge and command line (vim's mode), while it has the keys.
    pub fn ext_status(&self) -> Option<&crate::extensions::Status> {
        self.ext_owner.and(self.ext_status.as_ref())
    }

    /// The 1-based new-side line to open in the editor: the cursor's line with vim keys,
    /// otherwise the current change.
    pub fn current_line(&self) -> Option<usize> {
        if self.rows.is_empty() {
            return None;
        }
        self.cursor_new_line().or_else(|| {
            let row = *self.change_starts.get(self.current_change?)?;
            self.new_line_near(row)
        })
    }

    fn cursor_new_line(&self) -> Option<usize> {
        (!self.rows.is_empty()).then(|| self.new_line_near(self.cursor.row.min(self.rows.len() - 1))).flatten()
    }

    /// The new-side line at display row `index`; for a deleted line, the next line that exists on
    /// the new side (or the previous one at the end of the file). 1-based.
    fn new_line_near(&self, index: usize) -> Option<usize> {
        let new_line = |r: &DisplayRow| match r {
            DisplayRow::Line(row) => row.new,
            DisplayRow::Fold { .. } => None,
        };
        let index = index.min(self.rows.len());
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
        self.jump_changes(1, true, cx);
    }

    pub fn previous_change(&mut self, cx: &mut Context<Self>) {
        self.jump_changes(1, false, cx);
    }

    /// `]c` / `[c` (with a count), F7, the breadcrumb arrows: from the cursor to the next change.
    fn jump_changes(&mut self, count: usize, forward: bool, cx: &mut Context<Self>) {
        if self.change_starts.is_empty() {
            return;
        }
        let row = self.cursor.row;
        let mut index = if forward {
            self.change_starts.iter().position(|&s| s > row).unwrap_or(self.change_starts.len() - 1)
        } else {
            self.change_starts.iter().rposition(|&s| s < row).unwrap_or(0)
        };
        for _ in 1..count {
            index = if forward { (index + 1).min(self.change_starts.len() - 1) } else { index.saturating_sub(1) };
        }
        self.current_change = Some(index);
        let target = self.change_starts[index];
        self.set_cursor_row(target);
        self.scroll.scroll_to_item(target, ScrollStrategy::Center);
        self.cursor_moved(cx);
        cx.notify();
    }

    fn buffer<'a>(&'a self, data: Option<&'a DiffData>) -> ViewBuffer<'a> {
        ViewBuffer { rows: &self.rows, data, mode: self.mode, side: self.active_side }
    }

    /// The cursor to a row's first non-blank character.
    fn set_cursor_row(&mut self, row: usize) {
        let data = self.data();
        let buf = ViewBuffer { rows: &self.rows, data: data.as_deref(), mode: self.mode, side: self.active_side };
        let col = buf.line(row).map_or(0, |l| l.find(|c: char| !c.is_whitespace()).unwrap_or(0));
        self.cursor = Position::new(row, col);
        self.clamp_cursor();
    }

    /// Keeps the cursor on a row, on a character of its line (after the content changed).
    fn clamp_cursor(&mut self) {
        let data = self.data();
        let buf = ViewBuffer { rows: &self.rows, data: data.as_deref(), mode: self.mode, side: self.active_side };
        self.cursor = clamp(&buf, self.cursor);
    }

    /// Puts the cursor back on new-side line `line` after the rows changed (folds, mode, live update).
    fn relocate_cursor(&mut self, line: usize) {
        let target = self
            .rows
            .iter()
            .position(|r| matches!(r, DisplayRow::Line(row) if row.new == Some(line - 1)))
            .or_else(|| self.rows.iter().position(|r| matches!(r, DisplayRow::Line(row) if row.new.is_some_and(|n| n + 1 >= line))));
        if let Some(row) = target {
            self.cursor.row = row;
            self.clamp_cursor();
        }
        self.sync_current_change();
    }

    /// The breadcrumb's "change n of m" follows the cursor.
    fn sync_current_change(&mut self) {
        let row = self.cursor.row;
        if !self.change_starts.is_empty() {
            self.current_change = Some(self.change_starts.iter().rposition(|&s| s <= row).unwrap_or(0));
        }
    }

    fn rebuild(&mut self) {
        self.rows = match &self.content {
            DiffContent::Diff(diff) => {
                let rows = match self.mode {
                    DiffMode::SideBySide => diff.side_by_side(),
                    DiffMode::Inline => diff.inline(),
                };
                if self.expand_all {
                    rows.into_iter().map(DisplayRow::Line).collect()
                } else {
                    fold_unchanged(rows, FOLD_CONTEXT, &self.expanded)
                }
            }
            _ => Vec::new(),
        };
        let is_change = |r: &DisplayRow| matches!(r, DisplayRow::Line(row) if row.kind != RowKind::Equal);
        self.change_starts = (0..self.rows.len())
            .filter(|&i| is_change(&self.rows[i]) && (i == 0 || !is_change(&self.rows[i - 1])))
            .collect();
        self.ribbons = self
            .change_starts
            .iter()
            .map(|&start| {
                let block = self.rows[start..].iter().take_while(|r| is_change(r));
                let (mut left, mut right) = (0, 0);
                for row in block {
                    if let DisplayRow::Line(row) = row {
                        left += row.old.is_some() as usize;
                        right += row.new.is_some() as usize;
                    }
                }
                Ribbon { start, left, right }
            })
            .collect();
        if let Some(current) = self.current_change {
            self.current_change = (current < self.change_starts.len()).then_some(current);
        }
    }

    fn expand(&mut self, fold_start: usize, cx: &mut Context<Self>) {
        let cursor_line = self.cursor_new_line();
        self.expanded.insert(fold_start);
        self.rebuild();
        if let Some(line) = cursor_line {
            self.relocate_cursor(line);
        }
        self.cursor_moved(cx);
        cx.notify();
    }

    /// `:N`: the cursor to new-side line N, opening the fold that hides it if needed.
    fn go_to_line(&mut self, line: usize, cx: &mut Context<Self>) {
        let Some(data) = self.data() else { return };
        let line = line.clamp(1, data.new_lines.len().max(1));
        let unfolded = match self.mode {
            DiffMode::SideBySide => data.side_by_side(),
            DiffMode::Inline => data.inline(),
        };
        if let Some(index) = unfolded.iter().position(|r| r.new == Some(line - 1)) {
            let hiding = self.rows.iter().find_map(|r| match r {
                DisplayRow::Fold { start, hidden } if (*start..start + hidden).contains(&index) => Some(*start),
                _ => None,
            });
            if let Some(start) = hiding {
                self.expanded.insert(start);
                self.rebuild();
            }
        }
        self.relocate_cursor(line);
        // Like vim's `:N`: first non-blank character of the line.
        self.set_cursor_row(self.cursor.row);
        self.scroll.scroll_to_item(self.cursor.row, ScrollStrategy::Center);
        self.cursor_moved(cx);
        cx.notify();
    }

    // MARK: Extensions (spec 13.3)

    /// The settings changed: the extension may have been turned on or off.
    pub fn settings_changed(&mut self, cx: &mut Context<Self>) {
        self.sync_extension(cx);
        cx.notify();
    }

    /// Gives this view's keys to the extension that takes them now, or back to the view.
    fn sync_extension(&mut self, cx: &mut Context<Self>) {
        let owner = Extensions::owner(SurfaceKind::DiffView, cx);
        if owner == self.ext_owner {
            return;
        }
        if let Some(old) = self.ext_owner.take() {
            Extensions::get(cx).borrow_mut().surface_closed(old, self.ext_id);
            self.release_extension();
        }
        if let Some(owner) = owner {
            self.ext_owner = Some(owner);
            self.with_ext(None, cx, |host, owner, id, surface| host.surface_opened(owner, id, surface));
        }
        cx.notify();
    }

    fn release_extension(&mut self) {
        self.ext_owner = None;
        self.ext_status = None;
        self.selections.clear();
    }

    /// Calls the extension with this view as its surface, then runs the commands it asked for
    /// (only with a window: the calls made without one, on new content or a moved cursor, ask for
    /// none). `None` when no extension has the keys, or it stopped.
    fn with_ext<R>(
        &mut self,
        window: Option<&mut Window>,
        cx: &mut Context<Self>,
        call: impl FnOnce(&mut crate::extensions::Host, usize, u64, &mut dyn scry_ext::Surface) -> Option<scry_ext::Outcome<R>>,
    ) -> Option<R> {
        let owner = self.ext_owner?;
        let host = Extensions::get(cx);
        let outcome = {
            let mut surface = DiffSurface { view: self, cx };
            let mut host = host.borrow_mut();
            call(&mut host, owner, surface.view.ext_id, &mut surface)
        };
        self.in_key = false;
        for note in Extensions::take_notes(cx) {
            cx.emit(DiffViewEvent::Message(note, true));
        }
        let Some(outcome) = outcome else {
            self.release_extension();
            return None;
        };
        if let Some(window) = window {
            for command in outcome.commands {
                self.run_command(command, window, cx);
            }
        }
        Some(outcome.value)
    }

    /// The view moved the cursor (next change, a fold, new rows): the extension follows.
    fn cursor_moved(&mut self, cx: &mut Context<Self>) {
        self.with_ext(None, cx, |host, owner, id, surface| host.selection_changed(owner, id, surface, SelectionCause::Moved));
    }

    fn on_key_down(&mut self, event: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        self.sync_extension(cx);
        if !self.ext_keys() {
            return;
        }
        let key = crate::extensions::key_event(&event.keystroke);
        self.in_key = true;
        if self.with_ext(Some(window), cx, |host, owner, id, surface| host.key(owner, id, surface, &key)) == Some(true) {
            cx.stop_propagation();
        }
        cx.notify();
    }

    /// The selected bytes on display row `index`, for drawing.
    fn selection_on(&self, index: usize, buf: &ViewBuffer) -> Option<Range<usize>> {
        let len = buf.line(index).map_or(0, str::len);
        self.selections.iter().find(|s| s.start.row <= index && index <= s.end.row).map(|s| {
            let from = if index == s.start.row { s.start.col } else { 0 };
            let to = if index == s.end.row { s.end.col } else { len };
            from.min(len)..to.min(len)
        })
    }

    /// A command an extension asked for (spec 13.5): this view's own, else the app's.
    fn run_command(&mut self, command: crate::extensions::Command, window: &mut Window, cx: &mut Context<Self>) {
        match command.id.as_str() {
            "diff.next-change" => self.jump_changes(command.count(), true, cx),
            "diff.previous-change" => self.jump_changes(command.count(), false, cx),
            "diff.open-fold" | "diff.toggle-fold" => {
                if let Some(DisplayRow::Fold { start, .. }) = self.rows.get(self.cursor.row).cloned() {
                    self.expand(start, cx);
                } else if command.id == "diff.toggle-fold" {
                    self.close_folds(cx);
                }
            }
            "diff.close-folds" => self.close_folds(cx),
            "diff.open-all-folds" => {
                let cursor_line = self.cursor_new_line();
                self.expand_all = true;
                self.rebuild();
                if let Some(line) = cursor_line {
                    self.relocate_cursor(line);
                }
                self.cursor_moved(cx);
            }
            "diff.open-at-cursor" => {
                if let Some(line) = self.cursor_new_line() {
                    cx.emit(DiffViewEvent::OpenAt(line));
                }
            }
            "diff.switch-side" => {
                if self.mode == DiffMode::SideBySide {
                    self.active_side = if self.active_side == Side::New { Side::Old } else { Side::New };
                    self.clamp_cursor();
                    self.cursor_moved(cx);
                }
            }
            "diff.inline" => window.dispatch_action(Box::new(ShowInline), cx),
            "diff.side-by-side" => window.dispatch_action(Box::new(ShowSideBySide), cx),
            "surface.close" => window.dispatch_action(Box::new(CloseTab), cx),
            "surface.go-to-line" => self.go_to_line(command.count(), cx),
            _ => match crate::extensions::global_action(&command) {
                Some(action) => window.dispatch_action(action, cx),
                None => cx.emit(DiffViewEvent::Message(format!("Not a command: {}", command.id), true)),
            },
        }
        cx.notify();
    }

    fn close_folds(&mut self, cx: &mut Context<Self>) {
        let cursor_line = self.cursor_new_line();
        self.expanded.clear();
        self.expand_all = false;
        self.rebuild();
        if let Some(line) = cursor_line {
            self.relocate_cursor(line);
        }
        self.scroll.scroll_to_item(self.cursor.row, ScrollStrategy::Center);
        self.cursor_moved(cx);
    }
}

/// A position kept on a row, on a character of its line (or the line's end when it's empty).
fn clamp(buf: &ViewBuffer, p: Position) -> Position {
    let row = p.row.min(buf.line_count().saturating_sub(1));
    let line = buf.line(row).unwrap_or("");
    let mut col = p.col.min(line.len());
    // On a character: not past the last one, and on its first byte.
    if col >= line.len() {
        col = line.char_indices().next_back().map_or(0, |(i, _)| i);
    }
    while !line.is_char_boundary(col) {
        col -= 1;
    }
    Position::new(row, col)
}

/// A diff view as an extension sees it (spec 13.3): read-only text, a cursor and selections.
struct DiffSurface<'a, 'b> {
    view: &'a mut DiffView,
    cx: &'a mut Context<'b, DiffView>,
}

impl DiffSurface<'_, '_> {
    fn with_buffer<R>(&self, f: impl FnOnce(&ViewBuffer) -> R) -> R {
        let data = self.view.data();
        f(&self.view.buffer(data.as_deref()))
    }
}

impl scry_ext::Surface for DiffSurface<'_, '_> {
    fn kind(&self) -> SurfaceKind {
        SurfaceKind::DiffView
    }

    fn line_count(&mut self) -> usize {
        self.with_buffer(|buf| buf.line_count())
    }

    fn line(&mut self, row: usize) -> Option<String> {
        self.with_buffer(|buf| buf.line(row).map(str::to_string))
    }

    fn text(&mut self) -> String {
        self.with_buffer(|buf| (0..buf.line_count()).map(|row| buf.line(row).unwrap_or("")).collect::<Vec<_>>().join("\n"))
    }

    fn page_rows(&mut self) -> usize {
        let height = f32::from(self.view.scroll.0.borrow().base_handle.bounds().size.height);
        ((height / self.view.row_height) as usize).max(1)
    }

    fn selections(&mut self) -> Vec<Selection> {
        self.view.selections.clone()
    }

    fn caret(&mut self) -> Position {
        self.view.cursor
    }

    fn set_selections(&mut self, selections: Vec<Selection>, caret: Position, _style: crate::extensions::CursorStyle) {
        let view = &mut *self.view;
        view.selections = selections;
        view.cursor = caret;
        view.clamp_cursor();
        // Moved by a key: keep it in view, and the breadcrumb's change with it.
        if view.in_key {
            view.scroll.scroll_to_item(view.cursor.row, ScrollStrategy::Top);
            view.reveal_cursor_column();
            view.sync_current_change();
        }
        self.cx.notify();
    }

    /// Diffs are read-only.
    fn edit(&mut self, _start: Position, _end: Position, _text: String) {}

    fn set_typing(&mut self, _on: bool) {}

    fn typing(&mut self) -> bool {
        false
    }

    fn clipboard_read(&mut self) -> Option<String> {
        self.cx.read_from_clipboard().and_then(|item| item.text())
    }

    fn clipboard_write(&mut self, text: String) {
        self.cx.write_to_clipboard(ClipboardItem::new_string(text));
    }

    fn set_status(&mut self, status: crate::extensions::Status) {
        self.view.ext_status = Some(status);
        self.cx.notify();
    }

    fn message(&mut self, text: String, error: bool) {
        self.cx.emit(DiffViewEvent::Message(text, error));
    }
}

impl Render for DiffView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        crate::frame_counter::rendered("DiffView");
        let theme = Theme::get(cx).clone();
        let vim_on = self.ext_keys();
        let root = div()
            .id("diff-view")
            // `ext_keys`: an extension has the keys, so the view's own plain-key bindings are off.
            .key_context(if vim_on { "DiffView ext_keys" } else { "DiffView" })
            .track_focus(&self.focus)
            .on_key_down(cx.listener(Self::on_key_down))
            .on_scroll(cx.listener(Self::on_scroll_wheel))
            .on_click(cx.listener(|this, _, window, cx| window.focus(&this.focus, cx)))
            .relative()
            .flex()
            .flex_col()
            .size_full() // cached view: laid out as its own root
            .min_h_0()
            .bg(theme.editor);

        let diff = match &self.content {
            DiffContent::Diff(diff) => diff.clone(),
            DiffContent::Empty => {
                return root.child(message(&theme, "No editor open", Some("Open a file from the Explorer, or a change from Source Control to see its diff.")));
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

        let fonts = Fonts::get(cx).clone();
        let font_id = window.text_system().resolve_font(&gpui::font(fonts.code.clone()));
        if let Ok(advance) = window.text_system().advance(font_id, px(fonts.code_size), 'm') {
            self.char_width = f32::from(advance.width);
        }
        self.row_height = fonts.diff_row_height();

        // Gutter wide enough for the largest line number.
        let digits = diff.old_lines.len().max(diff.new_lines.len()).max(1).to_string().len();
        let gutter = px(digits as f32 * self.char_width * 1.05 + 18.);
        let mode = self.mode;
        let focused = self.focus.is_focused(window);
        self.gutter_width = f32::from(gutter);
        self.list_width = f32::from(self.scroll.0.borrow().base_handle.bounds().size.width).max(100.0);
        let scroll_x = self.h_scroll;

        let list = uniform_list(
            "diff-rows",
            self.rows.len(),
            cx.processor(move |this, range: Range<usize>, _window, cx| {
                let theme = Theme::get(cx).clone();
                range
                    .map(|i| this.render_row(i, &diff, mode, gutter, vim_on, focused, scroll_x, &theme, cx))
                    .collect::<Vec<_>>()
            }),
        )
        .track_scroll(&self.scroll)
        .flex_1()
        .font(fonts.code_font())
        .text_size(px(fonts.code_size));
        // Sideways swipes scroll the code horizontally (handled above), not the list vertically.
        let mut list = list;
        list.style().restrict_scroll_to_axis = Some(true);

        let root = root.child(list).child(self.render_ruler(&theme));
        if self.mode == DiffMode::SideBySide {
            root.child(self.render_ribbons(&theme))
        } else {
            root
        }
    }
}

/// Cursor and selection to draw on one line.
#[derive(Default, Clone)]
struct Decor {
    cursor: Option<usize>,
    selection: Option<Range<usize>>,
    cursor_line: bool,
    /// Dimmed when the diff doesn't have keyboard focus.
    focused: bool,
    /// Horizontal scroll, in pixels.
    scroll_x: f32,
}

impl DiffView {
    #[allow(clippy::too_many_arguments)]
    fn render_row(
        &self,
        index: usize,
        diff: &DiffData,
        mode: DiffMode,
        gutter: gpui::Pixels,
        vim_on: bool,
        focused: bool,
        scroll_x: f32,
        theme: &Theme,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let on_cursor_row = vim_on && self.cursor.row == index;
        let decor = if vim_on {
            let buf = self.buffer(Some(diff));
            Decor {
                cursor: on_cursor_row.then_some(self.cursor.col),
                selection: self.selection_on(index, &buf),
                cursor_line: on_cursor_row,
                focused,
                scroll_x,
            }
        } else {
            Decor { scroll_x, ..Decor::default() }
        };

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
                    .h(px(self.row_height))
                    .pl(gutter)
                    .bg(theme.diff_fold_bg)
                    .when(on_cursor_row, |d| d.border_1().border_color(if focused { theme.cursor } else { theme.line_number }))
                    .text_color(theme.description)
                    .cursor_pointer()
                    .hover(|s| s.text_color(theme.foreground))
                    .child(icon(icons::ELLIPSIS, 14.).text_color(theme.description))
                    .child(label)
                    .when(on_cursor_row, |d| d.child(div().text_color(theme.disabled).child("zo to open")))
                    .on_click(cx.listener(move |this, _, _, cx| this.expand(start, cx)))
                    .into_any_element();
            }
        };

        let content = match mode {
            DiffMode::SideBySide => {
                let plain = Decor { scroll_x, ..Decor::default() };
                let (old_decor, new_decor) = match self.active_side {
                    Side::Old => (decor, plain),
                    Side::New => (plain, decor),
                };
                div()
                    .flex()
                    .h(px(self.row_height))
                    .w_full()
                    .child(half(theme, gutter, side(diff, row, Side::Old), row.kind, Side::Old, old_decor))
                    // The gap between the sides; the ribbons are painted over it (see `render_ribbons`).
                    .child(div().flex_none().w(px(RIBBON_WIDTH)).h_full().border_l_1().border_r_1().border_color(theme.card_border))
                    .child(half(theme, gutter, side(diff, row, Side::New), row.kind, Side::New, new_decor))
                    .into_any_element()
            }
            DiffMode::Inline => inline_row(theme, gutter, diff, row, decor, self.row_height),
        };
        // Click: cursor to this row. Double-click: open the file there.
        div()
            .id(("diff-row", index))
            .child(content)
            .on_click(cx.listener(move |this, event: &gpui::ClickEvent, window, cx| {
                window.focus(&this.focus, cx);
                if event.click_count() == 2 {
                    if let Some(line) = this.new_line_near(index) {
                        cx.emit(DiffViewEvent::OpenAt(line));
                    }
                } else {
                    this.set_cursor_row(index);
                    this.sync_current_change();
                    cx.notify();
                }
            }))
            .into_any_element()
    }

    /// Curved connectors between the sides, one per change block (green: added, red: removed,
    /// amber: changed), joining the block's lines on the left to its lines on the right. Painted
    /// over the gap column and moved with the list's scroll position.
    fn render_ribbons(&self, theme: &Theme) -> impl IntoElement {
        let ribbons = self.ribbons.clone();
        let row_height = self.row_height;
        let scroll = self.scroll.clone();
        let colors = (theme.git_added, theme.git_deleted, theme.git_modified);
        canvas(
            |_, _, _| {},
            move |bounds, _, window, _| {
                let offset = f32::from(scroll.0.borrow().base_handle.offset().y);
                let top = f32::from(bounds.top());
                let bottom = f32::from(bounds.bottom());
                let (x0, x1) = (bounds.left() + px(1.), bounds.right() - px(1.));
                let mid = bounds.left() + bounds.size.width / 2.;
                window.with_content_mask(Some(gpui::ContentMask { bounds }), |window| {
                    for ribbon in &ribbons {
                        let y0 = top + offset + ribbon.start as f32 * row_height;
                        let y_left = y0 + ribbon.left as f32 * row_height;
                        let y_right = y0 + ribbon.right as f32 * row_height;
                        if y_left.max(y_right) < top || y0 > bottom {
                            continue; // off screen
                        }
                        let color = match (ribbon.left, ribbon.right) {
                            (0, _) => colors.0,
                            (_, 0) => colors.1,
                            _ => colors.2,
                        };
                        let mut path = gpui::PathBuilder::fill();
                        path.move_to(gpui::point(x0, px(y0)));
                        path.line_to(gpui::point(x1, px(y0)));
                        path.line_to(gpui::point(x1, px(y_right)));
                        // An S-curve back from the right side's end to the left side's end.
                        path.cubic_bezier_to(gpui::point(x0, px(y_left)), gpui::point(mid, px(y_right)), gpui::point(mid, px(y_left)));
                        path.close();
                        if let Ok(path) = path.build() {
                            window.paint_path(path, gpui::Hsla::from(color).opacity(0.35));
                        }
                    }
                });
            },
        )
        .absolute()
        .top_0()
        .bottom_0()
        .left(relative(0.5))
        .ml(px(-RIBBON_WIDTH / 2.))
        .w(px(RIBBON_WIDTH))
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
fn half(theme: &Theme, gutter: gpui::Pixels, line: LineSide, kind: RowKind, which: Side, decor: Decor) -> impl IntoElement {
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
    } else if decor.cursor_line {
        Some(theme.cursor_line_bg)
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
        .child(line_number(theme, gutter, line.number, decor.cursor_line))
        .child(code(theme, &line, text_bg, &decor))
}

fn inline_row(theme: &Theme, gutter: gpui::Pixels, diff: &DiffData, row: &Row, decor: Decor, row_height: f32) -> AnyElement {
    let (marker, bg, text_bg, line) = match row.kind {
        RowKind::Delete => ("−", Some(theme.diff_removed_line), theme.diff_removed_text, side(diff, row, Side::Old)),
        RowKind::Insert => ("+", Some(theme.diff_inserted_line), theme.diff_inserted_text, side(diff, row, Side::New)),
        _ => (" ", decor.cursor_line.then_some(theme.cursor_line_bg), theme.diff_inserted_text, side(diff, row, Side::New)),
    };
    div()
        .flex()
        .h(px(row_height))
        .w_full()
        .overflow_hidden()
        .when_some(bg, |d, bg| d.bg(bg))
        .child(line_number(theme, gutter, row.old, decor.cursor_line))
        .child(line_number(theme, gutter, row.new, decor.cursor_line))
        .child(div().flex_none().w(px(14.)).text_color(theme.line_number).child(marker))
        .child(code(theme, &line, text_bg, &decor))
        .into_any_element()
}

fn line_number(theme: &Theme, gutter: gpui::Pixels, number: Option<usize>, current: bool) -> impl IntoElement {
    div()
        .flex()
        .flex_none()
        .justify_end()
        .w(gutter)
        .pr_3()
        .text_color(if current { theme.foreground } else { theme.line_number })
        .child(number.map(|n| (n + 1).to_string()).unwrap_or_default())
}

/// A line of code: syntax colors, the stronger word-level diff backgrounds, then the visual
/// selection and the block cursor on top.
fn code(theme: &Theme, line: &LineSide, highlight_bg: Rgba, decor: &Decor) -> impl IntoElement {
    let cursor_bg = if decor.focused { theme.cursor } else { theme.line_number };
    let content: AnyElement = match line.text {
        Some(text) if !text.is_empty() => {
            let syntax_ranges: Vec<Range<usize>> = line.syntax.iter().map(|(r, _)| r.clone()).collect();
            let (expanded, word_ranges) = expand_tabs(text, line.highlights);
            let (_, syntax_ranges) = expand_tabs(text, &syntax_ranges);
            let extra: Vec<Range<usize>> = decor
                .selection
                .iter()
                .cloned()
                .chain(decor.cursor.map(|c| {
                    let c = c.min(text.len());
                    c..text[c..].chars().next().map_or(c, |ch| c + ch.len_utf8())
                }))
                .collect();
            let (_, extra) = expand_tabs(text, &extra);

            let word_style = HighlightStyle { background_color: Some(highlight_bg.into()), ..Default::default() };
            let syntax = syntax_ranges.into_iter().zip(line.syntax.iter()).map(|(range, (_, token))| {
                (range, HighlightStyle { color: Some(theme.token_color(*token).into()), ..Default::default() })
            });
            let mut overlays: Vec<(Range<usize>, HighlightStyle)> =
                word_ranges.into_iter().map(|r| (r, word_style)).collect();
            let mut extra = extra.into_iter();
            if decor.selection.is_some() {
                if let Some(range) = extra.next() {
                    overlays.push((range, HighlightStyle { background_color: Some(theme.selection_bg.into()), ..Default::default() }));
                }
            }
            if let Some(range) = extra.next() {
                overlays.push((
                    range,
                    HighlightStyle {
                        background_color: Some(cursor_bg.into()),
                        color: Some(theme.card_bg.into()),
                        ..Default::default()
                    },
                ));
            }
            let highlights: Vec<_> = gpui::combine_highlights(syntax, overlays).collect();
            StyledText::new(SharedString::from(expanded)).with_highlights(highlights).into_any_element()
        }
        // Empty line or filler: draw the block cursor (or a selected line) as a box.
        _ if decor.cursor.is_some() => div().w(px(7.)).h(px(15.)).mt(px(2.)).bg(cursor_bg).into_any_element(),
        _ if decor.selection.is_some() => div().w(px(7.)).h_full().bg(theme.selection_bg).into_any_element(),
        _ => div().into_any_element(),
    };
    div()
        .flex_1()
        .min_w_0()
        .pr(px(RULER_WIDTH + 4.))
        .whitespace_nowrap()
        .overflow_hidden()
        .text_color(theme.code_fg)
        .child(div().ml(px(-decor.scroll_x)).child(content))
}

/// How many columns a line takes on screen (tabs to the next stop).
fn display_columns(text: &str) -> usize {
    text.chars().fold(0, |col, c| if c == '\t' { col + TAB_WIDTH - col % TAB_WIDTH } else { col + 1 })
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
    let highlights = highlights.iter().map(|r| map[r.start.min(text.len())]..map[r.end.min(text.len())]).collect();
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
    use super::*;
    use crate::settings::Settings;
    use gpui::{TestAppContext, VisualTestContext};

    /// A diff view in a test window, focused, showing `old` → `new`.
    fn diff_window(cx: &mut TestAppContext, old: &str, new: &str) -> (gpui::Entity<DiffView>, VisualTestContext) {
        cx.update(|cx| {
            cx.set_global(Theme::dark_2026());
            cx.set_global(Settings::defaults());
            crate::actions::bind_keys(cx);
            crate::extensions::init(cx);
        });
        let window = cx.add_window(|_, cx| DiffView::new(cx));
        let view = window.root(cx).unwrap();
        let data = Arc::new(DiffData { diff: FileDiff::compute(old, new), old_syntax: None, new_syntax: None });
        let mut vcx = VisualTestContext::from_window(window.into(), cx);
        view.update_in(&mut vcx, |v, window, cx| {
            v.set_content(DiffContent::Diff(data), cx);
            v.focus(window, cx);
        });
        vcx.run_until_parked();
        (view, vcx)
    }

    fn cursor(view: &gpui::Entity<DiffView>, cx: &mut VisualTestContext) -> (usize, usize) {
        view.read_with(cx, |v, _| (v.cursor.row, v.cursor.col))
    }

    const OLD: &str = "fn main() {\n    let a = 1;\n    let b = 2;\n}\n";
    const NEW: &str = "fn main() {\n    let a = 1;\n    let b = 3;\n}\n";

    #[gpui::test]
    fn cursor_starts_on_the_first_change(cx: &mut TestAppContext) {
        let (view, mut cx) = diff_window(cx, OLD, NEW);
        assert_eq!(cursor(&view, &mut cx), (2, 4), "row of `let b`, first non-blank");
    }

    #[gpui::test]
    fn keystrokes_move_the_cursor(cx: &mut TestAppContext) {
        let (view, mut cx) = diff_window(cx, OLD, NEW);
        cx.simulate_keystrokes("g g");
        assert_eq!(cursor(&view, &mut cx), (0, 0));
        cx.simulate_keystrokes("w w");
        assert_eq!(cursor(&view, &mut cx), (0, 7), "fn → main → (");
        cx.simulate_keystrokes("shift-g");
        assert_eq!(cursor(&view, &mut cx), (3, 0));
        cx.simulate_keystrokes("k $");
        assert_eq!(cursor(&view, &mut cx), (2, 13));
    }

    #[gpui::test]
    fn yank_copies_to_the_clipboard(cx: &mut TestAppContext) {
        let (_view, mut cx) = diff_window(cx, OLD, NEW);
        cx.simulate_keystrokes("y y");
        let copied = cx.read_from_clipboard().and_then(|item| item.text());
        assert_eq!(copied.as_deref(), Some("    let b = 3;\n"));
    }

    #[gpui::test]
    fn ctrl_w_switches_to_the_old_side(cx: &mut TestAppContext) {
        let (view, mut cx) = diff_window(cx, OLD, NEW);
        cx.simulate_keystrokes("ctrl-w l y y");
        assert_eq!(view.read_with(&cx, |v, _| v.active_side), Side::Old);
        let copied = cx.read_from_clipboard().and_then(|item| item.text());
        assert_eq!(copied.as_deref(), Some("    let b = 2;\n"));
    }

    #[gpui::test]
    fn command_line_shows_in_the_status_and_runs(cx: &mut TestAppContext) {
        let (view, mut cx) = diff_window(cx, OLD, NEW);
        cx.simulate_keystrokes("shift-;->: 1");
        let status = view.read_with(&cx, |v, _| v.ext_status().map(|s| (s.label.clone(), s.line.clone())));
        assert_eq!(status, Some(("COMMAND".to_string(), Some(":1".to_string()))));
        cx.simulate_keystrokes("enter");
        assert_eq!(cursor(&view, &mut cx), (0, 0), ":1 goes to line 1");
        assert_eq!(view.read_with(&cx, |v, _| v.ext_status().map(|s| (s.label.clone(), s.line.clone()))), Some(("NORMAL".to_string(), None)));
    }

    #[gpui::test]
    fn long_lines_scroll_sideways_to_follow_the_cursor(cx: &mut TestAppContext) {
        let long = format!("let s = \"{}\";", "x".repeat(600));
        let old = format!("a\n{long}\nb\n");
        let new = format!("a\n{long} // changed\nb\n");
        let (view, mut cx) = diff_window(cx, &old, &new);
        assert_eq!(view.read_with(&cx, |v, _| v.h_scroll), 0.0);

        cx.simulate_keystrokes("shift-4->$"); // `$`: end of the long line
        let at_end = view.read_with(&cx, |v, _| v.h_scroll);
        assert!(at_end > 1000.0, "scrolled to the end of the line: {at_end}");

        cx.simulate_keystrokes("0");
        assert_eq!(view.read_with(&cx, |v, _| v.h_scroll), 0.0);

        // A sideways swipe scrolls too, clamped to the line length.
        view.update_in(&mut cx, |v, window, cx| {
            let event = gpui::ScrollEvent {
                delta: gpui::ScrollDelta::Pixels(gpui::point(px(-120.), px(0.))),
                ..Default::default()
            };
            v.on_scroll_wheel(&event, window, cx);
        });
        assert_eq!(view.read_with(&cx, |v, _| v.h_scroll), 120.0);
    }

    #[gpui::test]
    fn ribbons_join_each_change_block_across_the_sides(cx: &mut TestAppContext) {
        // A 2-line → 1-line change, then a pure insertion.
        let old = "a\nold one\nold two\nb\nc\n";
        let new = "a\nnew\nb\nadded\nc\n";
        let (view, mut cx) = diff_window(cx, old, new);
        let ribbons = view.read_with(&cx, |v, _| v.ribbons.clone());
        assert_eq!(
            ribbons,
            [Ribbon { start: 1, left: 2, right: 1 }, Ribbon { start: 4, left: 0, right: 1 }],
            "2 old lines narrowing to 1 new line; an insertion fanning out from a point"
        );
        // Inline mode has no ribbons drawn, but the shapes still describe the blocks.
        view.update(&mut cx, |v, cx| v.set_mode(DiffMode::Inline, cx));
        assert_eq!(view.read_with(&cx, |v, _| v.mode), DiffMode::Inline);
    }

    #[gpui::test]
    fn search_finds_text(cx: &mut TestAppContext) {
        let (view, mut cx) = diff_window(cx, OLD, NEW);
        cx.simulate_keystrokes("g g / m a i n enter");
        assert_eq!(cursor(&view, &mut cx), (0, 3));
    }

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
