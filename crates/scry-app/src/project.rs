//! One project tab: three pane cards (files | diff | agent) and the status bar (spec: UI mockup).
//! Stays alive while its tab is in the background.

use gpui::{
    AnyElement, Context, Div, Entity, FontWeight, IntoElement, MouseButton, MouseDownEvent, MouseMoveEvent,
    MouseUpEvent, Render, Task, Window, div, prelude::*, px,
};
use scry_core::{Change, FileDiff, Head, Repository, Side, Status};

use crate::file_list::{FileList, FileListEvent, status_color};
use crate::icons::{self, icon};
use crate::theme::{MONO_FONT, Theme};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DiffMode {
    SideBySide,
    Inline,
}

impl DiffMode {
    pub fn label(self) -> &'static str {
        match self {
            DiffMode::SideBySide => "Side by Side",
            DiffMode::Inline => "Inline",
        }
    }

    pub fn toggled(self) -> Self {
        match self {
            DiffMode::SideBySide => DiffMode::Inline,
            DiffMode::Inline => DiffMode::SideBySide,
        }
    }
}

/// What the diff card shows for the selected file until the diff view lands (phase 4).
#[derive(Clone, Debug)]
pub enum Summary {
    Loading,
    Text { added: usize, removed: usize, hunks: usize },
    Binary,
    TooLarge(usize),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Divider {
    Files,
    Agent,
}

/// Space around and between the pane cards; the gaps double as resize handles.
pub const GAP: f32 = 6.0;
const CARD_RADIUS: f32 = 8.0;
const MIN_FILES: f32 = 170.0;
const MAX_FILES: f32 = 600.0;
const MIN_AGENT: f32 = 220.0;
const MAX_AGENT: f32 = 900.0;
const MIN_DIFF: f32 = 360.0;
const STATUS_BAR_HEIGHT: f32 = 24.0;
const ICON_STRIP_HEIGHT: f32 = 32.0;
const TITLE_ROW_HEIGHT: f32 = 30.0;

pub struct Project {
    pub repository: Repository,
    pub head: Option<Head>,
    /// Latest `git status`; `None` until the first load finishes.
    pub status: Option<Status>,
    /// Why the last status load failed, shown in the status bar.
    pub status_error: Option<String>,
    /// Distinct changed files, for the tab badge.
    pub change_count: usize,
    /// The repo changed while this tab was in the background.
    pub has_unseen_activity: bool,
    pub diff_mode: DiffMode,
    pub show_files: bool,
    pub show_agent: bool,
    files_width: f32,
    agent_width: f32,
    dragging: Option<Divider>,
    pub file_list: Entity<FileList>,
    /// The selected file row, if any.
    pub selected: Option<Change>,
    summary: Option<Summary>,
    _summary_task: Option<Task<()>>,
}

impl Project {
    pub fn new(repository: Repository, cx: &mut Context<Self>) -> Self {
        let project = Self {
            repository,
            head: None,
            status: None,
            status_error: None,
            change_count: 0,
            has_unseen_activity: false,
            diff_mode: DiffMode::SideBySide,
            show_files: true,
            show_agent: true,
            files_width: 280.0,
            agent_width: 400.0,
            dragging: None,
            file_list: cx.new(FileList::new),
            selected: None,
            summary: None,
            _summary_task: None,
        };
        cx.subscribe(&project.file_list, |this, _, event, cx| match event {
            FileListEvent::SelectionChanged(change) => this.select(change.clone(), cx),
            // Opening in the editor arrives with the editor milestone.
            FileListEvent::Open(_) => {}
        })
        .detach();
        project.refresh(cx);
        project
    }

    pub fn name(&self) -> String {
        self.repository.name()
    }

    pub fn branch(&self) -> String {
        self.head.as_ref().map(|h| h.display_name().to_string()).unwrap_or_default()
    }

    /// Reloads the branch and `git status` on a background thread.
    /// (The file watcher will call this on every change in a later milestone.)
    pub fn refresh(&self, cx: &mut Context<Self>) {
        let repository = self.repository.clone();
        cx.spawn(async move |this, cx| {
            let (head, status) = cx
                .background_executor()
                .spawn(async move { (repository.head().ok(), repository.status()) })
                .await;
            this.update(cx, |this, cx| {
                this.head = head;
                match status {
                    Ok(status) => {
                        this.change_count = status.counts().files;
                        this.file_list.update(cx, |list, cx| list.set_status(status.clone(), cx));
                        this.status = Some(status);
                        this.status_error = None;
                    }
                    Err(error) => {
                        let message = error.to_string();
                        this.file_list.update(cx, |list, cx| list.set_error(message.clone(), cx));
                        this.status_error = Some(message);
                    }
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    /// A file row was selected: load both sides and summarize the diff in the background.
    fn select(&mut self, change: Option<Change>, cx: &mut Context<Self>) {
        self.selected = change.clone();
        self.summary = change.as_ref().map(|_| Summary::Loading);
        self._summary_task = change.map(|change| {
            let repository = self.repository.clone();
            cx.spawn(async move |this, cx| {
                let summary = cx
                    .background_executor()
                    .spawn(async move {
                        let contents = repository.contents(&change);
                        match (&contents.old, &contents.new) {
                            (Side::TooLarge(n), _) | (_, Side::TooLarge(n)) => Summary::TooLarge(*n),
                            (Side::Binary, _) | (_, Side::Binary) => Summary::Binary,
                            _ => {
                                let diff = FileDiff::compute(
                                    contents.old.text().unwrap_or(""),
                                    contents.new.text().unwrap_or(""),
                                );
                                let (added, removed) = diff.stats();
                                Summary::Text { added, removed, hunks: diff.hunks.len() }
                            }
                        }
                    })
                    .await;
                this.update(cx, |this, cx| {
                    this.summary = Some(summary);
                    cx.notify();
                })
                .ok();
            })
        });
        cx.notify();
    }

    pub fn focus_file_list(&self, window: &mut Window, cx: &mut Context<Self>) {
        self.file_list.read(cx).focus_list(window);
    }

    pub fn focus_filter(&self, window: &mut Window, cx: &mut Context<Self>) {
        self.file_list.read(cx).focus_filter(window);
    }

    pub fn set_diff_mode(&mut self, mode: DiffMode, cx: &mut Context<Self>) {
        self.diff_mode = mode;
        cx.notify();
    }

    pub fn toggle_files(&mut self, cx: &mut Context<Self>) {
        self.show_files = !self.show_files;
        cx.notify();
    }

    pub fn toggle_agent(&mut self, cx: &mut Context<Self>) {
        self.show_agent = !self.show_agent;
        cx.notify();
    }

    // MARK: Resizing by dragging the gaps between cards

    fn drag(&mut self, event: &MouseMoveEvent, window: &mut Window, cx: &mut Context<Self>) {
        let Some(divider) = self.dragging else { return };
        if event.pressed_button != Some(MouseButton::Left) {
            self.dragging = None;
            return;
        }
        let x = f32::from(event.position.x);
        let width = f32::from(window.viewport_size().width);
        match divider {
            Divider::Files => {
                let agent = if self.show_agent { self.agent_width + GAP } else { 0.0 };
                let max = MAX_FILES.min(width - agent - MIN_DIFF - 3.0 * GAP).max(MIN_FILES);
                self.files_width = (x - GAP - GAP / 2.0).clamp(MIN_FILES, max);
            }
            Divider::Agent => {
                let files = if self.show_files { self.files_width + GAP } else { 0.0 };
                let max = MAX_AGENT.min(width - files - MIN_DIFF - 3.0 * GAP).max(MIN_AGENT);
                self.agent_width = (width - x - GAP - GAP / 2.0).clamp(MIN_AGENT, max);
            }
        }
        cx.notify();
    }
}

impl Render for Project {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = Theme::get(cx).clone();

        // Narrow windows: the agent pane collapses first, then the file list (spec).
        let width = f32::from(window.viewport_size().width);
        let mut show_agent = self.show_agent;
        let mut show_files = self.show_files;
        let files_space = if show_files { self.files_width + GAP } else { 0.0 };
        if show_agent && width - self.agent_width - files_space - 3.0 * GAP < MIN_DIFF {
            show_agent = false;
        }
        if show_files && width - self.files_width - 3.0 * GAP < MIN_DIFF {
            show_files = false;
        }

        let mut cards = div().flex().flex_row().flex_1().min_h_0().px(px(GAP)).pt(px(GAP));
        if show_files {
            cards = cards
                .child(self.render_files(&theme))
                .child(gap_handle("files-gap", cx.listener(|this, _: &MouseDownEvent, _, _| {
                    this.dragging = Some(Divider::Files)
                })));
        }
        cards = cards.child(self.render_diff(&theme));
        if show_agent {
            cards = cards
                .child(gap_handle("agent-gap", cx.listener(|this, _: &MouseDownEvent, _, _| {
                    this.dragging = Some(Divider::Agent)
                })))
                .child(self.render_agent(&theme));
        }

        div()
            .flex()
            .flex_col()
            .size_full()
            .bg(theme.window_bg)
            .on_mouse_move(cx.listener(Self::drag))
            .on_mouse_up(MouseButton::Left, cx.listener(|this, _: &MouseUpEvent, _, _| this.dragging = None))
            .child(cards)
            .child(self.render_status_bar(&theme, cx))
    }
}

impl Project {
    fn render_files(&self, theme: &Theme) -> impl IntoElement {
        card(theme)
            .w(px(self.files_width))
            .flex_none()
            .child(icon_strip(theme, vec![strip_icon(theme, icons::SOURCE_CONTROL, true)]))
            .child(title_row(theme, "Source Control", vec![icon_button(theme, icons::ELLIPSIS, true)]))
            .child(self.file_list.clone())
    }

    fn render_diff(&self, theme: &Theme) -> impl IntoElement {
        let breadcrumb = div()
            .flex()
            .flex_none()
            .items_center()
            .h(px(30.))
            .px_3()
            .gap_1()
            .border_b_1()
            .border_color(theme.card_border)
            .text_size(px(12.))
            .text_color(theme.description)
            .child(self.name())
            .children(self.breadcrumb_parts(theme))
            .child(div().flex_1())
            .child(icon_button(theme, icons::CHEVRON_LEFT, false))
            .child(icon_button(theme, icons::CHEVRON_RIGHT, false));

        card(theme)
            .flex_1()
            .min_w_0()
            .child(breadcrumb)
            .child(
                div()
                    .flex()
                    .flex_col()
                    .flex_1()
                    .items_center()
                    .justify_center()
                    .gap_1()
                    .children(self.render_summary(theme)),
            )
    }

    /// `› folder › file` after the repo name.
    fn breadcrumb_parts(&self, theme: &Theme) -> Vec<AnyElement> {
        let chevron = || icon(icons::CHEVRON_RIGHT, 12.).text_color(theme.description).into_any_element();
        let Some(change) = &self.selected else {
            return vec![chevron(), div().child("No file selected").into_any_element()];
        };
        let mut parts = Vec::new();
        for segment in change.path.split('/') {
            parts.push(chevron());
            parts.push(div().child(segment.to_string()).into_any_element());
        }
        if let Some(last) = parts.pop() {
            let color = status_color(theme, change.status);
            parts.push(div().text_color(color).child(last).into_any_element());
        }
        parts
    }

    fn render_summary(&self, theme: &Theme) -> Vec<AnyElement> {
        let line = |text: String, size: f32, color| div().text_size(px(size)).text_color(color).child(text).into_any_element();
        let (Some(change), Some(summary)) = (&self.selected, &self.summary) else {
            return vec![
                line("No file selected".into(), 16., theme.description),
                line("Select a changed file in Source Control to see its diff.".into(), 12., theme.disabled),
            ];
        };
        let name = change.path.rsplit('/').next().unwrap_or(&change.path).to_string();
        let detail = match summary {
            Summary::Loading => line("Loading…".into(), 12., theme.disabled),
            Summary::Binary => line("Binary file".into(), 12., theme.description),
            Summary::TooLarge(bytes) => line(format!("Too large to diff ({:.1} MB)", *bytes as f64 / 1_048_576.0), 12., theme.description),
            Summary::Text { added: 0, removed: 0, .. } => line("No textual changes".into(), 12., theme.description),
            Summary::Text { added, removed, hunks } => div()
                .flex()
                .gap_2()
                .text_size(px(13.))
                .child(div().text_color(theme.git_added).child(format!("+{added}")))
                .child(div().text_color(theme.git_deleted).child(format!("−{removed}")))
                .child(div().text_color(theme.description).child(format!("in {hunks} {}", if *hunks == 1 { "change" } else { "changes" })))
                .into_any_element(),
        };
        vec![line(name, 16., status_color(theme, change.status)), detail]
    }

    fn render_agent(&self, theme: &Theme) -> impl IntoElement {
        card(theme)
            .w(px(self.agent_width))
            .flex_none()
            .child(icon_strip(theme, vec![strip_icon(theme, icons::TERMINAL, true)]))
            .child(title_row(
                theme,
                "Agent",
                vec![icon_button(theme, icons::REFRESH, false), icon_button(theme, icons::CLEAR_ALL, false)],
            ))
            .child(
                div()
                    .flex()
                    .flex_1()
                    .items_center()
                    .justify_center()
                    .font_family(MONO_FONT)
                    .text_size(px(12.))
                    .text_color(theme.disabled)
                    .child("Terminal not connected yet"),
            )
    }

    fn render_status_bar(&self, theme: &Theme, cx: &mut Context<Self>) -> impl IntoElement {
        let mut branch = self.head.as_ref().map(|h| h.display_name().to_string()).unwrap_or_else(|| "…".into());
        let counts = self.status.as_ref().map(|s| s.counts()).unwrap_or_default();
        // Ahead/behind the upstream, like VS Code's sync indicator.
        if let Some(info) = self.status.as_ref().map(|s| &s.branch).filter(|b| b.upstream.is_some()) {
            branch = format!("{branch} ↑{} ↓{}", info.ahead, info.behind);
        }
        let branch_icon = if matches!(self.head, Some(Head::Detached(_))) { icons::GIT_COMMIT } else { icons::GIT_BRANCH };
        let count = |letter: &str, n: usize, color| {
            div().text_color(if n > 0 { color } else { theme.disabled }).child(format!("{letter} {n}"))
        };

        div()
            .flex()
            .flex_none()
            .items_center()
            .h(px(STATUS_BAR_HEIGHT))
            .px(px(GAP + 6.))
            .gap_3()
            .text_size(px(12.))
            .text_color(theme.description)
            .child(
                div()
                    .px_1p5()
                    .rounded_sm()
                    .bg(theme.mode_normal)
                    .text_color(gpui::white())
                    .font_weight(FontWeight::BOLD)
                    .text_size(px(11.))
                    .child("NORMAL"),
            )
            .child(div().flex().items_center().gap_1().child(icon(branch_icon, 14.).text_color(theme.description)).child(branch))
            .child(
                div()
                    .flex()
                    .gap_2()
                    .child(count("M", counts.modified, theme.git_modified))
                    .child(count("A", counts.added, theme.git_added))
                    .child(count("D", counts.deleted, theme.git_deleted))
                    .when(counts.conflicted > 0, |d| d.child(count("!", counts.conflicted, theme.git_conflict))),
            )
            .child(div().flex_1())
            .child(self.selected.as_ref().map(|c| c.path.clone()).unwrap_or_else(|| "No file".into()))
            .child(
                div()
                    .id("diff-mode")
                    .px_1()
                    .rounded_sm()
                    .cursor_pointer()
                    .hover(|s| s.bg(theme.button_hover_bg).text_color(theme.foreground))
                    .child(self.diff_mode.label())
                    .on_click(cx.listener(|this, _, _, cx| {
                        let mode = this.diff_mode.toggled();
                        this.set_diff_mode(mode, cx);
                    })),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_1()
                    // The file watcher arrives in a later milestone.
                    .child(icon(icons::CIRCLE_FILLED, 8.).text_color(theme.disabled))
                    .child("Not watching"),
            )
    }
}

/// A rounded pane card (spec: floating panels).
fn card(theme: &Theme) -> Div {
    div()
        .flex()
        .flex_col()
        .h_full()
        .overflow_hidden()
        .rounded(px(CARD_RADIUS))
        .border_1()
        .border_color(theme.card_border)
        .bg(theme.card_bg)
}

/// The icon row at the top of a side card (VS Code's activity bar, moved into the card).
fn icon_strip(theme: &Theme, icons: Vec<AnyElement>) -> Div {
    div()
        .flex()
        .flex_none()
        .items_center()
        .gap_1()
        .h(px(ICON_STRIP_HEIGHT))
        .px_2()
        .border_b_1()
        .border_color(theme.card_border)
        .children(icons)
}

fn strip_icon(theme: &Theme, glyph: &'static str, active: bool) -> AnyElement {
    div()
        .flex()
        .items_center()
        .justify_center()
        .size(px(26.))
        .rounded_md()
        .when(active, |d| d.bg(theme.button_hover_bg))
        .child(icon(glyph, 16.).text_color(if active { theme.foreground } else { theme.description }))
        .into_any_element()
}

/// "Source Control ⋯" / "Agent ↻ ⌫": bold title on the left, actions on the right.
fn title_row(theme: &Theme, title: &'static str, actions: Vec<AnyElement>) -> Div {
    div()
        .flex()
        .flex_none()
        .items_center()
        .h(px(TITLE_ROW_HEIGHT))
        .pl_3()
        .pr_1p5()
        .text_size(px(12.))
        .font_weight(FontWeight::SEMIBOLD)
        .text_color(theme.side_bar_title)
        .child(title)
        .child(div().flex_1())
        .children(actions)
}

/// A small square Codicon button.
pub fn icon_button(theme: &Theme, glyph: &'static str, enabled: bool) -> AnyElement {
    div()
        .flex()
        .items_center()
        .justify_center()
        .size(px(22.))
        .rounded_md()
        .when(enabled, |d| d.hover(|s| s.bg(theme.button_hover_bg)))
        .child(icon(glyph, 16.).text_color(if enabled { theme.description } else { theme.disabled }))
        .into_any_element()
}

/// The gap between two cards; dragging it resizes them.
fn gap_handle(id: &'static str, on_down: impl Fn(&MouseDownEvent, &mut Window, &mut gpui::App) + 'static) -> impl IntoElement {
    div()
        .id(id)
        .flex_none()
        .w(px(GAP))
        .h_full()
        .cursor_col_resize()
        .on_mouse_down(MouseButton::Left, on_down)
}
