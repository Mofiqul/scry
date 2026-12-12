//! Quick Open (spec 9.4): VS Code's Go to File. ⌘P shows a search field over
//! the project's recently opened files; typing filters every file in the work tree fuzzily,
//! `:12` goes to a line, `@` to a symbol of the active file, and a pasted path opens directly.
//!
//! The matching ([`parse_query`], [`fuzzy`], [`match_file`]) is plain functions, tested without a
//! UI; [`QuickOpen`] is the box, and the project acts on its [`QuickOpenEvent`]s.

use std::ops::Range;
use std::path::{Path, PathBuf};
use std::rc::Rc;

use gpui::{
    AnyElement, Context, Entity, EventEmitter, FontWeight, HighlightStyle, Hsla, IntoElement, Render, ScrollStrategy,
    SharedString, StyledText, UniformListScrollHandle, Window, div, prelude::*, px, uniform_list,
};
use scry_core::lsp::lsp_types::SymbolKind;

use crate::card_tabs::{POPOVER_RADIUS, ROW_RADIUS};
use crate::actions::{ConfirmResult, DismissQuickOpen, SelectNextResult, SelectPreviousResult};
use crate::backend::Backend;
use crate::icons::{self, icon};
use crate::lsp::DocSymbol;
use crate::text_input::{Changed, TextInput};
use crate::theme::Theme;

/// Rows shown before the list scrolls.
const VISIBLE_ROWS: usize = 12;
const ROW_HEIGHT: f32 = 24.0;
/// Most file results listed (the best ones).
const MAX_RESULTS: usize = 300;
/// Recently opened files kept per project.
pub const MAX_RECENT: usize = 50;

// MARK: Queries

/// What's typed, taken apart.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Query {
    /// The file part with spaces removed (what's matched).
    pub file: String,
    /// The file part as typed (a pasted path keeps its spaces).
    pub raw: String,
    /// `:12` and `:12:5`, 1-based.
    pub line: Option<usize>,
    pub column: Option<usize>,
    /// After a leading `@`: the symbol filter.
    pub symbol: Option<String>,
}

pub fn parse_query(input: &str) -> Query {
    let input = input.trim();
    if let Some(symbol) = input.strip_prefix('@') {
        return Query { symbol: Some(symbol.trim().to_string()), ..Query::default() };
    }
    let mut rest = input;
    let mut numbers = Vec::new();
    // Up to two trailing `:N`; a trailing `:` alone (still typing) is dropped.
    for _ in 0..2 {
        match rest.rsplit_once(':') {
            Some((head, tail)) if tail.is_empty() && numbers.is_empty() => rest = head,
            Some((head, tail)) if !tail.is_empty() && tail.chars().all(|c| c.is_ascii_digit()) => {
                numbers.insert(0, tail.parse::<usize>().unwrap_or(usize::MAX));
                rest = head;
            }
            _ => break,
        }
    }
    let raw = rest.trim().to_string();
    Query {
        file: raw.chars().filter(|c| !c.is_whitespace()).collect(),
        raw,
        line: numbers.first().map(|&n| n.max(1)),
        column: numbers.get(1).map(|&n| n.max(1)),
        symbol: None,
    }
}

// MARK: Matching

fn is_separator(c: char) -> bool {
    matches!(c, '/' | '\\' | '.' | '_' | '-' | ' ')
}

/// How well `query` matches `candidate` (higher is better) and the byte offsets of the matched
/// characters, or `None` when its letters don't all appear in order. Case-insensitive; word starts
/// (after `/ . _ -`, camelCase humps) and runs of consecutive letters score higher, gaps lower.
pub fn fuzzy(candidate: &str, query: &str) -> Option<(i32, Vec<usize>)> {
    let query: Vec<char> = query.chars().collect();
    if query.is_empty() {
        return Some((0, Vec::new()));
    }
    let chars: Vec<(usize, char)> = candidate.char_indices().collect();
    let lower: Vec<char> = chars.iter().map(|&(_, c)| c.to_lowercase().next().unwrap_or(c)).collect();
    let query_lower: Vec<char> = query.iter().map(|c| c.to_lowercase().next().unwrap_or(*c)).collect();
    // Cheap rejection first: the letters in order at all.
    let mut at = 0;
    for &q in &query_lower {
        at = at + lower[at..].iter().position(|&c| c == q)? + 1;
    }
    let (n, m) = (chars.len(), query.len());
    let bonus = |j: usize, i: usize| -> i32 {
        let c = chars[j].1;
        let mut b = 1;
        if j == 0 || is_separator(chars[j - 1].1) || (c.is_uppercase() && chars[j - 1].1.is_lowercase()) {
            b += 8;
        }
        if c == query[i] {
            b += 1; // same case
        }
        b
    };
    const NONE: i32 = i32::MIN / 2;
    // best[i][j]: the best score with query[i] matched at candidate[j]; from[i][j] the previous j.
    let mut best = vec![vec![NONE; n]; m];
    let mut from = vec![vec![usize::MAX; n]; m];
    for j in 0..n {
        if lower[j] == query_lower[0] {
            // A late start costs a little.
            best[0][j] = bonus(j, 0) - (j as i32).min(10) / 2;
        }
    }
    for i in 1..m {
        // Running max of best[i-1][k] + k over k < j - 1 (a gap of j - k - 1 costs that much).
        let mut run: (i32, usize) = (NONE, usize::MAX);
        for j in 1..n {
            if j >= 2 && best[i - 1][j - 2] > NONE {
                let value = best[i - 1][j - 2] + (j - 2) as i32;
                if value > run.0 {
                    run = (value, j - 2);
                }
            }
            if lower[j] != query_lower[i] {
                continue;
            }
            let mut choice = (NONE, usize::MAX);
            if best[i - 1][j - 1] > NONE {
                choice = (best[i - 1][j - 1] + 5, j - 1); // consecutive
            }
            if run.0 > NONE {
                let gapped = run.0 - j as i32 + 1;
                if gapped > choice.0 {
                    choice = (gapped, run.1);
                }
            }
            if choice.0 > NONE {
                best[i][j] = choice.0 + bonus(j, i);
                from[i][j] = choice.1;
            }
        }
    }
    let (end, score) = (0..n).map(|j| (j, best[m - 1][j])).max_by_key(|&(j, s)| (s, std::cmp::Reverse(j)))?;
    if score <= NONE {
        return None;
    }
    let mut positions = vec![0; m];
    let mut j = end;
    for i in (0..m).rev() {
        positions[i] = chars[j].0;
        j = from[i][j];
    }
    Some((score, positions))
}

/// A file that matches, with the matched bytes in its name and in its folder.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FileMatch {
    pub path: String,
    pub score: i32,
    pub name_positions: Vec<usize>,
    pub dir_positions: Vec<usize>,
}

/// The folder and the name of a `/`-separated path.
pub fn split_path(path: &str) -> (&str, &str) {
    match path.rsplit_once('/') {
        Some((dir, name)) => (dir, name),
        None => ("", path),
    }
}

/// `query` against a repo-relative path: the name first (worth more), then the whole path. A
/// query with `/` always matches the whole path.
pub fn match_file(path: &str, query: &str) -> Option<FileMatch> {
    let (dir, name) = split_path(path);
    let name_start = path.len() - name.len();
    if !query.contains('/')
        && let Some((score, positions)) = fuzzy(name, query)
    {
        return Some(FileMatch { path: path.to_string(), score: score + 1000, name_positions: positions, dir_positions: Vec::new() });
    }
    let (score, positions) = fuzzy(path, query)?;
    let (in_dir, in_name): (Vec<usize>, Vec<usize>) = positions.into_iter().partition(|&p| p < name_start);
    Some(FileMatch {
        path: path.to_string(),
        score,
        name_positions: in_name.into_iter().map(|p| p - name_start).collect(),
        dir_positions: in_dir.into_iter().filter(|&p| p < dir.len()).collect(),
    })
}

/// The matching paths, best first: score, then shorter paths, then alphabetical.
pub fn rank_files<'a>(paths: impl IntoIterator<Item = &'a String>, query: &str) -> Vec<FileMatch> {
    let mut found: Vec<FileMatch> = paths.into_iter().filter_map(|p| match_file(p, query)).collect();
    found.sort_by(|a, b| b.score.cmp(&a.score).then(a.path.len().cmp(&b.path.len())).then(a.path.cmp(&b.path)));
    found.truncate(MAX_RESULTS);
    found
}

/// A pasted path that exists as a file (`is_file`, asked of the project's machine): repo-relative
/// when it's inside `root`, else absolute.
pub fn resolve_pasted(raw: &str, root: &Path, is_file: impl Fn(&Path) -> bool) -> Option<String> {
    let looks_like_path = raw.contains('/') || raw.starts_with('~');
    if !looks_like_path {
        return None;
    }
    let path = if let Some(rest) = raw.strip_prefix("file://") {
        PathBuf::from(rest.replace("%20", " "))
    } else if let Some(rest) = raw.strip_prefix("~/") {
        std::env::var_os("HOME").map(PathBuf::from)?.join(rest)
    } else if raw.starts_with('/') {
        PathBuf::from(raw)
    } else {
        root.join(raw)
    };
    if !is_file(&path) {
        return None;
    }
    Some(match path.strip_prefix(root) {
        Ok(relative) => relative.to_string_lossy().into_owned(),
        Err(_) => path.to_string_lossy().into_owned(),
    })
}

// MARK: The box

/// What the project does when a row is picked.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum QuickOpenEvent {
    /// Open a file (repo-relative, or absolute outside the repo), optionally at a line / column.
    OpenFile { path: String, line: Option<usize>, column: Option<usize> },
    /// A line in the active file.
    GoToLine { line: usize, column: Option<usize> },
    /// A byte offset in the active file.
    GoToSymbol(usize),
    /// Take a file off the recently opened list.
    RemoveRecent(String),
    /// `@` was typed: the active file's symbols are wanted ([`QuickOpen::set_symbols`]).
    WantSymbols,
    /// The selected row is a symbol at this byte offset of the active file (show it there), or no
    /// longer a symbol (`None`: put the editor back).
    Preview(Option<usize>),
    /// Esc or a click outside.
    Dismiss,
}

#[derive(Debug, Clone, PartialEq)]
enum Row {
    File {
        file: FileMatch,
        recent: bool,
        /// The group's label, on its first row.
        label: Option<&'static str>,
    },
    GoToLine { line: usize, column: Option<usize> },
    Symbol { symbol: DocSymbol, positions: Vec<usize>, indent: bool },
    /// Not pickable: "No matching results", "Loading symbols…".
    Message(String),
}

/// The active file's symbols, as far as they've come.
#[derive(Debug, Clone, PartialEq)]
enum Symbols {
    NotAsked,
    Loading,
    Ready(Vec<DocSymbol>),
    Failed(String),
}

pub struct QuickOpen {
    input: Entity<TextInput>,
    backend: Backend,
    /// Most recent first.
    recent: Vec<String>,
    /// Every file in the work tree (empty until listed).
    files: Vec<String>,
    /// The active file tab's path, for `:line` and `@`.
    active_file: Option<String>,
    symbols: Symbols,
    rows: Vec<Row>,
    selected: usize,
    scroll: UniformListScrollHandle,
    /// The symbol offset last sent as [`QuickOpenEvent::Preview`].
    previewing: Option<usize>,
}

impl EventEmitter<QuickOpenEvent> for QuickOpen {}

impl QuickOpen {
    pub fn new(backend: Backend, recent: Vec<String>, files: Vec<String>, active_file: Option<String>, cx: &mut Context<Self>) -> Self {
        let input = cx.new(|cx| TextInput::new("Search files by name (append : to go to line or @ to go to symbol), or paste a path", cx));
        cx.subscribe(&input, |this, _, _: &Changed, cx| this.rebuild(cx)).detach();
        let mut this = Self {
            input,
            backend,
            recent,
            files,
            active_file,
            symbols: Symbols::NotAsked,
            rows: Vec::new(),
            selected: 0,
            scroll: UniformListScrollHandle::new(),
            previewing: None,
        };
        this.rebuild(cx);
        this
    }

    pub fn focus(&self, window: &mut Window, cx: &mut gpui::App) {
        self.input.update(cx, |input, cx| input.focus(window, cx));
    }

    /// The work tree's files arrived (listed in the background).
    pub fn set_files(&mut self, files: Vec<String>, cx: &mut Context<Self>) {
        self.files = files;
        self.rebuild(cx);
    }

    pub fn set_symbols(&mut self, symbols: Result<Vec<DocSymbol>, String>, cx: &mut Context<Self>) {
        self.symbols = match symbols {
            Ok(symbols) => Symbols::Ready(symbols),
            Err(error) => Symbols::Failed(error),
        };
        self.rebuild(cx);
    }

    #[cfg(test)]
    pub fn set_query(&mut self, text: &str, cx: &mut Context<Self>) {
        self.input.update(cx, |input, cx| input.set_text(text.to_string(), cx));
    }

    /// The rows' text, for tests.
    #[cfg(test)]
    fn row_texts(&self) -> Vec<String> {
        self.rows
            .iter()
            .map(|row| match row {
                Row::File { file, label, .. } => format!("{}{}", file.path, label.map(|l| format!(" ({l})")).unwrap_or_default()),
                Row::GoToLine { line, .. } => format!("Go to line {line}"),
                Row::Symbol { symbol, .. } => format!("@{}", symbol.name),
                Row::Message(text) => format!("[{text}]"),
            })
            .collect()
    }

    fn rebuild(&mut self, cx: &mut Context<Self>) {
        let query = parse_query(self.input.read(cx).text());
        self.rows = self.rows_for(&query, cx);
        self.selected = self.rows.iter().position(|r| !matches!(r, Row::Message(_))).unwrap_or(0);
        self.scroll.scroll_to_item(self.selected, ScrollStrategy::Top);
        self.update_preview(cx);
        cx.notify();
    }

    /// Tells the project when the selected symbol changes, so the editor shows it.
    fn update_preview(&mut self, cx: &mut Context<Self>) {
        let target = match self.rows.get(self.selected) {
            Some(Row::Symbol { symbol, .. }) => Some(symbol.offset),
            _ => None,
        };
        if target != self.previewing {
            self.previewing = target;
            cx.emit(QuickOpenEvent::Preview(target));
        }
    }

    fn rows_for(&mut self, query: &Query, cx: &mut Context<Self>) -> Vec<Row> {
        if let Some(filter) = &query.symbol {
            return self.symbol_rows(filter, cx);
        }
        if query.file.is_empty() {
            if let Some(line) = query.line {
                return vec![match self.active_file {
                    Some(_) => Row::GoToLine { line, column: query.column },
                    None => Row::Message("Open a file first to go to a line".into()),
                }];
            }
            return self
                .recent
                .iter()
                .enumerate()
                .map(|(i, path)| Row::File {
                    file: FileMatch { path: path.clone(), score: 0, name_positions: Vec::new(), dir_positions: Vec::new() },
                    recent: true,
                    label: (i == 0).then_some("recently opened"),
                })
                .collect();
        }
        let mut rows = Vec::new();
        let pasted = resolve_pasted(&query.raw, self.backend.root(), |p| self.backend.is_file(p));
        if let Some(path) = &pasted {
            rows.push(Row::File {
                file: FileMatch { path: path.clone(), score: 0, name_positions: Vec::new(), dir_positions: Vec::new() },
                recent: false,
                label: None,
            });
        }
        let recent = rank_files(&self.recent, &query.file);
        let others = rank_files(self.files.iter().filter(|p| !self.recent.contains(p)), &query.file);
        for (group, label, recent) in [(recent, "recently opened", true), (others, "file results", false)] {
            for (i, file) in group.into_iter().filter(|f| Some(&f.path) != pasted.as_ref()).enumerate() {
                rows.push(Row::File { file, recent, label: (i == 0).then_some(label) });
            }
        }
        if rows.is_empty() {
            rows.push(Row::Message("No matching results".into()));
        }
        rows
    }

    fn symbol_rows(&mut self, filter: &str, cx: &mut Context<Self>) -> Vec<Row> {
        if self.active_file.is_none() {
            return vec![Row::Message("Open a file first to go to a symbol".into())];
        }
        match &self.symbols {
            Symbols::NotAsked => {
                self.symbols = Symbols::Loading;
                cx.emit(QuickOpenEvent::WantSymbols);
                vec![Row::Message("Loading symbols…".into())]
            }
            Symbols::Loading => vec![Row::Message("Loading symbols…".into())],
            Symbols::Failed(error) => vec![Row::Message(error.clone())],
            Symbols::Ready(symbols) if filter.is_empty() => {
                if symbols.is_empty() {
                    return vec![Row::Message("No symbols in this file".into())];
                }
                symbols.iter().map(|s| Row::Symbol { symbol: s.clone(), positions: Vec::new(), indent: true }).collect()
            }
            Symbols::Ready(symbols) => {
                let mut found: Vec<(i32, Row)> = symbols
                    .iter()
                    .filter_map(|s| {
                        let (score, positions) = fuzzy(&s.name, filter)?;
                        Some((score, Row::Symbol { symbol: s.clone(), positions, indent: false }))
                    })
                    .collect();
                // Best first; equal scores keep document order (the sort is stable).
                found.sort_by_key(|a| std::cmp::Reverse(a.0));
                if found.is_empty() {
                    return vec![Row::Message("No matching symbols".into())];
                }
                found.into_iter().map(|(_, row)| row).collect()
            }
        }
    }

    fn move_selection(&mut self, delta: isize, cx: &mut Context<Self>) {
        let pickable: Vec<usize> = (0..self.rows.len()).filter(|&i| !matches!(self.rows[i], Row::Message(_))).collect();
        if pickable.is_empty() {
            return;
        }
        let at = pickable.iter().position(|&i| i == self.selected).unwrap_or(0) as isize;
        self.selected = pickable[(at + delta).rem_euclid(pickable.len() as isize) as usize];
        self.scroll.scroll_to_item(self.selected, ScrollStrategy::Nearest);
        self.update_preview(cx);
        cx.notify();
    }

    /// ⌘P again while the box is open: the next row, like VS Code.
    pub fn select_next(&mut self, cx: &mut Context<Self>) {
        self.move_selection(1, cx);
    }

    fn confirm(&mut self, index: usize, cx: &mut Context<Self>) {
        let query = parse_query(self.input.read(cx).text());
        let event = match self.rows.get(index) {
            Some(Row::File { file, .. }) => QuickOpenEvent::OpenFile { path: file.path.clone(), line: query.line, column: query.column },
            Some(Row::GoToLine { line, column }) => QuickOpenEvent::GoToLine { line: *line, column: *column },
            Some(Row::Symbol { symbol, .. }) => QuickOpenEvent::GoToSymbol(symbol.offset),
            Some(Row::Message(_)) | None => return,
        };
        cx.emit(event);
    }

    fn remove_recent(&mut self, path: String, cx: &mut Context<Self>) {
        self.recent.retain(|p| *p != path);
        cx.emit(QuickOpenEvent::RemoveRecent(path));
        self.rebuild(cx);
    }

    fn on_next(&mut self, _: &SelectNextResult, _: &mut Window, cx: &mut Context<Self>) {
        self.move_selection(1, cx);
    }

    fn on_previous(&mut self, _: &SelectPreviousResult, _: &mut Window, cx: &mut Context<Self>) {
        self.move_selection(-1, cx);
    }

    fn on_confirm(&mut self, _: &ConfirmResult, _: &mut Window, cx: &mut Context<Self>) {
        self.confirm(self.selected, cx);
    }

    fn on_dismiss(&mut self, _: &DismissQuickOpen, _: &mut Window, cx: &mut Context<Self>) {
        cx.emit(QuickOpenEvent::Dismiss);
    }
}

/// The highlight color of matched letters (VS Code's `list.highlightForeground`).
fn highlight_color(theme: &Theme) -> Hsla {
    if theme.is_dark { gpui::rgb(0x2aaaff).into() } else { gpui::rgb(0x0066bf).into() }
}

/// `text` with the characters at `positions` bold in the highlight color.
fn highlighted(text: &str, positions: &[usize], color: Hsla) -> StyledText {
    let highlights: Vec<(Range<usize>, HighlightStyle)> = positions
        .iter()
        .filter_map(|&p| text.get(p..).and_then(|rest| rest.chars().next()).map(|c| p..p + c.len_utf8()))
        .map(|range| (range, HighlightStyle { color: Some(color), font_weight: Some(FontWeight::BOLD), ..Default::default() }))
        .collect();
    StyledText::new(SharedString::from(text.to_string())).with_highlights(highlights)
}

/// A symbol kind's Codicon and color (as in the completion list).
fn symbol_icon(kind: SymbolKind, theme: &Theme) -> (&'static str, Hsla) {
    let (purple, blue, orange) = if theme.is_dark {
        (gpui::rgb(0xb180d7), gpui::rgb(0x75beff), gpui::rgb(0xee9d28))
    } else {
        (gpui::rgb(0x652d90), gpui::rgb(0x007acc), gpui::rgb(0xd67e00))
    };
    let plain = theme.foreground;
    let (glyph, color) = match kind {
        SymbolKind::FILE => (icons::SYMBOL_FILE, plain),
        SymbolKind::MODULE | SymbolKind::NAMESPACE | SymbolKind::PACKAGE => (icons::SYMBOL_NAMESPACE, plain),
        SymbolKind::CLASS => (icons::SYMBOL_CLASS, orange),
        SymbolKind::METHOD | SymbolKind::FUNCTION | SymbolKind::CONSTRUCTOR => (icons::SYMBOL_METHOD, purple),
        SymbolKind::PROPERTY => (icons::SYMBOL_PROPERTY, plain),
        SymbolKind::FIELD => (icons::SYMBOL_FIELD, blue),
        SymbolKind::ENUM => (icons::SYMBOL_ENUM, orange),
        SymbolKind::INTERFACE => (icons::SYMBOL_INTERFACE, blue),
        SymbolKind::VARIABLE => (icons::SYMBOL_VARIABLE, blue),
        SymbolKind::CONSTANT => (icons::SYMBOL_CONSTANT, plain),
        SymbolKind::STRING => (icons::SYMBOL_STRING, plain),
        SymbolKind::KEY => (icons::SYMBOL_KEYWORD, plain),
        SymbolKind::ENUM_MEMBER => (icons::SYMBOL_ENUM_MEMBER, blue),
        SymbolKind::STRUCT => (icons::SYMBOL_STRUCTURE, plain),
        SymbolKind::EVENT => (icons::SYMBOL_EVENT, orange),
        SymbolKind::OPERATOR => (icons::SYMBOL_OPERATOR, plain),
        SymbolKind::TYPE_PARAMETER => (icons::SYMBOL_PARAMETER, plain),
        _ => (icons::SYMBOL_MISC, plain),
    };
    (glyph, color.into())
}

impl Render for QuickOpen {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = Theme::get(cx).clone();
        // VS Code's quick input: 62% of the window, at most 600 px (`QuickInputController.MAX_WIDTH`).
        let window_width = f32::from(window.viewport_size().width);
        let width = (window_width * 0.62).min(600.);
        let rows: Rc<Vec<Row>> = Rc::new(self.rows.clone());
        let selected = self.selected;
        let count = rows.len();
        let entity = cx.entity().downgrade();
        let row_theme = theme.clone();
        let list = uniform_list("quick-open-rows", count, move |range, _, _| {
            let theme = &row_theme;
            let accent = highlight_color(theme);
            range.map(|i| render_row(i, &rows[i], i == selected, theme, accent, entity.clone())).collect()
        })
        .track_scroll(&self.scroll)
        .h(px(count.clamp(1, VISIBLE_ROWS) as f32 * ROW_HEIGHT));

        div()
            .id("quick-open")
            .key_context("QuickOpen")
            .on_action(cx.listener(Self::on_next))
            .on_action(cx.listener(Self::on_previous))
            .on_action(cx.listener(Self::on_confirm))
            .on_action(cx.listener(Self::on_dismiss))
            .on_mouse_down_out(cx.listener(|_, _, _, cx| cx.emit(QuickOpenEvent::Dismiss)))
            .occlude()
            .flex()
            .flex_col()
            .gap(px(6.))
            .w(px(width))
            .p(px(6.))
            .rounded(px(POPOVER_RADIUS))
            .border_1()
            .border_color(theme.card_border)
            .bg(theme.card_bg)
            .shadow_lg()
            .text_size(px(13.))
            .text_color(theme.foreground)
            .child(
                div()
                    .flex()
                    .items_center()
                    .h(px(26.))
                    .px_2()
                    .rounded(px(ROW_RADIUS))
                    .bg(theme.input_bg)
                    .border_1()
                    .border_color(theme.focus_border)
                    .cursor_text()
                    .child(self.input.clone()),
            )
            .child(list)
    }
}

fn render_row(index: usize, row: &Row, selected: bool, theme: &Theme, accent: Hsla, entity: gpui::WeakEntity<QuickOpen>) -> AnyElement {
    let group: SharedString = format!("quick-open-row-{index}").into();
    let dim: Hsla = theme.description.into();
    let base = div()
        .id(("quick-open-row", index))
        .group(group.clone())
        .flex()
        .items_center()
        .gap(px(6.))
        .w_full()
        .h(px(ROW_HEIGHT))
        .px_2()
        .rounded(px(ROW_RADIUS))
        .whitespace_nowrap()
        .overflow_hidden();
    let pickable = !matches!(row, Row::Message(_));
    let base = if pickable {
        let pick = entity.clone();
        base.cursor_pointer()
            .when(selected, |d| d.bg(theme.selection_bg))
            .when(!selected, |d| d.hover(|s| s.bg(theme.list_hover_bg)))
            .on_mouse_down(gpui::MouseButton::Left, move |_, _, cx| {
                cx.stop_propagation();
                pick.update(cx, |this, cx| this.confirm(index, cx)).ok();
            })
    } else {
        base
    };
    match row {
        Row::File { file, recent, label } => {
            let (dir, name) = split_path(&file.path);
            let remove = recent.then(|| {
                let path = file.path.clone();
                let entity = entity.clone();
                div()
                    .id(("quick-open-remove", index))
                    .flex()
                    .flex_none()
                    .items_center()
                    .justify_center()
                    .size(px(18.))
                    .rounded(px(8.))
                    .invisible()
                    .group_hover(group.clone(), |s| s.visible())
                    .hover(|s| s.bg(theme.button_hover_bg))
                    .child(icon(icons::CLOSE, 14.).text_color(theme.foreground))
                    .on_mouse_down(gpui::MouseButton::Left, move |_, _, cx| {
                        cx.stop_propagation();
                        let path = path.clone();
                        entity.update(cx, |this, cx| this.remove_recent(path, cx)).ok();
                    })
            });
            base.child(icon(icons::for_file(&file.path), 16.).text_color(theme.foreground))
                .child(div().flex_none().child(highlighted(name, &file.name_positions, accent)))
                .child(div().min_w_0().truncate().text_size(px(12.)).text_color(dim).child(highlighted(dir, &file.dir_positions, accent)))
                .child(div().flex_1())
                .when_some(*label, |d, label| d.child(div().flex_none().text_size(px(12.)).text_color(dim).child(label)))
                .children(remove)
                .into_any_element()
        }
        Row::GoToLine { line, column } => {
            let text = match column {
                Some(column) => format!("Go to line {line}, column {column}"),
                None => format!("Go to line {line}"),
            };
            base.child(icon(icons::SYMBOL_MISC, 16.).text_color(dim)).child(text).into_any_element()
        }
        Row::Symbol { symbol, positions, indent } => {
            let (glyph, color) = symbol_icon(symbol.kind, theme);
            base.when(*indent, |d| d.pl(px(8. + 14. * symbol.depth as f32)))
                .child(icon(glyph, 16.).text_color(color))
                .child(div().flex_none().child(highlighted(&symbol.name, positions, accent)))
                .when_some(symbol.detail.clone(), |d, detail| d.child(div().min_w_0().truncate().text_size(px(12.)).text_color(dim).child(detail)))
                .into_any_element()
        }
        Row::Message(text) => base.text_color(dim).child(text.clone()).into_any_element(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn queries() {
        assert_eq!(parse_query("main.rs:12"), Query { file: "main.rs".into(), raw: "main.rs".into(), line: Some(12), ..Query::default() });
        let q = parse_query(" ed it.rs:3:7 ");
        assert_eq!((q.file.as_str(), q.raw.as_str(), q.line, q.column), ("edit.rs", "ed it.rs", Some(3), Some(7)), "spaces ignored");
        assert_eq!(parse_query(":42").line, Some(42));
        assert_eq!(parse_query("main.rs:").file, "main.rs", "a trailing colon while typing");
        assert_eq!(parse_query("@ render").symbol.as_deref(), Some("render"));
        assert_eq!(parse_query("a:b").file, "a:b", "not a line number");
    }

    #[test]
    fn fuzzy_prefers_word_starts_and_runs() {
        let (_, positions) = fuzzy("file_editor.rs", "fe").unwrap();
        assert_eq!(positions, vec![0, 5], "the e of editor (a word start), not the e of file");
        assert!(fuzzy("completion.rs", "cmp").unwrap().0 > fuzzy("cxmxpx.rs", "cmp").unwrap().0 - 100);
        assert!(fuzzy("main.rs", "main").unwrap().0 > fuzzy("domain.rs", "main").unwrap().0, "a start beats the middle");
        assert!(fuzzy("FileEditor.ts", "fe").unwrap().0 > fuzzy("fuse.ts", "fe").unwrap().0, "camelCase humps");
        assert_eq!(fuzzy("abc", "abd"), None);
        assert_eq!(fuzzy("Cargo.toml", "CT").map(|m| m.1), Some(vec![0, 6]));
    }

    #[test]
    fn files_rank_names_over_paths() {
        let files: Vec<String> = ["crates/scry-app/src/completion.rs", "crates/scry-core/src/config.rs", "specs/scry.md", "crates/scry-app/src/main.rs"]
            .into_iter()
            .map(String::from)
            .collect();
        let ranked = rank_files(&files, "co");
        assert_eq!(ranked[0].path, "crates/scry-core/src/config.rs", "a name start, the shorter path first");
        assert_eq!(ranked[1].path, "crates/scry-app/src/completion.rs");
        assert_eq!(ranked[0].name_positions, vec![0, 1]);
        let by_path = rank_files(&files, "app/main");
        assert_eq!(by_path.len(), 1);
        assert_eq!(by_path[0].path, "crates/scry-app/src/main.rs");
        assert_eq!(by_path[0].name_positions, vec![0, 1, 2, 3], "the name's letters are highlighted in the name");
        assert!(by_path[0].dir_positions.len() >= 3, "and the folder's in the folder");
    }

    #[test]
    fn pasted_paths() {
        let root = std::env::temp_dir().join(format!("scry-quick-open-{}", std::process::id()));
        std::fs::create_dir_all(root.join("src")).unwrap();
        std::fs::write(root.join("src/a b.rs"), "").unwrap();
        assert_eq!(resolve_pasted("src/a b.rs", &root, Path::is_file).as_deref(), Some("src/a b.rs"));
        let absolute = root.join("src/a b.rs").to_string_lossy().into_owned();
        assert_eq!(resolve_pasted(&absolute, &root, Path::is_file).as_deref(), Some("src/a b.rs"), "inside the repo: relative");
        assert_eq!(resolve_pasted(&format!("file://{}", absolute.replace(' ', "%20")), &root, Path::is_file).as_deref(), Some("src/a b.rs"));
        assert_eq!(resolve_pasted("a b.rs", &root, Path::is_file), None, "a bare name is a search");
        assert_eq!(resolve_pasted("src/missing.rs", &root, Path::is_file), None);
    }

    fn quick_open(cx: &mut gpui::TestAppContext) -> (Entity<QuickOpen>, gpui::VisualTestContext) {
        cx.update(|cx| {
            gpui_kit::init(cx);
            cx.set_global(crate::settings::Settings::defaults());
            crate::theme::Theme::dark_2026().install(cx);
        });
        let recent = vec!["src/completion.rs".to_string(), "specs/scry.md".to_string()];
        let files: Vec<String> = ["src/completion.rs", "src/config.rs", "specs/scry.md", "README.md"].into_iter().map(String::from).collect();
        let window = cx.add_window(|_, cx| QuickOpen::new(crate::backend::test_backend(std::env::temp_dir(), cx), recent, files, Some("src/completion.rs".into()), cx));
        let view = window.root(cx).unwrap();
        (view, gpui::VisualTestContext::from_window(window.into(), cx))
    }

    #[gpui::test]
    fn rows_and_picks(cx: &mut gpui::TestAppContext) {
        let (view, mut vcx) = quick_open(cx);
        let rows = |vcx: &mut gpui::VisualTestContext| vcx.update(|_, cx| view.read(cx).row_texts());
        assert_eq!(rows(&mut vcx), ["src/completion.rs (recently opened)", "specs/scry.md"]);
        vcx.update(|_, cx| view.update(cx, |v, cx| v.set_query("c", cx)));
        assert_eq!(
            rows(&mut vcx),
            ["src/completion.rs (recently opened)", "specs/scry.md", "src/config.rs (file results)"],
            "recent matches first (scry.md has a c), then the rest"
        );
        vcx.update(|_, cx| view.update(cx, |v, cx| v.set_query("zzz", cx)));
        assert_eq!(rows(&mut vcx), ["[No matching results]"]);
        vcx.update(|_, cx| view.update(cx, |v, cx| v.set_query(":30", cx)));
        assert_eq!(rows(&mut vcx), ["Go to line 30"]);

        let events = Rc::new(std::cell::RefCell::new(Vec::new()));
        let seen = events.clone();
        vcx.update(|_, cx| cx.subscribe(&view, move |_, event: &QuickOpenEvent, _| seen.borrow_mut().push(event.clone())).detach());
        vcx.update(|_, cx| view.update(cx, |v, cx| v.confirm(0, cx)));
        vcx.update(|_, cx| view.update(cx, |v, cx| v.set_query("conf:7", cx)));
        vcx.update(|_, cx| view.update(cx, |v, cx| v.confirm(v.selected, cx)));
        // `@`: asks for symbols, then filters them.
        vcx.update(|_, cx| view.update(cx, |v, cx| v.set_query("@", cx)));
        assert_eq!(rows(&mut vcx), ["[Loading symbols…]"]);
        let symbol = |name: &str, offset| DocSymbol { name: name.into(), detail: None, kind: SymbolKind::FUNCTION, depth: 0, offset };
        vcx.update(|_, cx| view.update(cx, |v, cx| v.set_symbols(Ok(vec![symbol("render", 10), symbol("rank", 40)]), cx)));
        assert_eq!(rows(&mut vcx), ["@render", "@rank"]);
        vcx.update(|_, cx| view.update(cx, |v, cx| v.set_query("@rk", cx)));
        vcx.update(|_, cx| view.update(cx, |v, cx| v.confirm(v.selected, cx)));
        vcx.update(|_, cx| view.update(cx, |v, cx| v.remove_recent("specs/scry.md".into(), cx)));
        vcx.update(|_, cx| view.update(cx, |v, cx| v.set_query("", cx)));
        assert_eq!(rows(&mut vcx), ["src/completion.rs (recently opened)"]);
        assert_eq!(
            *events.borrow(),
            [
                QuickOpenEvent::GoToLine { line: 30, column: None },
                QuickOpenEvent::OpenFile { path: "src/config.rs".into(), line: Some(7), column: None },
                QuickOpenEvent::WantSymbols,
                QuickOpenEvent::Preview(Some(10)),
                QuickOpenEvent::Preview(Some(40)),
                QuickOpenEvent::GoToSymbol(40),
                QuickOpenEvent::RemoveRecent("specs/scry.md".into()),
                QuickOpenEvent::Preview(None),
            ]
        );
    }
}
