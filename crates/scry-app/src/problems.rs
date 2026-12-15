//! VS Code's Problems view (spec 11.9), in the bottom panel under the editor (4.3): every
//! diagnostic the language servers have sent for the project, grouped by file, with a filter and
//! an errors-only toggle. Clicking a row shows the place; Enter or a double click goes there.

use std::collections::HashSet;
use std::path::{Path, PathBuf};

use gpui::{
    AnyElement, Context, Entity, EventEmitter, FocusHandle, FontWeight, IntoElement, Render, Rgba,
    ScrollStrategy, UniformListScrollHandle, Window, div, prelude::*, px, uniform_list,
};
use scry_core::lsp::lsp_types::{Diagnostic, DiagnosticSeverity, NumberOrString};

use crate::actions::*;
use crate::icons::{self, icon};
use crate::lsp::{LspEvent, LspManager};
use crate::text_input::{self, TextInput};
use crate::theme::Theme;

const ROW_HEIGHT: f32 = 22.0;
/// The title row with the filter (spec 11.9).
const TITLE_HEIGHT: f32 = 30.0;

/// What the project acts on.
pub enum ProblemsEvent {
    /// Show a diagnostic's place in the editor; `focus` moves keyboard focus there too.
    Open { path: PathBuf, line: u32, character: u32, focus: bool },
    /// Esc: back to the editor.
    Leave,
    /// The title row's × : hide the panel.
    Close,
}

/// How bad a diagnostic is, worst first (no severity counts as an error, as servers mean it).
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Severity {
    Error,
    Warning,
    Info,
    Hint,
}

impl Severity {
    pub fn of(diagnostic: &Diagnostic) -> Severity {
        match diagnostic.severity {
            Some(DiagnosticSeverity::WARNING) => Severity::Warning,
            Some(DiagnosticSeverity::INFORMATION) => Severity::Info,
            Some(DiagnosticSeverity::HINT) => Severity::Hint,
            _ => Severity::Error,
        }
    }

    fn icon(self) -> &'static str {
        match self {
            Severity::Error => icons::ERROR,
            Severity::Warning => icons::WARNING,
            Severity::Info => icons::INFO,
            Severity::Hint => icons::LIGHTBULB,
        }
    }

    pub fn color(self, theme: &Theme) -> Rgba {
        match self {
            Severity::Error => theme.diagnostic_error,
            Severity::Warning => theme.diagnostic_warning,
            Severity::Info => theme.diagnostic_info,
            Severity::Hint => theme.diagnostic_hint,
        }
    }
}

/// One file's diagnostics, sorted, after the filter.
#[derive(Clone, Debug)]
struct FileProblems {
    path: PathBuf,
    /// Relative to the project (or absolute, outside it).
    shown: String,
    items: Vec<Diagnostic>,
}

/// `source(code)`, VS Code's suffix after a message.
fn source_and_code(d: &Diagnostic) -> String {
    let code = d.code.as_ref().map(|c| match c {
        NumberOrString::Number(n) => n.to_string(),
        NumberOrString::String(s) => s.clone(),
    });
    match (&d.source, code) {
        (Some(source), Some(code)) => format!("{source}({code})"),
        (Some(source), None) => source.clone(),
        (None, Some(code)) => format!("({code})"),
        (None, None) => String::new(),
    }
}

/// The files with diagnostics, by path; a file's diagnostics by severity then position. The
/// filter matches the message, source, code or path, ignoring case.
fn collect<'a>(entries: impl Iterator<Item = (&'a str, &'a [Diagnostic])>, root: &Path, filter: &str, errors_only: bool) -> Vec<FileProblems> {
    let filter = filter.trim().to_lowercase();
    let mut files: Vec<FileProblems> = entries
        .filter_map(|(uri, list)| {
            let path = scry_core::lsp::uri_path(uri)?;
            let shown = path.strip_prefix(root).map_or_else(|_| path.to_string_lossy().into_owned(), |p| p.to_string_lossy().into_owned());
            let path_matches = shown.to_lowercase().contains(&filter);
            let mut items: Vec<Diagnostic> = list
                .iter()
                .filter(|d| !errors_only || Severity::of(d) == Severity::Error)
                .filter(|d| {
                    filter.is_empty() || path_matches || d.message.to_lowercase().contains(&filter) || source_and_code(d).to_lowercase().contains(&filter)
                })
                .cloned()
                .collect();
            items.sort_by_key(|d| (Severity::of(d), d.range.start.line, d.range.start.character));
            (!items.is_empty()).then_some(FileProblems { path, shown, items })
        })
        .collect();
    files.sort_by(|a, b| a.shown.cmp(&b.shown));
    files
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Row {
    /// A file header: index into `files`.
    File(usize),
    /// A diagnostic: its file, then its place in the file's list.
    Item(usize, usize),
}

pub struct ProblemsPanel {
    lsp: Entity<LspManager>,
    root: PathBuf,
    files: Vec<FileProblems>,
    rows: Vec<Row>,
    collapsed: HashSet<PathBuf>,
    filter: String,
    errors_only: bool,
    /// Every diagnostic, before the filter (the empty-state message tells the two apart).
    total: usize,
    selected: Option<usize>,
    /// The selected row's identity, so it sticks through updates: its file and diagnostic.
    selected_key: Option<(PathBuf, Option<usize>)>,
    focus: FocusHandle,
    filter_input: Entity<TextInput>,
    scroll: UniformListScrollHandle,
}

impl EventEmitter<ProblemsEvent> for ProblemsPanel {}

impl ProblemsPanel {
    pub fn new(lsp: Entity<LspManager>, root: PathBuf, cx: &mut Context<Self>) -> Self {
        cx.subscribe(&lsp, |this, _, event: &LspEvent, cx| {
            if matches!(event, LspEvent::Diagnostics(_) | LspEvent::StateChanged) {
                this.rebuild(cx);
            }
        })
        .detach();
        let filter_input = cx.new(|cx| TextInput::new("Filter (e.g. text, path)", cx));
        cx.subscribe(&filter_input, |this, input, _: &text_input::Changed, cx| {
            let text = input.read(cx).text().to_string();
            if text != this.filter {
                this.filter = text;
                this.rebuild(cx);
            }
        })
        .detach();
        let mut panel = Self {
            lsp,
            root,
            files: Vec::new(),
            rows: Vec::new(),
            collapsed: HashSet::new(),
            filter: String::new(),
            errors_only: false,
            total: 0,
            selected: None,
            selected_key: None,
            focus: cx.focus_handle(),
            filter_input,
            scroll: UniformListScrollHandle::new(),
        };
        panel.rebuild(cx);
        panel
    }

    pub fn focus_list(&self, window: &mut Window, cx: &mut gpui::App) {
        window.focus(&self.focus, cx);
    }

    /// Keyboard focus is in the list or its filter.
    pub fn contains_focus(&self, window: &Window, cx: &gpui::App) -> bool {
        self.focus.is_focused(window) || self.filter_input.read(cx).is_focused(window)
    }

    fn focus_filter(&self, window: &mut Window, cx: &mut gpui::App) {
        self.filter_input.update(cx, |input, cx| input.focus(window, cx));
    }

    /// The rows from the servers' diagnostics, the filter and the folded files, keeping the
    /// selection on the same row when it's still there.
    fn rebuild(&mut self, cx: &mut Context<Self>) {
        let lsp = self.lsp.read(cx);
        self.total = lsp.all_diagnostics().map(|(_, list)| list.len()).sum();
        self.files = collect(lsp.all_diagnostics(), &self.root, &self.filter, self.errors_only);
        self.rows = rows(&self.files, &self.collapsed);
        let previous = self.selected;
        self.selected = self
            .selected_key
            .as_ref()
            .and_then(|key| self.rows.iter().position(|r| self.key(*r) == *key))
            .or_else(|| previous.map(|i| i.min(self.rows.len().saturating_sub(1))))
            .filter(|_| !self.rows.is_empty());
        self.selected_key = self.selected.map(|i| self.key(self.rows[i]));
        cx.notify();
    }

    fn key(&self, row: Row) -> (PathBuf, Option<usize>) {
        match row {
            Row::File(f) => (self.files[f].path.clone(), None),
            Row::Item(f, i) => (self.files[f].path.clone(), Some(i)),
        }
    }

    fn select(&mut self, index: usize, cx: &mut Context<Self>) {
        if index >= self.rows.len() {
            return;
        }
        self.selected = Some(index);
        self.selected_key = Some(self.key(self.rows[index]));
        self.scroll.scroll_to_item(index, ScrollStrategy::Top);
        cx.notify();
    }

    fn set_collapsed(&mut self, file: usize, collapsed: bool, cx: &mut Context<Self>) {
        let path = self.files[file].path.clone();
        if collapsed {
            self.collapsed.insert(path.clone());
            // The selection moves to the header rather than a hidden row.
            self.selected_key = Some((path, None));
        } else {
            self.collapsed.remove(&path);
        }
        self.rebuild(cx);
    }

    fn toggle_file(&mut self, file: usize, cx: &mut Context<Self>) {
        let collapsed = self.collapsed.contains(&self.files[file].path);
        self.set_collapsed(file, !collapsed, cx);
    }

    fn open(&mut self, index: usize, focus: bool, cx: &mut Context<Self>) {
        let Some(Row::Item(f, i)) = self.rows.get(index).copied() else { return };
        let start = self.files[f].items[i].range.start;
        cx.emit(ProblemsEvent::Open { path: self.files[f].path.clone(), line: start.line, character: start.character, focus });
    }

    fn set_errors_only(&mut self, errors_only: bool, cx: &mut Context<Self>) {
        self.errors_only = errors_only;
        self.rebuild(cx);
    }

    // MARK: Actions

    fn select_next(&mut self, _: &SelectNext, _: &mut Window, cx: &mut Context<Self>) {
        let next = self.selected.map_or(0, |i| (i + 1).min(self.rows.len().saturating_sub(1)));
        self.select(next, cx);
    }
    fn select_previous(&mut self, _: &SelectPrevious, _: &mut Window, cx: &mut Context<Self>) {
        let previous = self.selected.map_or(0, |i| i.saturating_sub(1));
        self.select(previous, cx);
    }
    fn select_first(&mut self, _: &SelectFirst, _: &mut Window, cx: &mut Context<Self>) {
        self.select(0, cx);
    }
    fn select_last(&mut self, _: &SelectLast, _: &mut Window, cx: &mut Context<Self>) {
        self.select(self.rows.len().saturating_sub(1), cx);
    }
    fn collapse(&mut self, _: &Collapse, _: &mut Window, cx: &mut Context<Self>) {
        match self.selected.and_then(|i| self.rows.get(i)).copied() {
            Some(Row::File(f)) => self.set_collapsed(f, true, cx),
            // On a diagnostic: up to its file.
            Some(Row::Item(f, _)) => {
                if let Some(header) = self.rows.iter().position(|r| *r == Row::File(f)) {
                    self.select(header, cx);
                }
            }
            None => {}
        }
    }
    fn expand(&mut self, _: &Expand, _: &mut Window, cx: &mut Context<Self>) {
        if let Some(Row::File(f)) = self.selected.and_then(|i| self.rows.get(i)).copied() {
            self.set_collapsed(f, false, cx);
        }
    }
    fn toggle_group(&mut self, _: &ToggleGroup, _: &mut Window, cx: &mut Context<Self>) {
        if let Some(Row::File(f)) = self.selected.and_then(|i| self.rows.get(i)).copied() {
            self.toggle_file(f, cx);
        }
    }
    fn open_selected(&mut self, _: &OpenSelected, _: &mut Window, cx: &mut Context<Self>) {
        match self.selected.and_then(|i| self.rows.get(i).map(|r| (i, *r))) {
            Some((_, Row::File(f))) => self.toggle_file(f, cx),
            Some((index, Row::Item(..))) => self.open(index, true, cx),
            None => {}
        }
    }
    fn on_focus_filter(&mut self, _: &FocusFilter, window: &mut Window, cx: &mut Context<Self>) {
        self.focus_filter(window, cx);
    }
    fn leave(&mut self, _: &LeaveProblems, _: &mut Window, cx: &mut Context<Self>) {
        cx.emit(ProblemsEvent::Leave);
    }
    fn clear_filter(&mut self, _: &ClearFilter, window: &mut Window, cx: &mut Context<Self>) {
        self.filter_input.update(cx, |input, cx| input.set_text("", cx));
        self.focus_list(window, cx);
    }
    fn accept_filter(&mut self, _: &AcceptFilter, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(first) = self.rows.iter().position(|r| matches!(r, Row::Item(..))) {
            self.select(first, cx);
        }
        self.focus_list(window, cx);
    }
}

/// The visible rows: each file's header, then its diagnostics unless folded.
fn rows(files: &[FileProblems], collapsed: &HashSet<PathBuf>) -> Vec<Row> {
    let mut rows = Vec::new();
    for (f, file) in files.iter().enumerate() {
        rows.push(Row::File(f));
        if !collapsed.contains(&file.path) {
            rows.extend((0..file.items.len()).map(|i| Row::Item(f, i)));
        }
    }
    rows
}

impl Render for ProblemsPanel {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        crate::frame_counter::rendered("Problems");
        let theme = Theme::get(cx).clone();
        let list_focused = self.focus.is_focused(window);
        let filter_focused = self.filter_input.read(cx).is_focused(window);

        let body: AnyElement = if self.rows.is_empty() {
            let text = if self.total == 0 { "No problems have been detected in the workspace." } else { "No problems match the filter." };
            div().flex().flex_1().items_center().justify_center().px_4().text_color(theme.description).child(text).into_any_element()
        } else {
            uniform_list(
                "problem-rows",
                self.rows.len(),
                cx.processor(move |this, range: std::ops::Range<usize>, _window, cx| {
                    let theme = Theme::get(cx).clone();
                    range.map(|index| this.render_row(index, list_focused, &theme, cx)).collect::<Vec<_>>()
                }),
            )
            .track_scroll(&self.scroll)
            .flex_1()
            .into_any_element()
        };

        // `size_full`: this view is cached, so it's laid out as its own root and must fill it.
        div()
            .flex()
            .flex_col()
            .size_full()
            .min_h_0()
            .bg(theme.card_bg)
            .text_size(px(12.))
            .text_color(theme.foreground)
            .child(self.render_title(&theme, filter_focused, cx))
            .child(
                div()
                    .id("problems")
                    .key_context("Problems")
                    .track_focus(&self.focus)
                    .on_action(cx.listener(Self::select_next))
                    .on_action(cx.listener(Self::select_previous))
                    .on_action(cx.listener(Self::select_first))
                    .on_action(cx.listener(Self::select_last))
                    .on_action(cx.listener(Self::collapse))
                    .on_action(cx.listener(Self::expand))
                    .on_action(cx.listener(Self::toggle_group))
                    .on_action(cx.listener(Self::open_selected))
                    .on_action(cx.listener(Self::on_focus_filter))
                    .on_action(cx.listener(Self::leave))
                    .on_click(cx.listener(|this, _, window, cx| this.focus_list(window, cx)))
                    .flex()
                    .flex_col()
                    .flex_1()
                    .min_h_0()
                    .child(body),
            )
    }
}

impl ProblemsPanel {
    /// "PROBLEMS" with the count, the filter, the errors-only toggle and ×.
    fn render_title(&self, theme: &Theme, filter_focused: bool, cx: &mut Context<Self>) -> impl IntoElement {
        let shown: usize = self.files.iter().map(|f| f.items.len()).sum();
        let errors_only = self.errors_only;
        let button = |id: &'static str, name: &'static str, active: bool| {
            div()
                .id(id)
                .flex_none()
                .p(px(3.))
                .rounded_md()
                .cursor_pointer()
                .when(active, |d| d.bg(theme.list_active_bg))
                .hover(|s| s.bg(theme.button_hover_bg))
                .child(icon(name, 16.).text_color(if active { theme.foreground } else { theme.description }))
        };
        div()
            .flex()
            .flex_none()
            .items_center()
            .gap_2()
            .h(px(TITLE_HEIGHT))
            .px_3()
            .child(div().text_size(px(11.)).font_weight(FontWeight::SEMIBOLD).text_color(theme.side_bar_title).child("PROBLEMS"))
            .when(shown > 0, |d| {
                d.child(div().px_1p5().rounded_full().text_size(px(10.)).bg(theme.badge_bg).text_color(theme.badge_fg).child(shown.to_string()))
            })
            .child(div().flex_1())
            .child(
                div()
                    .id("problems-filter")
                    .key_context("FileFilter")
                    .on_action(cx.listener(Self::clear_filter))
                    .on_action(cx.listener(Self::accept_filter))
                    .on_click(cx.listener(|this, _, window, cx| this.focus_filter(window, cx)))
                    .flex()
                    .items_center()
                    .gap_1p5()
                    .w(px(260.))
                    .h(px(22.))
                    .px_2()
                    .rounded_md()
                    .bg(theme.input_bg)
                    .border_1()
                    .border_color(if filter_focused { theme.focus_border } else { theme.input_border })
                    .cursor_text()
                    .child(icon(icons::FILTER, 14.).text_color(theme.input_placeholder))
                    .child(self.filter_input.clone()),
            )
            .child(
                button("problems-errors-only", icons::ERROR, errors_only)
                    .tooltip(|window, cx| gpui_kit::component::tooltip::Tooltip::new("Show Errors Only").build(window, cx))
                    .on_click(cx.listener(move |this, _, _, cx| this.set_errors_only(!errors_only, cx))),
            )
            .child(
                button("problems-close", icons::CLOSE, false)
                    .tooltip(|window, cx| gpui_kit::component::tooltip::Tooltip::new("Hide Panel (⌘J)").build(window, cx))
                    .on_click(cx.listener(|_, _, _, cx| cx.emit(ProblemsEvent::Close))),
            )
    }

    fn render_row(&self, index: usize, list_focused: bool, theme: &Theme, cx: &mut Context<Self>) -> AnyElement {
        let is_selected = self.selected == Some(index);
        let row = div()
            .id(("problem-row", index))
            .flex()
            .items_center()
            .h(px(ROW_HEIGHT))
            .w_full()
            .pr_3()
            .gap_1p5()
            .cursor_pointer()
            .when(is_selected && list_focused, |d| d.bg(theme.list_active_bg).border_1().border_color(theme.list_focus_outline))
            .when(is_selected && !list_focused, |d| d.bg(theme.list_inactive_bg))
            .when(!is_selected, |d| d.hover(|s| s.bg(theme.list_hover_bg)));

        match self.rows[index] {
            Row::File(f) => {
                let file = &self.files[f];
                let collapsed = self.collapsed.contains(&file.path);
                let (dir, name) = match file.shown.rsplit_once('/') {
                    Some((dir, name)) => (dir.to_string(), name.to_string()),
                    None => (String::new(), file.shown.clone()),
                };
                row.pl_1()
                    .child(icon(if collapsed { icons::CHEVRON_RIGHT } else { icons::CHEVRON_DOWN }, 16.).text_color(theme.foreground))
                    .child(icon(icons::for_file(&file.shown), 16.).text_color(theme.foreground))
                    .child(div().flex_none().child(name))
                    .child(div().flex_shrink_1().min_w_0().truncate().text_size(px(11.)).text_color(theme.description).child(dir))
                    .child(div().px_1p5().rounded_full().text_size(px(10.)).bg(theme.badge_bg).text_color(theme.badge_fg).child(file.items.len().to_string()))
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.focus_list(window, cx);
                        this.select(index, cx);
                        this.toggle_file(f, cx);
                    }))
                    .into_any_element()
            }
            Row::Item(f, i) => {
                let d = &self.files[f].items[i];
                let severity = Severity::of(d);
                let first_line = d.message.lines().next().unwrap_or_default().to_string();
                let full = d.message.clone();
                let suffix = source_and_code(d);
                let place = format!("[Ln {}, Col {}]", d.range.start.line + 1, d.range.start.character + 1);
                row.pl(px(26.))
                    .child(icon(severity.icon(), 16.).flex_none().text_color(severity.color(theme)))
                    .child(div().flex_shrink_1().min_w_0().truncate().child(first_line))
                    .when(!suffix.is_empty(), |r| r.child(div().flex_none().text_color(theme.description).child(suffix)))
                    .child(div().flex_none().text_color(theme.description).child(place))
                    .tooltip(move |window, cx| gpui_kit::component::tooltip::Tooltip::new(full.clone()).build(window, cx))
                    .on_click(cx.listener(move |this, event: &gpui::ClickEvent, window, cx| {
                        this.focus_list(window, cx);
                        this.select(index, cx);
                        this.open(index, event.click_count() == 2, cx);
                    }))
                    .into_any_element()
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use scry_core::lsp::lsp_types::{Position, Range};

    fn diag(line: u32, character: u32, severity: Option<DiagnosticSeverity>, message: &str) -> Diagnostic {
        Diagnostic {
            range: Range { start: Position { line, character }, end: Position { line, character: character + 1 } },
            severity,
            message: message.into(),
            source: Some("rustc".into()),
            code: Some(NumberOrString::String("E0308".into())),
            ..Default::default()
        }
    }

    fn sample() -> Vec<(String, Vec<Diagnostic>)> {
        vec![
            (
                "file:///p/src/main.rs".into(),
                vec![
                    diag(9, 0, Some(DiagnosticSeverity::WARNING), "unused variable"),
                    diag(3, 4, Some(DiagnosticSeverity::ERROR), "mismatched types\nexpected u8"),
                    diag(1, 0, None, "no severity"),
                ],
            ),
            ("file:///p/README.md".into(), vec![diag(0, 0, Some(DiagnosticSeverity::HINT), "spelling")]),
            ("file:///p/empty.rs".into(), vec![]),
        ]
    }

    fn shown(files: &[FileProblems]) -> Vec<String> {
        files.iter().flat_map(|f| std::iter::once(format!("# {}", f.shown)).chain(f.items.iter().map(|d| d.message.lines().next().unwrap().to_string()))).collect()
    }

    fn run(filter: &str, errors_only: bool) -> Vec<String> {
        let entries = sample();
        shown(&collect(entries.iter().map(|(u, l)| (u.as_str(), l.as_slice())), Path::new("/p"), filter, errors_only))
    }

    #[test]
    fn grouped_by_file_then_by_severity_and_position() {
        assert_eq!(
            run("", false),
            ["# README.md", "spelling", "# src/main.rs", "no severity", "mismatched types", "unused variable"],
            "no severity counts as an error; files without diagnostics are left out"
        );
    }

    #[test]
    fn the_filter_matches_message_source_code_or_path() {
        assert_eq!(run("MISMATCHED", false), ["# src/main.rs", "mismatched types"]);
        assert_eq!(run("readme", false), ["# README.md", "spelling"]);
        assert_eq!(run("e0308", false).len(), 6, "the code");
        assert!(run("nothing like this", false).is_empty());
    }

    #[test]
    fn errors_only() {
        assert_eq!(run("", true), ["# src/main.rs", "no severity", "mismatched types"]);
    }

    #[test]
    fn folded_files_keep_their_header() {
        let entries = sample();
        let files = collect(entries.iter().map(|(u, l)| (u.as_str(), l.as_slice())), Path::new("/p"), "", false);
        let collapsed = HashSet::from([PathBuf::from("/p/src/main.rs")]);
        assert_eq!(rows(&files, &collapsed), [Row::File(0), Row::Item(0, 0), Row::File(1)]);
    }

    #[test]
    fn source_and_code_like_vs_code() {
        let mut d = diag(0, 0, None, "x");
        assert_eq!(source_and_code(&d), "rustc(E0308)");
        d.code = None;
        assert_eq!(source_and_code(&d), "rustc");
        d.source = None;
        assert_eq!(source_and_code(&d), "");
    }
}
