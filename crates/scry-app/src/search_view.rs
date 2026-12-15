//! VS Code's Search view (spec 6.8), the side pane's third tab: a query (match case, whole word,
//! regex), a replacement, files to include / exclude, and the matches across the project grouped
//! by file. The project runs the search and the replacements; this view holds the fields and the
//! results.

use std::collections::HashSet;
use std::ops::Range;
use std::time::Duration;

use gpui::{
    AnyElement, Context, Entity, EventEmitter, FocusHandle, IntoElement, Render, ScrollStrategy,
    Task, UniformListScrollHandle, Window, div, prelude::*, px, uniform_list,
};
use scry_core::search::{Query, SearchFields, SearchResult};

use crate::actions::*;
use crate::find_bar::{field_box, toggle_button};
use crate::icons::{self, icon};
use crate::text_input::{self, TextInput};
use crate::theme::Theme;

const ROW_HEIGHT: f32 = 22.0;
/// How long typing rests before the search runs.
const DEBOUNCE: Duration = Duration::from_millis(300);

/// What the project acts on.
pub enum SearchEvent {
    /// Search the project (an empty query clears the results).
    Run { query: Query, include: String, exclude: String },
    /// Show a match in the editor (selected); `focus` moves focus there too.
    Open { path: String, range: Range<usize>, focus: bool },
    /// Replace these matches (by file, relative paths); `confirm` asks first (Replace All).
    Replace { files: Vec<(String, Vec<Range<usize>>)>, query: Query, replacement: String, confirm: bool },
    /// Esc: back to the editor.
    Leave,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Row {
    File(usize),
    Match(usize, usize),
}

pub struct SearchView {
    query_input: Entity<TextInput>,
    replace_input: Entity<TextInput>,
    include_input: Entity<TextInput>,
    exclude_input: Entity<TextInput>,
    case: bool,
    word: bool,
    regex: bool,
    replace_shown: bool,
    details_shown: bool,
    /// The results, as last searched (dismissed matches taken out), and the query they're for.
    result: SearchResult,
    searched: Option<Query>,
    error: Option<String>,
    searching: bool,
    collapsed: HashSet<String>,
    rows: Vec<Row>,
    selected: Option<usize>,
    focus: FocusHandle,
    scroll: UniformListScrollHandle,
    _debounce: Option<Task<()>>,
}

impl EventEmitter<SearchEvent> for SearchView {}

impl SearchView {
    pub fn new(cx: &mut Context<Self>) -> Self {
        let field = |placeholder: &'static str, cx: &mut Context<Self>, search: bool| {
            let input = cx.new(|cx| TextInput::new(placeholder, cx));
            cx.subscribe(&input, move |this, _, _: &text_input::Changed, cx| {
                if search {
                    this.schedule(cx);
                }
                cx.notify();
            })
            .detach();
            input
        };
        let query_input = field("Search", cx, true);
        let replace_input = field("Replace", cx, false);
        let include_input = field("files to include", cx, true);
        let exclude_input = field("files to exclude", cx, true);
        Self {
            query_input,
            replace_input,
            include_input,
            exclude_input,
            case: false,
            word: false,
            regex: false,
            replace_shown: false,
            details_shown: false,
            result: SearchResult::default(),
            searched: None,
            error: None,
            searching: false,
            collapsed: HashSet::new(),
            rows: Vec::new(),
            selected: None,
            focus: cx.focus_handle(),
            scroll: UniformListScrollHandle::new(),
            _debounce: None,
        }
    }

    pub fn query(&self, cx: &gpui::App) -> Query {
        Query { text: self.query_input.read(cx).text().to_string(), case: self.case, word: self.word, regex: self.regex }
    }

    fn replacement(&self, cx: &gpui::App) -> String {
        self.replace_input.read(cx).text().to_string()
    }

    /// The fields, for the session.
    pub fn fields(&self, cx: &gpui::App) -> SearchFields {
        SearchFields {
            query: self.query(cx),
            replace: self.replacement(cx),
            include: self.include_input.read(cx).text().to_string(),
            exclude: self.exclude_input.read(cx).text().to_string(),
        }
    }

    /// Puts back the session's fields (and searches them).
    pub fn restore(&mut self, fields: &SearchFields, cx: &mut Context<Self>) {
        (self.case, self.word, self.regex) = (fields.query.case, fields.query.word, fields.query.regex);
        self.replace_shown = !fields.replace.is_empty();
        self.details_shown = !fields.include.is_empty() || !fields.exclude.is_empty();
        self.replace_input.update(cx, |i, cx| i.set_text(fields.replace.clone(), cx));
        self.include_input.update(cx, |i, cx| i.set_text(fields.include.clone(), cx));
        self.exclude_input.update(cx, |i, cx| i.set_text(fields.exclude.clone(), cx));
        self.query_input.update(cx, |i, cx| i.set_text(fields.query.text.clone(), cx));
    }

    /// ⇧⌘F: focuses the query (its text selected), filled with `seed` when given.
    pub fn focus_query(&mut self, seed: Option<String>, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(seed) = seed {
            self.query_input.update(cx, |i, cx| i.set_text(seed, cx));
        }
        self.query_input.update(cx, |i, cx| {
            i.select_all_text(cx);
            i.focus(window, cx);
        });
    }

    pub fn focus_list(&self, window: &mut Window, cx: &mut gpui::App) {
        window.focus(&self.focus, cx);
    }

    /// Keyboard focus is in the view (a field or the list).
    pub fn contains_focus(&self, window: &Window, cx: &gpui::App) -> bool {
        self.focus.is_focused(window)
            || [&self.query_input, &self.replace_input, &self.include_input, &self.exclude_input].iter().any(|i| i.read(cx).is_focused(window))
    }

    /// Searches a moment after the last change to a field.
    fn schedule(&mut self, cx: &mut Context<Self>) {
        self._debounce = Some(cx.spawn(async move |this, cx| {
            cx.background_executor().timer(DEBOUNCE).await;
            this.update(cx, |this, cx| this.run(cx)).ok();
        }));
    }

    /// Searches now (the refresh button, after a replace).
    pub fn run(&mut self, cx: &mut Context<Self>) {
        self._debounce = None;
        let query = self.query(cx);
        if let Err(error) = query.compile().map(|_| ()).or_else(|e| if query.is_empty() { Ok(()) } else { Err(e) }) {
            self.error = Some(error);
            self.set_result_inner(SearchResult::default(), None, cx);
            return;
        }
        self.error = None;
        self.searching = !query.is_empty();
        let (include, exclude) = (self.include_input.read(cx).text().to_string(), self.exclude_input.read(cx).text().to_string());
        cx.emit(SearchEvent::Run { query, include, exclude });
        cx.notify();
    }

    /// The project's results for `query` (ignored when the fields have moved on).
    pub fn set_result(&mut self, query: &Query, result: Result<SearchResult, String>, cx: &mut Context<Self>) {
        if *query != self.query(cx) {
            return;
        }
        self.searching = false;
        match result {
            Ok(result) => {
                self.error = None;
                self.set_result_inner(result, Some(query.clone()), cx);
            }
            Err(error) => {
                self.error = Some(error);
                self.set_result_inner(SearchResult::default(), None, cx);
            }
        }
    }

    fn set_result_inner(&mut self, result: SearchResult, searched: Option<Query>, cx: &mut Context<Self>) {
        let selected_key = self.selected.and_then(|i| self.key(i));
        self.result = result;
        self.searched = searched;
        self.rebuild();
        self.selected = selected_key.and_then(|key| (0..self.rows.len()).find(|&i| self.key(i).as_ref() == Some(&key)));
        cx.notify();
    }

    fn rebuild(&mut self) {
        self.rows = rows(&self.result, &self.collapsed);
        if self.selected.is_some_and(|i| i >= self.rows.len()) {
            self.selected = self.rows.len().checked_sub(1);
        }
    }

    /// A row's identity across updates: its file, and its match's place there.
    fn key(&self, index: usize) -> Option<(String, Option<usize>)> {
        Some(match *self.rows.get(index)? {
            Row::File(f) => (self.result.files[f].path.clone(), None),
            Row::Match(f, m) => (self.result.files[f].path.clone(), Some(self.result.files[f].matches[m].range.start)),
        })
    }

    fn select(&mut self, index: usize, cx: &mut Context<Self>) {
        if index >= self.rows.len() {
            return;
        }
        self.selected = Some(index);
        self.scroll.scroll_to_item(index, ScrollStrategy::Top);
        cx.notify();
    }

    fn toggle_file(&mut self, file: usize, cx: &mut Context<Self>) {
        let path = self.result.files[file].path.clone();
        if !self.collapsed.remove(&path) {
            self.collapsed.insert(path);
        }
        self.rebuild();
        if let Some(header) = self.rows.iter().position(|r| *r == Row::File(file)) {
            self.selected = Some(header);
        }
        cx.notify();
    }

    fn open(&mut self, index: usize, focus: bool, cx: &mut Context<Self>) {
        let Some(Row::Match(f, m)) = self.rows.get(index).copied() else { return };
        let file = &self.result.files[f];
        let found = &file.matches[m];
        cx.emit(SearchEvent::Open { path: file.path.clone(), range: found.range.clone(), focus });
    }

    /// Takes a match (or a file's matches) out of the results.
    fn dismiss(&mut self, row: Row, cx: &mut Context<Self>) {
        match row {
            Row::File(f) => {
                self.result.files.remove(f);
            }
            Row::Match(f, m) => {
                let file = &mut self.result.files[f];
                file.matches.remove(m);
                if file.matches.is_empty() {
                    self.result.files.remove(f);
                }
            }
        }
        self.rebuild();
        cx.notify();
    }

    /// The matches a row stands for, by file.
    fn matches_of(&self, row: Row) -> Vec<(String, Vec<Range<usize>>)> {
        let ranges = |f: usize, only: Option<usize>| {
            let file = &self.result.files[f];
            (file.path.clone(), file.matches.iter().enumerate().filter(|(m, _)| only.is_none_or(|o| o == *m)).map(|(_, x)| x.range.clone()).collect())
        };
        match row {
            Row::File(f) => vec![ranges(f, None)],
            Row::Match(f, m) => vec![ranges(f, Some(m))],
        }
    }

    fn replace(&mut self, files: Vec<(String, Vec<Range<usize>>)>, confirm: bool, cx: &mut Context<Self>) {
        let Some(query) = self.searched.clone() else { return };
        if files.iter().all(|(_, ranges)| ranges.is_empty()) {
            return;
        }
        cx.emit(SearchEvent::Replace { files, query, replacement: self.replacement(cx), confirm });
    }

    fn replace_all(&mut self, cx: &mut Context<Self>) {
        let files = (0..self.result.files.len()).flat_map(|f| self.matches_of(Row::File(f))).collect();
        self.replace(files, true, cx);
    }

    #[cfg(test)]
    pub fn result_for_test(&self) -> &SearchResult {
        &self.result
    }

    #[cfg(test)]
    pub fn all_matches_for_test(&self) -> Vec<(String, Vec<Range<usize>>)> {
        (0..self.result.files.len()).flat_map(|f| self.matches_of(Row::File(f))).collect()
    }

    fn collapse_all(&mut self, cx: &mut Context<Self>) {
        let all: HashSet<String> = self.result.files.iter().map(|f| f.path.clone()).collect();
        if self.collapsed.is_superset(&all) {
            self.collapsed.clear();
        } else {
            self.collapsed = all;
        }
        self.rebuild();
        cx.notify();
    }

    fn clear(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        for input in [&self.query_input, &self.replace_input] {
            input.update(cx, |i, cx| i.set_text("", cx));
        }
        self.run(cx);
        self.focus_query(None, window, cx);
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
            Some(Row::File(f)) if !self.collapsed.contains(&self.result.files[f].path) => self.toggle_file(f, cx),
            Some(Row::Match(f, _)) => {
                if let Some(header) = self.rows.iter().position(|r| *r == Row::File(f)) {
                    self.select(header, cx);
                }
            }
            _ => {}
        }
    }
    fn expand(&mut self, _: &Expand, _: &mut Window, cx: &mut Context<Self>) {
        if let Some(Row::File(f)) = self.selected.and_then(|i| self.rows.get(i)).copied()
            && self.collapsed.contains(&self.result.files[f].path)
        {
            self.toggle_file(f, cx);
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
            Some((index, Row::Match(..))) => self.open(index, true, cx),
            None => {}
        }
    }
    fn leave(&mut self, _: &LeaveSearch, _: &mut Window, cx: &mut Context<Self>) {
        cx.emit(SearchEvent::Leave);
    }
    /// Enter in the query: into the results.
    fn accept(&mut self, _: &AcceptSearch, window: &mut Window, cx: &mut Context<Self>) {
        self.run(cx);
        if let Some(first) = self.rows.iter().position(|r| matches!(r, Row::Match(..))) {
            self.select(first, cx);
        }
        self.focus_list(window, cx);
    }
    fn on_replace_all(&mut self, _: &ReplaceAllMatches, _: &mut Window, cx: &mut Context<Self>) {
        self.replace_all(cx);
    }
    fn on_toggle_case(&mut self, _: &ToggleMatchCase, _: &mut Window, cx: &mut Context<Self>) {
        self.case = !self.case;
        self.run(cx);
    }
    fn on_toggle_word(&mut self, _: &ToggleWholeWord, _: &mut Window, cx: &mut Context<Self>) {
        self.word = !self.word;
        self.run(cx);
    }
    fn on_toggle_regex(&mut self, _: &ToggleRegex, _: &mut Window, cx: &mut Context<Self>) {
        self.regex = !self.regex;
        self.run(cx);
    }
}

/// The visible rows: each file's header, then its matches unless folded.
fn rows(result: &SearchResult, collapsed: &HashSet<String>) -> Vec<Row> {
    let mut rows = Vec::new();
    for (f, file) in result.files.iter().enumerate() {
        rows.push(Row::File(f));
        if !collapsed.contains(&file.path) {
            rows.extend((0..file.matches.len()).map(|m| Row::Match(f, m)));
        }
    }
    rows
}

/// "3 results in 2 files".
fn summary(result: &SearchResult) -> String {
    let (n, files) = (result.match_count(), result.files.len());
    let plural = |n: usize, word: &str| if n == 1 { format!("1 {word}") } else { format!("{n} {word}s") };
    let more = if result.truncated { format!(" (stopped at {})", scry_core::search::MAX_MATCHES) } else { String::new() };
    format!("{} in {}{more}", plural(n, "result"), plural(files, "file"))
}

impl Render for SearchView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        crate::frame_counter::rendered("Search");
        let theme = Theme::get(cx).clone();
        let list_focused = self.focus.is_focused(window);
        let focused = |input: &Entity<TextInput>| input.read(cx).is_focused(window);
        let (case, word, regex, replace_shown, details_shown) = (self.case, self.word, self.regex, self.replace_shown, self.details_shown);

        let query_box = field_box("search-query", "SearchQuery", self.query_input.clone(), focused(&self.query_input), &theme)
            .when(self.error.is_some(), |d| d.border_color(theme.diagnostic_error))
            .on_click(cx.listener(|this, _, window, cx| this.query_input.update(cx, |i, cx| i.focus(window, cx))))
            .child(toggle_button("search-case", icons::CASE_SENSITIVE, case, "Match Case (⌥⌘C)", &theme).on_click(cx.listener(|this, _, _, cx| {
                cx.stop_propagation();
                this.case = !this.case;
                this.run(cx);
            })))
            .child(toggle_button("search-word", icons::WHOLE_WORD, word, "Match Whole Word (⌥⌘W)", &theme).on_click(cx.listener(|this, _, _, cx| {
                cx.stop_propagation();
                this.word = !this.word;
                this.run(cx);
            })))
            .child(toggle_button("search-regex", icons::REGEX, regex, "Use Regular Expression (⌥⌘R)", &theme).on_click(cx.listener(|this, _, _, cx| {
                cx.stop_propagation();
                this.regex = !this.regex;
                this.run(cx);
            })));
        let plain_box = |id: &'static str, input: &Entity<TextInput>, cx: &mut Context<Self>| {
            let input2 = input.clone();
            field_box(id, "SearchField", input.clone(), input.read(cx).is_focused(window), &theme)
                .on_click(cx.listener(move |_, _, window, cx| input2.update(cx, |i, cx| i.focus(window, cx))))
        };
        let fields = div()
            .flex()
            .flex_col()
            .flex_none()
            .gap_1()
            .px_2()
            .pb_1p5()
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_0p5()
                    .child(
                        toggle_button("search-toggle-replace", if replace_shown { icons::CHEVRON_DOWN } else { icons::CHEVRON_RIGHT }, false, "Toggle Replace", &theme).on_click(
                            cx.listener(|this, _, _, cx| {
                                this.replace_shown = !this.replace_shown;
                                cx.notify();
                            }),
                        ),
                    )
                    .child(query_box),
            )
            .when(replace_shown, |d| {
                d.child(
                    div()
                        .flex()
                        .items_center()
                        .gap_0p5()
                        .pl(px(22.))
                        .child(plain_box("search-replace", &self.replace_input, cx))
                        .child(
                            toggle_button("search-replace-all", icons::REPLACE_ALL, false, "Replace All (⌘Enter)", &theme)
                                .on_click(cx.listener(|this, _, _, cx| this.replace_all(cx))),
                        ),
                )
            })
            .child(
                div().flex().justify_end().child(
                    toggle_button("search-details", icons::ELLIPSIS, details_shown, "Toggle Search Details", &theme).on_click(cx.listener(|this, _, _, cx| {
                        this.details_shown = !this.details_shown;
                        cx.notify();
                    })),
                ),
            )
            .when(details_shown, |d| {
                d.child(div().pl(px(22.)).flex().child(plain_box("search-include", &self.include_input, cx)))
                    .child(div().pl(px(22.)).flex().child(plain_box("search-exclude", &self.exclude_input, cx)))
            });

        let message: Option<(String, bool)> = if let Some(error) = &self.error {
            Some((error.clone(), true))
        } else if self.searching && self.rows.is_empty() {
            Some(("Searching…".into(), false))
        } else if self.searched.as_ref().is_some_and(|q| !q.is_empty()) {
            Some((if self.result.files.is_empty() { "No results found".into() } else { summary(&self.result) }, false))
        } else {
            None
        };
        let summary_row = message.map(|(text, error)| {
            div()
                .flex()
                .flex_none()
                .items_center()
                .gap_1()
                .px_3()
                .pb_1()
                .text_size(px(11.))
                .text_color(if error { theme.diagnostic_error } else { theme.description })
                .child(div().flex_1().truncate().child(text))
                .when(!self.result.files.is_empty(), |d| {
                    d.child(
                        toggle_button("search-collapse-all", icons::COLLAPSE_ALL, false, "Collapse All", &theme).on_click(cx.listener(|this, _, _, cx| this.collapse_all(cx))),
                    )
                    .child(toggle_button("search-clear", icons::CLEAR_ALL, false, "Clear Search Results", &theme).on_click(cx.listener(|this, _, window, cx| this.clear(window, cx))))
                })
        });

        let list = uniform_list(
            "search-rows",
            self.rows.len(),
            cx.processor(move |this, range: Range<usize>, _window, cx| {
                let theme = Theme::get(cx).clone();
                range.map(|index| this.render_row(index, list_focused, &theme, cx)).collect::<Vec<_>>()
            }),
        )
        .track_scroll(&self.scroll)
        .flex_1();

        // `size_full`: this view is cached, so it's laid out as its own root and must fill it.
        div()
            .id("search-view")
            .key_context("SearchView")
            .on_action(cx.listener(Self::on_replace_all))
            .on_action(cx.listener(Self::on_toggle_case))
            .on_action(cx.listener(Self::on_toggle_word))
            .on_action(cx.listener(Self::on_toggle_regex))
            .on_action(cx.listener(Self::leave))
            .on_action(cx.listener(Self::accept))
            .flex()
            .flex_col()
            .size_full()
            .min_h_0()
            .child(fields)
            .children(summary_row)
            .child(
                div()
                    .id("search-results")
                    .key_context("Search")
                    .track_focus(&self.focus)
                    .on_action(cx.listener(Self::select_next))
                    .on_action(cx.listener(Self::select_previous))
                    .on_action(cx.listener(Self::select_first))
                    .on_action(cx.listener(Self::select_last))
                    .on_action(cx.listener(Self::collapse))
                    .on_action(cx.listener(Self::expand))
                    .on_action(cx.listener(Self::toggle_group))
                    .on_action(cx.listener(Self::open_selected))
                    .flex()
                    .flex_col()
                    .flex_1()
                    .min_h_0()
                    .child(list),
            )
    }
}

impl SearchView {
    /// The hover buttons: replace (with the replace field open) and dismiss.
    fn row_actions(&self, index: usize, row: Row, selected: bool, theme: &Theme, cx: &mut Context<Self>) -> impl IntoElement {
        let button = |id: &'static str, glyph: &'static str| {
            div()
                .id((id, index))
                .flex()
                .flex_none()
                .items_center()
                .justify_center()
                .size(px(20.))
                .rounded_sm()
                .cursor_pointer()
                .hover(|s| s.bg(theme.button_hover_bg))
                .child(icon(glyph, 14.).text_color(theme.foreground))
        };
        div()
            .flex()
            .flex_none()
            .items_center()
            .gap_0p5()
            .when(self.replace_shown, |d| {
                d.child(button("search-row-replace", if matches!(row, Row::File(_)) { icons::REPLACE_ALL } else { icons::REPLACE }).on_click(cx.listener(
                    move |this, _, _, cx| {
                        cx.stop_propagation();
                        let files = this.matches_of(row);
                        this.replace(files, false, cx);
                    },
                )))
            })
            .child(button("search-row-dismiss", icons::CLOSE).on_click(cx.listener(move |this, _, _, cx| {
                cx.stop_propagation();
                this.dismiss(row, cx);
            })))
            .when(!selected, |d| d.invisible().group_hover(format!("search-row-{index}"), |s| s.visible()))
    }

    fn render_row(&self, index: usize, list_focused: bool, theme: &Theme, cx: &mut Context<Self>) -> AnyElement {
        let is_selected = self.selected == Some(index);
        let row_kind = self.rows[index];
        let row = div()
            .id(("search-row", index))
            .group(format!("search-row-{index}"))
            .flex()
            .items_center()
            .h(px(ROW_HEIGHT))
            .w_full()
            .pr_2()
            .gap_1p5()
            .cursor_pointer()
            .when(is_selected && list_focused, |d| d.bg(theme.list_active_bg).border_1().border_color(theme.list_focus_outline))
            .when(is_selected && !list_focused, |d| d.bg(theme.list_inactive_bg))
            .when(!is_selected, |d| d.hover(|s| s.bg(theme.list_hover_bg)));
        match row_kind {
            Row::File(f) => {
                let file = &self.result.files[f];
                let collapsed = self.collapsed.contains(&file.path);
                let (dir, name) = match file.path.rsplit_once('/') {
                    Some((dir, name)) => (dir.to_string(), name.to_string()),
                    None => (String::new(), file.path.clone()),
                };
                row.pl_1()
                    .child(icon(if collapsed { icons::CHEVRON_RIGHT } else { icons::CHEVRON_DOWN }, 16.).text_color(theme.foreground))
                    .child(icon(icons::for_file(&file.path), 16.).text_color(theme.foreground))
                    .child(div().flex_none().child(name))
                    .child(div().flex_1().min_w_0().truncate().text_size(px(11.)).text_color(theme.description).child(dir))
                    .child(self.row_actions(index, row_kind, is_selected, theme, cx))
                    .child(div().flex_none().px_1p5().rounded_full().text_size(px(10.)).bg(theme.badge_bg).text_color(theme.badge_fg).child(file.matches.len().to_string()))
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.focus_list(window, cx);
                        this.select(index, cx);
                        this.toggle_file(f, cx);
                    }))
                    .into_any_element()
            }
            Row::Match(f, m) => {
                let found = &self.result.files[f].matches[m];
                let text = &found.preview;
                let at = found.preview_match.clone();
                let (before, hit, after) = (text[..at.start].to_string(), text[at.clone()].to_string(), text[at.end..].to_string());
                let replacement = self.replace_shown.then(|| self.replacement(cx)).filter(|r| !r.is_empty());
                let hit = match &replacement {
                    // The match struck through, then what replaces it.
                    Some(new) => div()
                        .flex()
                        .flex_none()
                        .child(div().line_through().bg(theme.diff_removed_text).child(hit))
                        .child(div().bg(theme.diff_inserted_text).child(new.clone()))
                        .into_any_element(),
                    None => div().flex_none().bg(theme.find_match_bg).rounded_sm().child(hit).into_any_element(),
                };
                row.pl(px(28.))
                    .child(
                        div()
                            .flex()
                            .flex_1()
                            .min_w_0()
                            .overflow_hidden()
                            .whitespace_nowrap()
                            .child(div().flex_none().child(before))
                            .child(hit)
                            .child(div().flex_1().min_w_0().truncate().child(after)),
                    )
                    .child(self.row_actions(index, row_kind, is_selected, theme, cx))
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
    use scry_core::search::{FileMatches, Match};

    fn found(line: u32) -> Match {
        Match { range: 0..1, line, column: 0, preview: "x".into(), preview_match: 0..1 }
    }

    fn sample() -> SearchResult {
        SearchResult {
            files: vec![
                FileMatches { path: "a.rs".into(), matches: vec![found(0), found(3)] },
                FileMatches { path: "src/b.rs".into(), matches: vec![found(1)] },
            ],
            truncated: false,
        }
    }

    #[test]
    fn rows_group_matches_under_their_files() {
        assert_eq!(rows(&sample(), &HashSet::new()), [Row::File(0), Row::Match(0, 0), Row::Match(0, 1), Row::File(1), Row::Match(1, 0)]);
        let folded = HashSet::from(["a.rs".to_string()]);
        assert_eq!(rows(&sample(), &folded), [Row::File(0), Row::File(1), Row::Match(1, 0)]);
    }

    #[test]
    fn the_summary_counts_results_and_files() {
        assert_eq!(summary(&sample()), "3 results in 2 files");
        let one = SearchResult { files: vec![FileMatches { path: "a".into(), matches: vec![found(0)] }], truncated: true };
        assert_eq!(summary(&one), "1 result in 1 file (stopped at 20000)");
    }
}
