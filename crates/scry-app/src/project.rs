//! One project: three pane cards (files | the active tab's panes | agent) and the status bar
//! (spec 4.1), plus its tabs (9.8). Stays alive while another project is on screen.

use gpui::{
    AnyElement, Bounds, Context, Div, Entity, FontWeight, IntoElement, MouseButton, MouseDownEvent, MouseMoveEvent,
    MouseUpEvent, Pixels, Render, Task, WeakEntity, Window, div, prelude::*, px,
};
use gpui::AnimationExt as _;
use std::cell::RefCell;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::Arc;

use futures::StreamExt as _;
use scry_core::{Change, FileDiff, FileStatus, FloatState, GroupLayout, GroupState, Head, SavedTab, Side, SpaceState, Status, TabState, WatchEvent};

use crate::backend::{Backend, WatchGuard};
use crate::diff_view::{DiffContent, DiffData, DiffView, DiffViewEvent};
use crate::settings::Settings;
use crate::terminal::{TerminalEvent, TerminalView};
use crate::editor_area::Tab;
pub use crate::editor_groups::EditorItem;
use crate::editor_groups::{Axis, Direction, DropZone, Edges, Floating, Group, GroupId, Layout, Space};
use crate::explorer::{Explorer, ExplorerEvent};
use crate::file_editor::{FileEditor, FileEditorEvent};
use crate::lsp::{LspEvent, LspManager};
use crate::problems::{ProblemsEvent, ProblemsPanel};
use crate::search_view::{SearchEvent, SearchView};
use crate::quick_open::{QuickOpen, QuickOpenEvent};
use crate::file_list::{CommitMode, FileList, FileListEvent, status_color};
use crate::icons::{self, icon};
use crate::settings::Fonts;
use crate::theme::Theme;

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

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Divider {
    Files,
    Agent,
    /// The line above the bottom panel (spec 5.4).
    Panel,
}

/// The line between two panes (spec 4.3); a wider grab area over it resizes them (5.4).
const DIVIDER: f32 = 1.0;
const MIN_FILES: f32 = 170.0;
const MAX_FILES: f32 = 600.0;
const MIN_AGENT: f32 = 220.0;
const MAX_AGENT: f32 = 900.0;
const MIN_DIFF: f32 = 360.0;
/// The bottom panel's height (spec 4.3), and the editor area it always leaves above it.
const MIN_PANEL: f32 = 90.0;
const MIN_EDITOR_HEIGHT: f32 = 150.0;
const STATUS_BAR_HEIGHT: f32 = 24.0;
/// Height of the title row under a side card's tab bar.
const TITLE_ROW_HEIGHT: f32 = 30.0;
/// Height of a pane's header (spec 9.8).
const PANE_HEADER_HEIGHT: f32 = 24.0;
/// The grab area of a sash between editor groups (spec 9.8).
const SASH: f32 = 5.0;
/// How long a terminal's folder must settle before the Explorer follows it (spec 12.6).
const CWD_SETTLE: std::time::Duration = std::time::Duration::from_millis(150);
/// Quick Open's listing cap outside git (spec 9.4).
const WALK_CAP: usize = 20_000;

/// A floating pane being moved by its header (no edges) or resized by an edge or corner (spec
/// 9.8), and where the pointer was at the last move.
#[derive(Clone, Copy, Debug, PartialEq)]
struct FloatDrag {
    id: GroupId,
    edges: Option<Edges>,
    last: gpui::Point<Pixels>,
}

/// Panes settling into a new layout (spec 4.9): where the tab's panes were drawn when the change
/// came, a pane growing in (from its leading edge along the axis), and a closed pane's ghost
/// shrinking away (to its middle along the axis).
struct PaneMotion {
    space: u64,
    motion: crate::motion::Motion,
    from: Vec<(GroupId, crate::editor_groups::Rect)>,
    appear: Option<(GroupId, Axis)>,
    vanish: Option<(crate::editor_groups::Rect, Axis)>,
}

/// A sash being dragged: the split (child indices from the root) and the child before it.
#[derive(Clone, Debug, PartialEq)]
struct SashDrag {
    path: Vec<usize>,
    index: usize,
}

/// A pane dragged by its header (spec 9.8).
#[derive(Clone, Debug)]
pub struct DraggedPane {
    pub id: GroupId,
    title: String,
    glyph: &'static str,
}

/// A tab dragged in the title bar (spec 4.5).
#[derive(Clone, Debug)]
pub struct DraggedTab {
    pub index: usize,
    pub title: String,
    pub glyph: &'static str,
}

/// The pill under the pointer while a pane or tab is dragged.
pub struct DragPill {
    pub title: String,
    pub glyph: &'static str,
}

impl Render for DragPill {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = Theme::get(cx);
        div()
            .flex()
            .items_center()
            .gap_1p5()
            .h(px(24.))
            .px_2()
            .rounded_md()
            .bg(theme.list_drop_bg)
            .border_1()
            .border_color(theme.list_focus_outline)
            .text_size(px(12.))
            .text_color(theme.foreground)
            .child(icon(self.glyph, 14.).text_color(theme.description))
            .child(self.title.clone())
    }
}

/// What the left pane shows (spec 6.1).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LeftView {
    Explorer,
    SourceControl,
    /// Search across the project (spec 6.8).
    Search,
}

impl LeftView {
    /// Its place among the side pane's tabs (spec 6.1).
    pub fn index(self) -> usize {
        match self {
            LeftView::Explorer => 0,
            LeftView::SourceControl => 1,
            LeftView::Search => 2,
        }
    }

    /// Its name in the session.
    fn key(self) -> &'static str {
        match self {
            LeftView::Explorer => "explorer",
            LeftView::SourceControl => "source-control",
            LeftView::Search => "search",
        }
    }
}

/// The file watcher's state, shown in the status bar.
#[derive(Clone, Debug, PartialEq)]
pub enum WatchState {
    Starting,
    Live,
    Error(String),
}

pub struct Project {
    /// The project's folder (spec 3.1).
    pub backend: Backend,
    /// The repository Source Control shows: the one containing the Explorer's folder (spec 6).
    pub repo: Option<Backend>,
    pub head: Option<Head>,
    /// Latest `git status`; `None` until the first load finishes.
    pub status: Option<Status>,
    /// Why the last status load failed, shown in the status bar.
    pub status_error: Option<String>,
    /// Distinct changed files, for the tab badge.
    pub change_count: usize,
    /// The repo changed while this tab was in the background.
    pub has_unseen_activity: bool,
    /// Whether this project's tab is the one on screen (set by the workspace).
    pub is_active: bool,
    pub watch_state: WatchState,
    pub diff_mode: DiffMode,
    pub show_files: bool,
    pub show_agent: bool,
    files_width: f32,
    agent_width: f32,
    /// The bottom panel under the editor (Problems, spec 4.3, 11.9): shown, and its height.
    pub show_panel: bool,
    panel_height: f32,
    pub problems: Entity<ProblemsPanel>,
    dragging: Option<Divider>,
    pub file_list: Entity<FileList>,
    pub explorer: Entity<Explorer>,
    pub left_view: LeftView,
    /// The Search view (spec 6.8), and the search running for it.
    pub search: Entity<SearchView>,
    _search_task: Option<Task<()>>,
    /// The tabs (spec 9.8), each a split tree of panes, and the one on screen.
    pub spaces: Vec<Space>,
    pub active_space: usize,
    /// The last tab id handed out (spec 4.9).
    next_space: u64,
    /// Panes settling after a change, and the side a newly shown tab slides in from (spec 4.9).
    pane_motion: Option<PaneMotion>,
    tab_enter_side: f32,
    /// The side panes growing or shrinking after ⌘B / ⌥⌘B: the width drawn when it began (4.9).
    files_motion: Option<(f32, crate::motion::Motion)>,
    agent_motion: Option<(f32, crate::motion::Motion)>,
    /// The pane header button under the pointer, by pane and name: kept here rather than as a
    /// hover style, so hovering redraws only the project (its cached panes reused, spec 9.8).
    hovered_button: Option<(GroupId, &'static str)>,
    /// The agent panel's threads (spec Article 14).
    pub agent_panel: Entity<crate::agent_panel::AgentPanel>,
    /// Every tab's panes.
    pub groups: Vec<Group>,
    next_group: GroupId,
    sash_drag: Option<SashDrag>,
    /// A floating pane being moved or resized, and the tab's area at the last frame (to turn the
    /// pointer's movement into fractions of it).
    float_drag: Option<FloatDrag>,
    float_area: Rc<std::cell::Cell<Bounds<Pixels>>>,
    /// Each split's bounds from the last frame (by its path), to turn the pointer into a ratio.
    split_bounds: Rc<RefCell<HashMap<Vec<usize>, Bounds<Pixels>>>>,
    /// The terminal the Explorer follows (the last focused one, spec 12.6).
    last_terminal: Option<WeakEntity<TerminalView>>,
    /// The terminal that had keyboard focus at the last frame, to notice focus moving to one.
    focus_seen: Option<gpui::EntityId>,
    _cwd_task: Option<Task<()>>,
    /// Language servers for this project's file tabs.
    pub lsp: Entity<LspManager>,
    /// The window, for work that needs it after a background refresh (reloading open files).
    window: gpui::AnyWindowHandle,
    /// A refresh is running; another one was requested meanwhile.
    refreshing: bool,
    refresh_again: bool,
    /// Files the watcher saw change since the last refresh, flashed in the list after it.
    pending_flash: Vec<String>,
    _watcher: Option<WatchGuard>,
    _watch_task: Option<Task<()>>,
    /// The server connection the watcher and language servers run on (its link's generation),
    /// and the task hearing the link's changes (client-server.md 6A.3).
    link_generation: u64,
    _link_task: Option<Task<()>>,
    /// A short message in the status bar (e.g. "Opened in code"), and whether it's an error.
    message: Option<(String, bool)>,
    _message_task: Option<Task<()>>,
    /// Quick Open (⌘P) while it's on screen, and where focus goes back to when it closes.
    quick_open: Option<(Entity<QuickOpen>, Option<gpui::FocusHandle>)>,
    /// The active editor's view before Quick Open previewed a symbol in it (put back on cancel).
    quick_open_view: Option<(Entity<FileEditor>, crate::file_editor::ViewState)>,
    _quick_open_tasks: Vec<Task<()>>,
    /// Files opened in tabs, most recent first (Quick Open's empty list; kept with the session).
    pub recent_files: Vec<String>,
    /// The work tree's files as last listed for Quick Open (shown at once, then re-listed).
    quick_open_files: Vec<String>,
    /// Running server terminals not placed by a restored layout yet (each gets a tab).
    unplaced_terminals: Vec<u64>,
    /// The pane a dragged pane is over and where on it it would land (spec 9.8).
    pane_drop: Option<(GroupId, DropZone)>,
    /// While restoring a layout: terminals already open, for its terminal panes in order.
    restore_pool: std::collections::VecDeque<Entity<TerminalView>>,
}

impl Project {
    pub fn new(backend: Backend, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let lsp = {
            let watched = backend.git_root().is_some_and(|repo| backend.root().starts_with(repo));
            cx.new(|_| LspManager::new(backend.clone(), watched))
        };
        let problems = {
            let (lsp, root) = (lsp.clone(), backend.root().to_path_buf());
            cx.new(|cx| ProblemsPanel::new(lsp, root, cx))
        };
        let mut project = Self {
            backend: backend.clone(),
            repo: backend.git_root().map(|root| backend.at(root)),
            head: None,
            status: None,
            status_error: None,
            change_count: 0,
            has_unseen_activity: false,
            is_active: false,
            watch_state: WatchState::Starting,
            diff_mode: DiffMode::SideBySide,
            show_files: true,
            // The agent panel (ACP) isn't built yet (spec Article 14).
            show_agent: false,
            files_width: 280.0,
            agent_width: 400.0,
            show_panel: false,
            panel_height: 200.0,
            problems,
            dragging: None,
            file_list: cx.new(FileList::new),
            explorer: cx.new(|cx| Explorer::new(backend.clone(), cx)),
            left_view: LeftView::SourceControl,
            search: cx.new(SearchView::new),
            _search_task: None,
            spaces: Vec::new(),
            active_space: 0,
            next_space: 0,
            pane_motion: None,
            tab_enter_side: 1.0,
            files_motion: None,
            agent_motion: None,
            hovered_button: None,
            agent_panel: {
                let project = cx.weak_entity();
                cx.new(|cx| crate::agent_panel::AgentPanel::new(project, backend.clone(), window, cx))
            },
            groups: Vec::new(),
            next_group: 0,
            sash_drag: None,
            float_drag: None,
            float_area: Default::default(),
            split_bounds: Default::default(),
            last_terminal: None,
            focus_seen: None,
            _cwd_task: None,
            lsp,
            window: window.window_handle(),
            refreshing: false,
            refresh_again: false,
            pending_flash: Vec::new(),
            _watcher: None,
            _watch_task: None,
            message: None,
            _message_task: None,
            quick_open: None,
            quick_open_view: None,
            _quick_open_tasks: Vec::new(),
            recent_files: Vec::new(),
            quick_open_files: Vec::new(),
            unplaced_terminals: Vec::new(),
            restore_pool: Default::default(),
            pane_drop: None,
            link_generation: backend.link_generation(),
            _link_task: None,
        };
        if let Some(mut changes) = backend.link_changes() {
            project._link_task = Some(cx.spawn(async move |this, cx| {
                while changes.next().await.is_some() {
                    if this.update(cx, |this, cx| this.link_changed(cx)).is_err() {
                        break;
                    }
                }
            }));
        }
        let first = project.new_group(window, cx);
        project.next_space += 1;
        project.spaces.push(Space::new(project.next_space, first));
        // Terminals still running on the server in this folder come back (client-server.md 4.7)
        // once the layout is known (`apply_tab_state` places them; `place_terminals` the rest).
        project.unplaced_terminals = backend.take_running_terminals();
        cx.subscribe_in(&project.file_list, window, |this, _, event, window, cx| match event {
            // A file row opens its diff as a preview; Enter / double-click keeps it.
            FileListEvent::SelectionChanged(Some(change)) => this.open_diff_tab(change.clone(), true, window, cx),
            FileListEvent::SelectionChanged(None) => {}
            // A project opens on its terminal (spec 12.1): no diff is opened by itself.
            FileListEvent::AutoSelected => {}
            FileListEvent::Open(change) => this.open_diff_tab(change.clone(), false, window, cx),
            FileListEvent::OpenFile(change) => {
                if change.status == FileStatus::Deleted {
                    this.show_message(format!("{} was deleted; nothing to open", change.path), true, cx);
                } else if let Some(path) = this.repo_file(&change.path) {
                    this.open_sidebar_file(path, false, true, window, cx);
                }
            }
            FileListEvent::Stage(changes) => {
                let task = this.repo.as_ref().map(|r| r.stage(changes.clone()));
                this.run_git_action(task, cx)
            }
            FileListEvent::Unstage(changes) => {
                let task = this.repo.as_ref().map(|r| r.unstage(changes.clone()));
                this.run_git_action(task, cx)
            }
            FileListEvent::Discard(changes) => {
                let task = this.repo.as_ref().map(|r| r.discard(changes.clone()));
                this.run_git_action(task, cx)
            }
            FileListEvent::Commit { message, stage_all, mode } => this.commit(message.clone(), *stage_all, *mode, cx),
            FileListEvent::Notice(text) => this.show_message(text.clone(), false, cx),
            FileListEvent::GenerateMessage => this.generate_commit_message(cx),
            FileListEvent::LoadCommitFiles(id) => this.load_commit_files(id.clone(), cx),
            FileListEvent::OpenCommitFile { commit, change } => this.open_commit_tab(commit.clone(), change.clone(), window, cx),
            FileListEvent::RefreshGraph => this.refresh(cx),
        })
        .detach();
        cx.subscribe_in(&project.lsp, window, |this, _, event, window, cx| match event {
            LspEvent::Diagnostics(uri) => this.apply_diagnostics(uri, cx),
            LspEvent::StateChanged => cx.notify(),
            LspEvent::ApplyEdit { edit, encoding, reply } => {
                let applied = this.apply_workspace_edit(edit, *encoding, window, cx);
                if let Some((key, id)) = reply {
                    this.lsp.read(cx).respond(key, id.clone(), applied);
                }
            }
        })
        .detach();
        cx.subscribe_in(&project.search, window, |this, _, event, window, cx| match event {
            SearchEvent::Run { query, include, exclude } => this.run_search(query.clone(), include.clone(), exclude.clone(), cx),
            SearchEvent::Open { path, range, focus } => {
                this.open_file_tab(path.clone(), !*focus, None, *focus, window, cx);
                if let Some(editor) = this.file_editor_at(path) {
                    let range = range.clone();
                    editor.update(cx, |e, cx| e.select_range(range, window, cx));
                }
            }
            SearchEvent::Replace { files, query, replacement, confirm } => {
                this.replace_search_matches(files.clone(), query.clone(), replacement.clone(), *confirm, window, cx)
            }
            SearchEvent::Leave => this.focus_editor_area(window, cx),
        })
        .detach();
        cx.subscribe_in(&project.problems, window, |this, _, event, window, cx| match event {
            ProblemsEvent::Open { path, line, character, focus } => this.open_problem(path, *line, *character, *focus, window, cx),
            ProblemsEvent::Leave => this.focus_editor_area(window, cx),
            ProblemsEvent::Close => {
                if this.show_panel {
                    this.toggle_panel(window, cx);
                }
            }
        })
        .detach();
        cx.subscribe_in(&project.explorer, window, |this, _, event, window, cx| match event {
            ExplorerEvent::Selected(path) => {
                let path = this.explorer_path(path, cx);
                this.open_sidebar_file(path, true, false, window, cx)
            }
            ExplorerEvent::Open(path) => {
                let path = this.explorer_path(path, cx);
                this.open_sidebar_file(path, false, true, window, cx)
            }
            // A new pane to the right of the focused one (spec 7.2, 9.8), unless it's open.
            ExplorerEvent::OpenToSide(path) => {
                let path = this.explorer_path(path, cx);
                if this.pane_with(&format!("file:{path}")).is_none() {
                    this.split_empty(Axis::Row, window, cx);
                }
                this.open_file_tab(path, false, None, true, window, cx)
            }
            ExplorerEvent::Reveal(path) => {
                let root = this.explorer.read(cx).root().to_path_buf();
                let target = if path.is_empty() { root } else { root.join(path) };
                if let Err(error) = crate::backend::reveal(&target) {
                    this.show_message(error, true, cx);
                }
            }
            ExplorerEvent::Create { parent, name, folder } => {
                let (parent, name, folder) = (parent.clone(), name.clone(), *folder);
                let handle = this.window;
                let task = this.explorer_backend(cx).create(parent, name, folder);
                cx.spawn(async move |this, cx| {
                    let result = task.await;
                    cx.update_window(handle, |_, window, cx| {
                        this.update(cx, |this, cx| match result {
                            Ok(path) => {
                                this.explorer.update(cx, |explorer, cx| explorer.note_created(&path, folder, cx));
                                this.refresh(cx);
                                if folder {
                                    this.explorer.update(cx, |explorer, cx| explorer.reveal(&path, cx));
                                } else {
                                    let file = this.explorer_path(&path, cx);
                                    this.open_sidebar_file(file, false, true, window, cx);
                                }
                                this.show_message(format!("Created {path}"), false, cx);
                            }
                            Err(error) => this.show_message(error, true, cx),
                        })
                        .ok();
                    })
                    .ok();
                })
                .detach();
            }
            ExplorerEvent::Rename { path, name } => {
                let (path, name) = (path.clone(), name.clone());
                let task = this.explorer_backend(cx).rename(path.clone(), name);
                cx.spawn(async move |this, cx| {
                    let result = task.await;
                    this.update(cx, |this, cx| match result {
                        Ok(to) => {
                            this.apply_move(&path, &to, cx);
                            this.show_message(format!("Renamed to {to}"), false, cx);
                        }
                        Err(error) => this.show_message(error, true, cx),
                    })
                    .ok();
                })
                .detach();
            }
            ExplorerEvent::Delete(path) => {
                let path = path.clone();
                let task = this.explorer_backend(cx).trash(path.clone());
                cx.spawn(async move |this, cx| {
                    let result = task.await;
                    this.update(cx, |this, cx| match result {
                        Ok(()) => {
                            this.explorer.update(cx, |explorer, cx| explorer.note_deleted(&path, cx));
                            this.refresh(cx);
                            this.show_message(format!("Moved {path} to the Trash"), false, cx);
                        }
                        Err(error) => this.show_message(format!("Couldn't delete {path}: {error}"), true, cx),
                    })
                    .ok();
                })
                .detach();
            }
            ExplorerEvent::Move { from, into } => this.move_entry(from.clone(), into.clone(), cx),
            ExplorerEvent::CopyIn { paths, into } => this.copy_in(paths.clone(), into.clone(), cx),
            ExplorerEvent::Paste { from, into, cut: true } => this.move_entry(from.clone(), into.clone(), cx),
            ExplorerEvent::Paste { from, into, cut: false } => {
                let (from, into) = (from.clone(), into.clone());
                let task = this.explorer_backend(cx).copy_path(from, into);
                cx.spawn(async move |this, cx| {
                    let result = task.await;
                    this.update(cx, |this, cx| match result {
                        Ok((path, is_dir)) => {
                            this.explorer.update(cx, |explorer, cx| explorer.note_created(&path, is_dir, cx));
                            this.refresh(cx);
                            this.explorer.update(cx, |explorer, cx| explorer.reveal(&path, cx));
                            this.show_message(format!("Copied to {path}"), false, cx);
                        }
                        Err(error) => this.show_message(error, true, cx),
                    })
                    .ok();
                })
                .detach();
            }
        })
        .detach();
        project.start_watching(cx);
        project.refresh(cx);
        project
    }

    // MARK: Paths

    /// A path for tabs and recent files: relative to the project's folder inside it, else
    /// absolute (files can come from anywhere the terminal goes, spec 12.6).
    pub fn project_path(&self, abs: &Path) -> String {
        match abs.strip_prefix(self.backend.root()) {
            Ok(relative) => relative.to_string_lossy().into_owned(),
            Err(_) => abs.to_string_lossy().into_owned(),
        }
    }

    /// The absolute path of a tab's path.
    fn abs_path(&self, path: &str) -> PathBuf {
        self.backend.root().join(path)
    }

    /// An Explorer path (relative to its folder) as a tab path.
    fn explorer_path(&self, path: &str, cx: &gpui::App) -> String {
        let root = self.explorer.read(cx).root();
        self.project_path(&if path.is_empty() { root.to_path_buf() } else { root.join(path) })
    }

    /// A tab path relative to the Explorer's folder, when it's inside it (to reveal it).
    fn explorer_relative(&self, path: &str, cx: &gpui::App) -> Option<String> {
        let abs = self.abs_path(path);
        abs.strip_prefix(self.explorer.read(cx).root()).ok().map(|p| p.to_string_lossy().into_owned())
    }

    /// A repository path (a change's) as a tab path.
    fn repo_file(&self, path: &str) -> Option<String> {
        self.repo.as_ref().map(|repo| self.project_path(&repo.root().join(path)))
    }

    /// The backend at the Explorer's folder: its file operations take paths relative to it.
    fn explorer_backend(&self, cx: &gpui::App) -> Backend {
        self.explorer.read(cx).backend().clone()
    }

    /// Where the project's server is, for messages: the host, or "the Scry server" for this machine.
    fn host_label(&self) -> String {
        self.backend.host().map_or("the Scry server".into(), |h| crate::hosts::Location::host_label(h).to_string())
    }

    /// The tab title: the folder's name, and the host for a remote project (6.1).
    pub fn name(&self) -> String {
        match self.backend.host() {
            Some(host) => format!("{} — {}", self.backend.name(), crate::hosts::Location::host_label(host)),
            None => self.backend.name(),
        }
    }

    pub fn branch(&self) -> String {
        self.head.as_ref().map(|h| h.display_name().to_string()).unwrap_or_default()
    }

    /// The server's link changed (6A.3): the status bar follows; once it's back on a new
    /// connection, the watcher and language servers start again, the status refreshes, and the
    /// unsaved text is sent again.
    fn link_changed(&mut self, cx: &mut Context<Self>) {
        cx.notify();
        let generation = self.backend.link_generation();
        if !self.backend.is_connected() || generation == self.link_generation {
            return;
        }
        self.link_generation = generation;
        self.start_watching(cx);
        self.refresh(cx);
        for editor in self.file_editors() {
            let editor = editor.read(cx);
            if let Some(text) = editor.unsaved_text(cx) {
                self.backend.buffer_update(editor.abs_path(), text);
            }
        }
        self.lsp.update(cx, |m, cx| m.restart_all(cx));
    }

    /// Watches the repository Source Control shows, or outside git the Explorer's folder.
    fn start_watching(&mut self, cx: &mut Context<Self>) {
        let backend = self.repo.clone().unwrap_or_else(|| self.explorer_backend(cx));
        self._watcher = None;
        let mut rx = match backend.watch() {
            Ok((watcher, rx)) => {
                self._watcher = Some(watcher);
                self.watch_state = WatchState::Live;
                rx
            }
            Err(error) => {
                self.watch_state = WatchState::Error(error);
                return;
            }
        };
        let watch_root = backend.root().to_path_buf();
        self._watch_task = Some(cx.spawn(async move |this, cx| {
            while let Some(mut event) = rx.next().await {
                // Collapse a backlog into one refresh (merging changed paths), keeping an error if any.
                while let Ok(next) = rx.try_recv() {
                    event = match (event, next) {
                        (WatchEvent::Changed(mut a), WatchEvent::Changed(b)) => {
                            a.extend(b);
                            WatchEvent::Changed(a)
                        }
                        (error @ WatchEvent::Error(_), _) | (_, error @ WatchEvent::Error(_)) => error,
                    };
                }
                let alive = this
                    .update(cx, |this, cx| match event {
                        WatchEvent::Changed(paths) => {
                            let changed: Vec<PathBuf> = paths.iter().map(|p| watch_root.join(p)).collect();
                            this.lsp.read(cx).files_changed(&changed);
                            this.pending_flash.extend(paths);
                            this.refresh(cx)
                        }
                        WatchEvent::Error(message) => {
                            this.watch_state = WatchState::Error(message);
                            cx.notify();
                        }
                    })
                    .is_ok();
                if !alive {
                    break;
                }
            }
        }));
    }

    // MARK: Tabs and panes (spec 9.8)

    /// Makes an empty pane (not yet in a layout).
    fn new_group(&mut self, window: &mut Window, cx: &mut Context<Self>) -> GroupId {
        let id = self.next_group;
        self.next_group += 1;
        let diff_view = cx.new(DiffView::new);
        let mode = self.diff_mode;
        diff_view.update(cx, |v, cx| v.set_mode(mode, cx));
        cx.subscribe_in(&diff_view, window, move |this, _, event, window, cx| match event {
            // Double-click / Enter on a diff line: the file at that line.
            DiffViewEvent::OpenAt(line) => {
                this.set_active_pane(id);
                let change = this.group_by(id).and_then(|g| g.selected.clone()).filter(|c| c.status != FileStatus::Deleted);
                if let Some(path) = change.and_then(|c| this.repo_file(&c.path)) {
                    this.open_file_tab(path, false, Some(*line), true, window, cx);
                }
            }
            DiffViewEvent::Message(text, error) => this.show_message(text.clone(), *error, cx),
        })
        .detach();
        // The header's "change n of m" follows the diff view.
        cx.observe(&diff_view, |_, _, cx| cx.notify()).detach();
        self.groups.push(Group { id, tabs: Default::default(), diff_view, selected: None, diff_task: None });
        id
    }

    /// The tab on screen.
    pub fn space(&self) -> &Space {
        &self.spaces[self.active_space]
    }

    fn space_mut(&mut self) -> &mut Space {
        let index = self.active_space;
        &mut self.spaces[index]
    }

    /// The focused pane of the tab on screen.
    pub fn active_group(&self) -> GroupId {
        self.space().active
    }

    /// The tab holding pane `id`.
    fn space_of(&self, id: GroupId) -> Option<usize> {
        self.spaces.iter().position(|s| s.contains(id))
    }

    /// Focuses pane `id` (no keyboard focus): its tab comes on screen. Focusing another pane ends
    /// a zoom (spec 9.8).
    fn set_active_pane(&mut self, id: GroupId) {
        if let Some(index) = self.space_of(id) {
            self.active_space = index;
            let space = &mut self.spaces[index];
            space.active = id;
            if space.zoomed.is_some_and(|zoomed| zoomed != id) {
                space.zoomed = None;
            }
        }
    }

    /// Whether pane `id` floats above its tab's splits.
    pub fn is_floating(&self, id: GroupId) -> bool {
        self.space_of(id).is_some_and(|index| self.spaces[index].floating.iter().any(|f| f.id == id))
    }

    /// The floating button (spec 9.8): float a split pane above the others, or dock a floating one
    /// right of the last focused split pane. The tab's only split pane can't float.
    pub fn toggle_float(&mut self, id: GroupId, window: &mut Window, cx: &mut Context<Self>) {
        let Some(index) = self.space_of(id) else { return };
        let space = &mut self.spaces[index];
        let docking = space.floating.iter().any(|f| f.id == id);
        let movable = docking || space.layout.groups().len() > 1;
        if index == self.active_space && movable {
            self.begin_pane_motion(docking.then_some((id, Axis::Row)), None, cx);
        }
        let space = &mut self.spaces[index];
        if let Some(at) = space.floating.iter().position(|f| f.id == id) {
            space.floating.remove(at);
            let splits = space.layout.groups();
            let beside = space.last_editor.filter(|p| splits.contains(p)).unwrap_or(splits[0]);
            space.layout.split_side(beside, Axis::Row, id, false);
        } else {
            if !space.layout.remove(id) {
                self.show_message("The only pane can't float".into(), true, cx);
                return;
            }
            space.zoomed = None;
            let others = space.floating.len();
            space.floating.push(Floating::new(id, others));
        }
        self.set_active_pane(id);
        self.after_tab_change(cx);
        self.focus_editor_area(window, cx);
    }

    /// View → Clear Terminal: the focused terminal's screen and scrollback (spec 12.1).
    pub fn clear_terminal(&mut self, cx: &mut Context<Self>) {
        if let Some(EditorItem::Terminal(terminal)) = self.active_item() {
            terminal.clone().update(cx, |t, cx| t.clear(cx));
        }
    }

    /// Full (⌘⇧↵, spec 9.8): the split pane fills the tab, or the layout comes back.
    pub fn toggle_zoom(&mut self, id: GroupId, cx: &mut Context<Self>) {
        let Some(index) = self.space_of(id) else { return };
        let space = &mut self.spaces[index];
        if !space.layout.groups().contains(&id) {
            return;
        }
        if index == self.active_space {
            self.begin_pane_motion(None, None, cx);
        }
        let space = &mut self.spaces[index];
        space.zoomed = if space.zoomed == Some(id) { None } else { Some(id) };
        cx.notify();
    }

    // MARK: Motion (spec 4.9)

    /// Where the tab on screen's panes belong: the zoomed one filling it, or the split tree's.
    fn target_rects(&self) -> Vec<(GroupId, crate::editor_groups::Rect)> {
        let space = self.space();
        match space.zoomed.filter(|z| space.layout.groups().contains(z)) {
            Some(zoomed) => vec![(zoomed, crate::editor_groups::Rect { x: 0.0, y: 0.0, w: 1.0, h: 1.0 })],
            None => space.layout.rects(),
        }
    }

    /// The moving panes' rectangles now: from where they were towards where they belong.
    fn moving_rects(&self, m: &PaneMotion) -> Vec<(GroupId, crate::editor_groups::Rect)> {
        use crate::motion::{collapsed, lerp_rect};
        let t = m.motion.progress();
        self.target_rects()
            .into_iter()
            .map(|(id, to)| {
                let from = m.from.iter().find(|(pane, _)| *pane == id).map(|(_, r)| *r);
                let from = from.or_else(|| m.appear.filter(|(pane, _)| *pane == id).map(|(_, axis)| collapsed(to, axis, false))).unwrap_or(to);
                (id, lerp_rect(from, to, t))
            })
            .collect()
    }

    /// The tab on screen's motion, while it runs.
    fn running_motion(&self) -> Option<&PaneMotion> {
        self.pane_motion.as_ref().filter(|m| m.space == self.space().id && !m.motion.done())
    }

    /// Before a change to the tab on screen's panes: remember where they're drawn, so they move
    /// from there (spec 4.9).
    fn begin_pane_motion(&mut self, appear: Option<(GroupId, Axis)>, vanish: Option<(crate::editor_groups::Rect, Axis)>, cx: &gpui::App) {
        if !crate::motion::enabled(cx) {
            return;
        }
        let from = match self.running_motion() {
            Some(m) => self.moving_rects(m),
            None => self.target_rects(),
        };
        let space = self.space().id;
        self.pane_motion = Some(PaneMotion { space, motion: crate::motion::Motion::new(crate::motion::PANE), from, appear, vanish });
    }

    /// The focused pane.
    pub fn group(&self) -> &Group {
        self.group_by(self.active_group()).unwrap_or(&self.groups[0])
    }

    fn group_mut(&mut self) -> &mut Group {
        let id = self.active_group();
        let index = self.groups.iter().position(|g| g.id == id).unwrap_or(0);
        &mut self.groups[index]
    }

    fn group_by(&self, id: GroupId) -> Option<&Group> {
        self.groups.iter().find(|g| g.id == id)
    }

    fn group_by_mut(&mut self, id: GroupId) -> Option<&mut Group> {
        self.groups.iter_mut().find(|g| g.id == id)
    }

    /// The focused pane's item.
    pub fn active_item(&self) -> Option<&EditorItem> {
        self.group().item()
    }

    /// Every pane's item.
    fn all_tabs(&self) -> impl Iterator<Item = &Tab<EditorItem>> {
        self.groups.iter().flat_map(|g| g.tabs.tabs.iter())
    }

    /// The pane (and index in it) holding `editor`.
    fn tab_of(&self, editor: &Entity<FileEditor>) -> Option<(GroupId, usize)> {
        self.groups.iter().find_map(|g| g.tabs.tabs.iter().position(|t| matches!(&t.item, EditorItem::File(e) if e == editor)).map(|i| (g.id, i)))
    }

    fn tab_of_terminal(&self, terminal: &Entity<TerminalView>) -> Option<(GroupId, usize)> {
        self.groups.iter().find_map(|g| g.tabs.tabs.iter().position(|t| matches!(&t.item, EditorItem::Terminal(v) if v == terminal)).map(|i| (g.id, i)))
    }

    /// Every pane, tab by tab, in reading order.
    fn pane_order(&self) -> Vec<GroupId> {
        self.spaces.iter().flat_map(Space::panes).collect()
    }

    /// Every terminal, tab by tab, in reading order of their panes.
    pub fn terminals(&self) -> Vec<Entity<TerminalView>> {
        self.pane_order()
            .iter()
            .filter_map(|id| self.group_by(*id))
            .flat_map(|g| g.tabs.tabs.iter())
            .filter_map(|t| match &t.item {
                EditorItem::Terminal(view) => Some(view.clone()),
                _ => None,
            })
            .collect()
    }

    /// Makes a pane the focused one (a click in it, a focus move).
    fn activate_group(&mut self, id: GroupId, cx: &mut Context<Self>) {
        let on_screen = self.space_of(id) == Some(self.active_space) && self.active_group() == id;
        if !on_screen && self.group_by(id).is_some() {
            self.set_active_pane(id);
            self.after_tab_change(cx);
        }
    }

    /// ⌘\ / ⌘K ⌘\: a new pane beside the focused one showing the same file or diff (a second
    /// editor), or a new terminal in the same folder (spec 9.8).
    pub fn split(&mut self, axis: Axis, window: &mut Window, cx: &mut Context<Self>) {
        let cwd = self.active_cwd(cx);
        let tab = self.group().tabs.active_tab().map(|tab| (tab.key.clone(), tab.preview));
        let file = match self.active_item() {
            Some(EditorItem::File(editor)) => Some(editor.read(cx).path.clone()),
            _ => None,
        };
        let diff = match self.active_item() {
            Some(EditorItem::Diff(change)) => Some(EditorItem::Diff(change.clone())),
            Some(EditorItem::Commit { commit, change }) => Some(EditorItem::Commit { commit: commit.clone(), change: change.clone() }),
            _ => None,
        };
        let pane = self.split_empty(axis, window, cx);
        match (file, diff, tab) {
            (Some(path), _, _) => self.open_file_in(pane, path, false, None, true, window, cx),
            (None, Some(item), Some((key, preview))) => {
                if let Some(group) = self.group_by_mut(pane) {
                    group.tabs.open(key, preview, || item);
                }
                self.after_tab_change(cx);
                self.focus_editor_area(window, cx);
            }
            _ => self.new_terminal_in(cwd, window, cx),
        }
    }

    /// Adds an empty pane beside the focused one and focuses it.
    fn split_empty(&mut self, axis: Axis, window: &mut Window, cx: &mut Context<Self>) -> GroupId {
        let id = self.new_group(window, cx);
        self.begin_pane_motion(Some((id, axis)), None, cx);
        let active = self.active_group();
        let space = self.space_mut();
        // A floating pane splits the last focused split pane instead.
        let splits = space.layout.groups();
        let target = if splits.contains(&active) { active } else { space.last_editor.filter(|p| splits.contains(p)).unwrap_or(splits[0]) };
        space.layout.split(target, axis, id);
        space.active = id;
        space.zoomed = None;
        cx.notify();
        id
    }

    /// ⌘K ⌘← … : focus the neighbouring pane.
    pub fn focus_group(&mut self, direction: Direction, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(id) = self.space().layout.neighbor(self.active_group(), direction) {
            self.activate_group(id, cx);
            self.focus_editor_area(window, cx);
        }
    }

    /// Removes an empty pane (its item closed); its space goes to its neighbour. A tab's last
    /// pane closes the tab, except the project's last one, which stays empty.
    fn remove_group_if_empty(&mut self, id: GroupId, cx: &mut Context<Self>) {
        let empty = self.group_by(id).is_some_and(|g| g.tabs.is_empty());
        let Some(index) = self.space_of(id).filter(|_| empty) else { return };
        if self.spaces[index].zoomed == Some(id) {
            self.spaces[index].zoomed = None;
        }
        if let Some(at) = self.spaces[index].floating.iter().position(|f| f.id == id) {
            let space = &mut self.spaces[index];
            space.floating.remove(at);
            if space.active == id {
                space.active = space.layout.groups()[0];
            }
            if space.last_editor == Some(id) {
                space.last_editor = None;
            }
        } else if let Some(axis) = self.spaces[index].layout.parent_axis(id) {
            // Its ghost shrinks away as its neighbours grow into its place (spec 4.9).
            if index == self.active_space {
                let drawn = match self.running_motion() {
                    Some(m) => self.moving_rects(m),
                    None => self.target_rects(),
                };
                let rect = drawn.iter().find(|(pane, _)| *pane == id).map(|(_, r)| *r);
                if let Some(rect) = rect {
                    self.begin_pane_motion(None, Some((rect, axis)), cx);
                }
            }
            self.spaces[index].layout.remove(id);
            let space = &mut self.spaces[index];
            if space.active == id {
                // The neighbour that took its space (the first in reading order as a fallback).
                space.active = space.layout.groups()[0];
            }
            if space.last_editor == Some(id) {
                space.last_editor = None;
            }
        } else if self.spaces.len() > 1 {
            self.spaces.remove(index);
            if self.active_space > index || self.active_space >= self.spaces.len() {
                self.active_space = self.active_space.saturating_sub(1);
            }
        } else {
            return;
        }
        self.groups.retain(|g| g.id != id);
        cx.notify();
    }

    /// ⌘T / ⌃⇧` / `+`: a new tab with a terminal in the focused terminal's folder (spec 9.8).
    pub fn new_tab(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let cwd = self.active_cwd(cx);
        self.new_space(window, cx);
        self.new_terminal_in(cwd, window, cx);
    }

    /// Adds a tab with one empty pane and puts it on screen.
    fn new_space(&mut self, window: &mut Window, cx: &mut Context<Self>) -> GroupId {
        let id = self.new_group(window, cx);
        self.next_space += 1;
        self.spaces.push(Space::new(self.next_space, id));
        self.active_space = self.spaces.len() - 1;
        cx.notify();
        id
    }

    /// Puts tab `index` on screen and focuses its focused pane.
    pub fn activate_space(&mut self, index: usize, window: &mut Window, cx: &mut Context<Self>) {
        if index < self.spaces.len() {
            // Leaving a tab ends its zoom (spec 9.8); the new one slides in from its side (4.9).
            if index != self.active_space {
                self.space_mut().zoomed = None;
                self.tab_enter_side = if index > self.active_space { 1.0 } else { -1.0 };
            }
            self.active_space = index;
            self.after_tab_change(cx);
            self.focus_editor_area(window, cx);
        }
    }

    /// ⌘⇧] / ⌘⇧[ (vim `gt` / `gT`): the next or previous tab, wrapping around.
    pub fn cycle_spaces(&mut self, forward: bool, window: &mut Window, cx: &mut Context<Self>) {
        let n = self.spaces.len();
        if n > 1 {
            let next = if forward { (self.active_space + 1) % n } else { (self.active_space + n - 1) % n };
            self.activate_space(next, window, cx);
        }
    }

    /// A tab's × (spec 9.8): unsaved files ask Save / Don't Save / Cancel first; its terminals
    /// end. The project's last tab stays, emptied.
    pub fn close_space(&mut self, index: usize, window: &mut Window, cx: &mut Context<Self>) {
        let Some(space) = self.spaces.get(index) else { return };
        let panes = space.layout.groups();
        let dirty: Vec<Entity<FileEditor>> = panes
            .iter()
            .filter_map(|id| match self.group_by(*id).and_then(Group::item) {
                Some(EditorItem::File(editor)) if editor.read(cx).is_dirty() => Some(editor.clone()),
                _ => None,
            })
            .collect();
        if dirty.is_empty() {
            self.finish_close_space(panes, window, cx);
            return;
        }
        let names: Vec<String> = dirty.iter().map(|e| e.read(cx).name().to_string()).collect();
        let answer = window.prompt(
            gpui::PromptLevel::Warning,
            &format!("Do you want to save the changes you made to {}?", names.join(", ")),
            Some("Your changes will be lost if you don't save them."),
            &["Save", "Don't Save", "Cancel"],
            cx,
        );
        cx.spawn_in(window, async move |this, cx| {
            let answer = answer.await.unwrap_or(2);
            this.update_in(cx, |this, window, cx| {
                if answer == 0 {
                    for editor in &dirty {
                        if let Err(error) = editor.update(cx, |e, cx| e.save(cx)) {
                            this.show_message(error, true, cx);
                            return;
                        }
                    }
                }
                if answer <= 1 {
                    this.finish_close_space(panes, window, cx);
                }
            })
            .ok();
        })
        .detach();
    }

    fn finish_close_space(&mut self, panes: Vec<GroupId>, window: &mut Window, cx: &mut Context<Self>) {
        for id in panes {
            if let Some(tab) = self.group_by_mut(id).and_then(|g| g.tabs.close(0)) {
                self.release(tab.item, cx);
            }
            self.remove_group_if_empty(id, cx);
        }
        self.after_tab_change(cx);
        self.focus_editor_area(window, cx);
    }

    /// Drops pane `from` on pane `to` (spec 9.8): beside it on a side, or swapping places in the
    /// middle, in either's tab. A tab the pane leaves empty closes.
    pub fn move_pane(&mut self, from: GroupId, to: GroupId, zone: DropZone, cx: &mut Context<Self>) {
        let (Some(source), Some(target)) = (self.space_of(from), self.space_of(to)) else { return };
        if from == to || self.is_floating(to) {
            return;
        }
        if source == self.active_space || target == self.active_space {
            self.begin_pane_motion(None, None, cx);
        }
        self.spaces[source].zoomed = None;
        self.spaces[target].zoomed = None;
        // A floating pane docks where it's dropped (beside, as it has no place to swap with):
        // put back in its tab's splits first, from where the move below takes it.
        let zone = if self.is_floating(from) {
            let space = &mut self.spaces[source];
            space.floating.retain(|f| f.id != from);
            let first = space.layout.groups()[0];
            space.layout.split(first, Axis::Row, from);
            if zone == DropZone::Center { DropZone::Right } else { zone }
        } else {
            zone
        };
        match zone.split() {
            None if source == target => self.spaces[source].layout.swap(from, to),
            None => {
                self.spaces[source].layout.replace(from, to);
                self.spaces[target].layout.replace(to, from);
                for (index, gone, came) in [(source, from, to), (target, to, from)] {
                    let space = &mut self.spaces[index];
                    if space.active == gone {
                        space.active = came;
                    }
                    if space.last_editor == Some(gone) {
                        space.last_editor = None;
                    }
                }
            }
            Some((axis, before)) => {
                if self.spaces[source].layout.remove(from) {
                    let space = &mut self.spaces[source];
                    if space.active == from {
                        space.active = space.layout.groups()[0];
                    }
                    if space.last_editor == Some(from) {
                        space.last_editor = None;
                    }
                } else {
                    // Its tab's only pane (so another tab's): the tab closes.
                    self.spaces.remove(source);
                    if self.active_space > source {
                        self.active_space -= 1;
                    }
                }
                let Some(target) = self.space_of(to) else { return };
                self.spaces[target].layout.split_side(to, axis, from, before);
            }
        }
        self.set_active_pane(from);
        self.after_tab_change(cx);
    }

    /// Drops pane `from` on tab `index`: right of its focused pane.
    pub fn move_pane_to_space(&mut self, from: GroupId, index: usize, cx: &mut Context<Self>) {
        let Some(target) = self.spaces.get(index).map(|s| s.active) else { return };
        if self.space_of(from) != Some(index) {
            self.move_pane(from, target, DropZone::Right, cx);
        }
    }

    /// Drags tab `from` to `to`'s place; the tab on screen stays on screen.
    pub fn move_space(&mut self, from: usize, to: usize, cx: &mut Context<Self>) {
        if from == to || from >= self.spaces.len() || to >= self.spaces.len() {
            return;
        }
        let shown = self.active_group();
        let space = self.spaces.remove(from);
        self.spaces.insert(to, space);
        self.active_space = self.space_of(shown).unwrap_or(0);
        cx.notify();
    }

    /// A dragged pane moved: where it would land on pane `id`, if it's over it.
    fn pane_drag_over(&mut self, id: GroupId, event: &gpui::DragMoveEvent<DraggedPane>, cx: &mut Context<Self>) {
        let (bounds, position) = (event.bounds, event.event.position);
        let over = bounds.contains(&position) && event.drag(cx).id != id;
        let target = over.then(|| {
            let x = (position.x - bounds.origin.x) / bounds.size.width;
            let y = (position.y - bounds.origin.y) / bounds.size.height;
            (id, DropZone::at(x, y))
        });
        let mine = self.pane_drop.is_some_and(|(pane, _)| pane == id);
        if target.is_some() && self.pane_drop != target {
            self.pane_drop = target;
            cx.notify();
        } else if target.is_none() && mine {
            self.pane_drop = None;
            cx.notify();
        }
    }

    /// Lets an item go: a file's unsaved text and language server document, a terminal's shell.
    fn release(&mut self, item: EditorItem, cx: &mut Context<Self>) {
        match item {
            EditorItem::File(editor) => {
                // Another pane may show the same file (a split): it keeps the unsaved copy and
                // the language server's document.
                let abs = editor.read(cx).abs_path().to_path_buf();
                if !self.file_editors().any(|e| e.read(cx).abs_path() == abs) {
                    editor.update(cx, |e, _| e.discard_unsaved());
                    self.lsp.update(cx, |m, _| m.close(&abs));
                }
            }
            EditorItem::Terminal(terminal) => terminal.update(cx, |t, _| t.kill()),
            EditorItem::Diff(_) | EditorItem::Commit { .. } => {}
        }
    }

    /// The pane showing `key`: in the tab on screen first, then in the others.
    fn pane_with(&self, key: &str) -> Option<GroupId> {
        let mut order = self.space().layout.groups();
        order.extend(self.pane_order());
        order.into_iter().find(|id| self.group_by(*id).is_some_and(|g| g.tabs.position(key).is_some()))
    }

    /// A pane a file or diff may take over: empty, or showing a file or diff without unsaved
    /// changes (never a terminal).
    fn replaceable(&self, id: GroupId, cx: &gpui::App) -> bool {
        match self.group_by(id).and_then(Group::item) {
            None => true,
            Some(EditorItem::Terminal(_)) => false,
            Some(EditorItem::File(editor)) => !editor.read(cx).is_dirty(),
            Some(EditorItem::Diff(_) | EditorItem::Commit { .. }) => true,
        }
    }

    /// Where a file or diff opens (spec 9.1): the pane already showing it (in any tab); else the
    /// focused pane if it may take it over; else the tab's last file or diff pane if it may;
    /// else a new pane right of the focused one. The pane comes on screen.
    fn editor_pane(&mut self, key: &str, window: &mut Window, cx: &mut Context<Self>) -> GroupId {
        if let Some(id) = self.pane_with(key) {
            self.set_active_pane(id);
            return id;
        }
        let active = self.active_group();
        if self.replaceable(active, cx) {
            return active;
        }
        let space = self.space();
        if let Some(last) = space.last_editor.filter(|id| space.layout.groups().contains(id) && self.replaceable(*id, cx)) {
            self.space_mut().active = last;
            return last;
        }
        self.split_empty(Axis::Row, window, cx)
    }

    /// Where a file or diff from the sidebar (Explorer, Source Control) opens: the pane already
    /// showing it (in any tab); else the focused pane if it's a copy of another pane in its tab
    /// (the split button's), as nothing is lost; else the tab holding just a preview (browsing
    /// reuses one tab), or the project's empty tab; else a new tab. No other split pane is taken
    /// over: only Open to Side splits.
    fn sidebar_pane(&mut self, key: &str, window: &mut Window, cx: &mut Context<Self>) -> GroupId {
        if let Some(id) = self.pane_with(key) {
            self.set_active_pane(id);
            return id;
        }
        let active = self.active_group();
        let panes = self.space().panes();
        let key_of = |id: GroupId| self.group_by(id).and_then(|g| g.tabs.active_tab()).map(|t| t.key.clone());
        let duplicate = key_of(active).is_some_and(|k| panes.iter().any(|id| *id != active && key_of(*id).as_ref() == Some(&k)));
        if duplicate && self.replaceable(active, cx) {
            self.set_active_pane(active);
            return active;
        }
        // A tab with one pane showing a preview (or nothing): the current tab first.
        let lone_preview = |space: &Space| {
            let panes = space.panes();
            let group = (panes.len() == 1).then(|| self.group_by(panes[0])).flatten();
            group.is_some_and(|g| g.tabs.active_tab().is_none_or(|t| t.preview && !matches!(t.item, EditorItem::Terminal(_))))
                && self.replaceable(panes[0], cx)
        };
        let order = std::iter::once(self.active_space).chain((0..self.spaces.len()).filter(|i| *i != self.active_space));
        if let Some(index) = order.into_iter().find(|i| lone_preview(&self.spaces[*i])) {
            let id = self.spaces[index].panes()[0];
            self.set_active_pane(id);
            return id;
        }
        self.new_space(window, cx)
    }

    /// Opens a file from the sidebar (Explorer, Source Control) where [`Self::sidebar_pane`] says.
    fn open_sidebar_file(&mut self, path: String, preview: bool, focus: bool, window: &mut Window, cx: &mut Context<Self>) {
        let pane = self.sidebar_pane(&format!("file:{path}"), window, cx);
        self.open_file_in(pane, path, preview, None, focus, window, cx);
    }

    /// Empties pane `id` for `key`, unless it already shows it.
    fn clear_pane_for(&mut self, id: GroupId, key: &str, cx: &mut Context<Self>) {
        let Some(group) = self.group_by_mut(id) else { return };
        if group.tabs.position(key).is_none()
            && let Some(old) = group.tabs.close(0)
        {
            group.selected = None;
            group.diff_task = None;
            self.release(old.item, cx);
        }
    }

    /// What the title bar shows for each tab (spec 4.5), and the one on screen.
    pub fn space_infos(&self, cx: &gpui::App) -> (Vec<crate::tab_strip::TabInfo>, usize) {
        let infos = self
            .spaces
            .iter()
            .map(|space| {
                let panes = space.layout.groups();
                let item = self.group_by(space.active).and_then(Group::item);
                let (title, glyph) = item.map(|item| self.item_title(item, cx)).unwrap_or_else(|| ("Empty".into(), icons::TERMINAL));
                let dirty = panes.iter().any(|id| matches!(self.group_by(*id).and_then(Group::item), Some(EditorItem::File(e)) if e.read(cx).is_dirty()));
                let subtitle = item.and_then(|item| self.item_subtitle(item, cx));
                // Its panes' icons: the focused pane's first (on top of the stack), then the
                // others in reading order (spec 4.5).
                let ordered = std::iter::once(space.active).chain(panes.iter().copied().filter(|id| *id != space.active));
                let (icon_ids, icons) = ordered
                    .filter_map(|id| self.group_by(id).and_then(Group::item).map(|item| (id, self.item_icon(item, cx))))
                    .take(4)
                    .unzip();
                let preview = self.group_by(space.active).and_then(|g| g.tabs.active_tab()).is_some_and(|t| t.preview);
                crate::tab_strip::TabInfo { id: space.id, title, glyph, subtitle, dirty, preview, icons, icon_ids }
            })
            .collect();
        (infos, self.active_space)
    }

    /// An item's folder, shown dimmed after its title (pane headers and tabs): a terminal's
    /// working directory, a file's folder.
    fn item_subtitle(&self, item: &EditorItem, cx: &gpui::App) -> Option<String> {
        match item {
            EditorItem::Terminal(terminal) => terminal.read(cx).cwd().map(tilde),
            EditorItem::File(editor) => editor.read(cx).path.rsplit_once('/').map(|(dir, _)| dir.to_string()),
            EditorItem::Diff(_) | EditorItem::Commit { .. } => None,
        }
    }

    /// An item's icon (spec 12.2): a terminal's process's mark, else the item's own icon.
    fn item_icon(&self, item: &EditorItem, cx: &gpui::App) -> crate::process_icons::ItemIcon {
        match item {
            EditorItem::Terminal(terminal) => crate::process_icons::for_process(&terminal.read(cx).process_name()),
            _ => crate::process_icons::ItemIcon::Mono(self.item_title(item, cx).1),
        }
    }

    /// An item's title and monochrome icon (drag previews; `item_icon` for headers and tabs).
    fn item_title(&self, item: &EditorItem, cx: &gpui::App) -> (String, &'static str) {
        let name = |path: &str| path.rsplit('/').next().unwrap_or(path).to_string();
        match item {
            // Its process's icon (spec 12.2).
            EditorItem::Terminal(terminal) => {
                let terminal = terminal.read(cx);
                (terminal.display_title(), icons::TERMINAL)
            }
            EditorItem::File(editor) => {
                let editor = editor.read(cx);
                (editor.name().to_string(), icons::for_file(&editor.path))
            }
            EditorItem::Diff(change) => {
                let side = if change.group == scry_core::Group::Staged { "Index" } else { "Working Tree" };
                (format!("{} ({side})", name(&change.path)), icons::DIFF_SINGLE)
            }
            EditorItem::Commit { commit, change } => (format!("{} ({})", name(&change.path), &commit[..commit.len().min(7)]), icons::GIT_COMMIT),
        }
    }

    // MARK: Editor tabs (spec 9.1)

    // MARK: Graph and Generate Commit Message (spec 6.5, 6.7)

    /// A file's change in a commit, as a preview.
    fn open_commit_tab(&mut self, commit: String, change: Change, window: &mut Window, cx: &mut Context<Self>) {
        let key = format!("commit:{commit}:{}", change.path);
        let pane = self.sidebar_pane(&key, window, cx);
        self.clear_pane_for(pane, &key, cx);
        if let Some(group) = self.group_by_mut(pane) {
            group.tabs.open(key, true, || EditorItem::Commit { commit, change });
        }
        self.after_tab_change(cx);
    }

    /// An expanded Graph commit: list its files in the background.
    fn load_commit_files(&mut self, id: String, cx: &mut Context<Self>) {
        let Some(repo) = self.repo.clone() else { return };
        let task = repo.commit_files(id.clone());
        cx.spawn(async move |this, cx| {
            let files = task.await;
            this.update(cx, |this, cx| match files {
                Ok(files) => this.file_list.update(cx, |list, cx| list.set_commit_files(id, files, cx)),
                Err(error) => {
                    this.file_list.update(cx, |list, cx| list.set_commit_files(id, Vec::new(), cx));
                    this.show_message(format!("Couldn't list the commit's files: {error}"), true, cx);
                }
            })
            .ok();
        })
        .detach();
    }

    /// ✨: run the commit message command on the changes and put its reply in the message field.
    fn generate_commit_message(&mut self, cx: &mut Context<Self>) {
        let Some(repo) = self.repo.clone() else { return };
        let setting = cx.global::<Settings>().config.commit_message_command.clone();
        let task = repo.generate_commit_message(setting);
        self.file_list.update(cx, |list, cx| list.set_generating(true, cx));
        cx.spawn(async move |this, cx| {
            let result = task.await;
            this.update(cx, |this, cx| {
                this.file_list.update(cx, |list, cx| list.set_generating(false, cx));
                match result {
                    Ok(message) => this.file_list.update(cx, |list, cx| list.set_commit_message(message, cx)),
                    Err(error) => this.show_message(format!("Generate Commit Message: {error}"), true, cx),
                }
            })
            .ok();
        })
        .detach();
    }

    /// Opens a change's diff (a preview unless `preview` is false) where [`Self::sidebar_pane`] says.
    fn open_diff_tab(&mut self, change: Change, preview: bool, window: &mut Window, cx: &mut Context<Self>) {
        let key = format!("diff:{:?}:{}", change.group, change.path);
        let pane = self.sidebar_pane(&key, window, cx);
        self.clear_pane_for(pane, &key, cx);
        let item = change.clone();
        let Some(group) = self.group_by_mut(pane) else { return };
        let index = group.tabs.open(key, preview, || EditorItem::Diff(item));
        // The status may have moved on (e.g. M to A); keep the pane's change current.
        group.tabs.tabs[index].item = EditorItem::Diff(change);
        self.after_tab_change(cx);
    }

    /// Opens a file (a tab path: relative to the project's folder, or absolute) where spec 9.1
    /// says, optionally at a 1-based line and focused.
    pub fn open_file_tab(&mut self, path: String, preview: bool, line: Option<usize>, focus: bool, window: &mut Window, cx: &mut Context<Self>) {
        let pane = self.editor_pane(&format!("file:{path}"), window, cx);
        self.open_file_in(pane, path, preview, line, focus, window, cx);
    }

    /// Opens a file in pane `pane`, in place of what it showed, and focuses the pane.
    #[allow(clippy::too_many_arguments)]
    fn open_file_in(&mut self, pane: GroupId, path: String, preview: bool, line: Option<usize>, focus: bool, window: &mut Window, cx: &mut Context<Self>) {
        let key = format!("file:{path}");
        self.clear_pane_for(pane, &key, cx);
        self.set_active_pane(pane);
        let backend = self.backend.clone();
        let lsp = self.lsp.downgrade();
        let mut created = None;
        let index = {
            let make = || {
                let editor = cx.new(|cx| FileEditor::new(backend.clone(), path.clone(), Some(lsp), window, cx));
                created = Some(editor.clone());
                EditorItem::File(editor)
            };
            let Some(group) = self.group_by_mut(pane) else { return };
            group.tabs.open(key, preview, make)
        };
        if let Some(editor) = created {
            self.watch_file_editor(&editor, window, cx);
            // Diagnostics the server already published for this file.
            let uri = scry_core::lsp::file_uri(editor.read(cx).abs_path());
            self.apply_diagnostics(&uri, cx);
        }
        self.after_tab_change(cx);
        if let EditorItem::File(editor) = &self.group().tabs.tabs[index].item {
            let editor = editor.clone();
            if let Some(line) = line {
                editor.update(cx, |e, cx| e.go_to_line(line, window, cx));
            }
            if focus {
                editor.update(cx, |e, cx| e.focus(window, cx));
            }
        }
    }

    /// The editor showing this file, after opening it (a definition, an edit from the language
    /// server).
    fn file_editor_at(&self, path: &str) -> Option<Entity<FileEditor>> {
        let group = self.group_by(self.pane_with(&format!("file:{path}"))?)?;
        match group.item() {
            Some(EditorItem::File(editor)) => Some(editor.clone()),
            _ => None,
        }
    }

    fn watch_file_editor(&mut self, editor: &Entity<FileEditor>, window: &mut Window, cx: &mut Context<Self>) {
        cx.subscribe_in(editor, window, |this, editor, event, window, cx| match event {
            FileEditorEvent::DirtyChanged | FileEditorEvent::PreviewChanged => cx.notify(),
            FileEditorEvent::DiskConflict => {
                let name = editor.read(cx).name().to_string();
                let answer = window.prompt(
                    gpui::PromptLevel::Warning,
                    &format!("{name} changed on disk."),
                    Some("You have unsaved changes in this file. Reload it from disk and lose them?"),
                    &["Keep My Changes", "Reload"],
                    cx,
                );
                let editor = editor.clone();
                cx.spawn_in(window, async move |_, cx| {
                    if answer.await == Ok(1) {
                        editor.update_in(cx, |e, window, cx| e.reload(window, cx)).ok();
                    }
                })
                .detach();
            }
            FileEditorEvent::Message(text, error) => this.show_message(text.clone(), *error, cx),
            FileEditorEvent::AddToAgent { abs, lines } => this.add_to_agent(abs, *lines, window, cx),
            FileEditorEvent::Close => {
                if let Some((group, index)) = this.tab_of(editor) {
                    this.close_tab(group, index, window, cx);
                }
            }
            // Vim's `gt` / `gT`: the project's tabs (spec 9.8).
            FileEditorEvent::Cycle(forward) => this.cycle_spaces(*forward, window, cx),
            // A definition in another file (inside the project or not, e.g. the standard library).
            FileEditorEvent::OpenLocation { path, line, character } => {
                if let Some((group, _)) = this.tab_of(editor) {
                    this.set_active_pane(group);
                }
                let path = this.project_path(path);
                this.open_file_tab(path.clone(), false, None, true, window, cx);
                if let Some(editor) = this.file_editor_at(&path) {
                    let (line, character) = (*line, *character);
                    editor.update(cx, |e, cx| e.go_to(line, character, window, cx));
                }
            }
            FileEditorEvent::OpenFile(path) => {
                let path = this.project_path(std::path::Path::new(path));
                if this.backend.is_file(&path) {
                    this.open_file_tab(path, false, None, true, window, cx);
                } else {
                    this.show_message(format!("Can't open {path}"), true, cx);
                }
            }
            // Editing keeps a preview tab.
            FileEditorEvent::Edited => {
                if let Some((group, index)) = this.tab_of(editor)
                    && let Some(group) = this.group_by_mut(group)
                    && group.tabs.tabs[index].preview
                {
                    group.tabs.pin(index);
                    cx.notify();
                }
            }
        })
        .detach();
    }

    /// Moves a file or folder into the folder `into` (a cut's Paste, or a drag and drop in the
    /// Explorer, spec 7.2), then follows it everywhere. Paths are the Explorer's.
    fn move_entry(&mut self, from: String, into: String, cx: &mut Context<Self>) {
        let task = self.explorer_backend(cx).move_path(from.clone(), into);
        cx.spawn(async move |this, cx| {
            let result = task.await;
            this.update(cx, |this, cx| match result {
                Ok(path) => {
                    this.apply_move(&from, &path, cx);
                    // A cut is spent once it's pasted.
                    this.explorer.update(cx, |explorer, cx| explorer.note_pasted(&path, cx));
                    this.show_message(format!("Moved to {path}"), false, cx);
                }
                Err(error) => this.show_message(error, true, cx),
            })
            .ok();
        })
        .detach();
    }

    /// Copies files and folders dropped from Finder into the folder `into` (spec 7.2) and shows
    /// them in the Explorer; every item is tried, and the first failure is reported.
    fn copy_in(&mut self, paths: Vec<std::path::PathBuf>, into: String, cx: &mut Context<Self>) {
        let task = self.explorer_backend(cx).copy_external(paths, into);
        cx.spawn(async move |this, cx| {
            let results = task.await;
            this.update(cx, |this, cx| {
                let copied: Vec<(String, bool)> = results.iter().filter_map(|r| r.as_ref().ok().cloned()).collect();
                for (path, is_dir) in &copied {
                    this.explorer.update(cx, |explorer, cx| explorer.note_created(path, *is_dir, cx));
                }
                if !copied.is_empty() {
                    this.refresh(cx);
                }
                if let Some((last, _)) = copied.last() {
                    this.explorer.update(cx, |explorer, cx| explorer.reveal(last, cx));
                }
                match results.iter().find_map(|r| r.as_ref().err()) {
                    Some(error) => this.show_message(error.clone(), true, cx),
                    None if copied.len() == 1 => this.show_message(format!("Copied to {}", copied[0].0), false, cx),
                    None => this.show_message(format!("Copied {} items", copied.len()), false, cx),
                }
            })
            .ok();
        })
        .detach();
    }

    /// A file or folder was renamed or moved on disk (paths relative to the Explorer's folder):
    /// follow it in the open tabs, the diff selections, the recent files and the Explorer
    /// (commit diffs stay pinned to their commit).
    fn apply_move(&mut self, from: &str, to: &str, cx: &mut Context<Self>) {
        if from == to {
            return;
        }
        let root = self.explorer.read(cx).root().to_path_buf();
        let (abs_from, abs_to) = (root.join(from), root.join(to));
        // A path under `from` (absolute), moved under `to`.
        let moved_abs = |abs: &Path| -> Option<PathBuf> { abs.strip_prefix(&abs_from).ok().map(|rest| if rest.as_os_str().is_empty() { abs_to.clone() } else { abs_to.join(rest) }) };
        let moved = |this: &Self, path: &str| moved_abs(&this.abs_path(path)).map(|abs| this.project_path(&abs));
        let recent: Vec<String> = self.recent_files.iter().map(|p| moved(self, p).unwrap_or_else(|| p.clone())).collect();
        self.recent_files = recent;
        let repo_root = self.repo.as_ref().map(|r| r.root().to_path_buf());
        let moved_change = |path: &str| -> Option<String> {
            let root = repo_root.as_ref()?;
            let abs = moved_abs(&root.join(path))?;
            abs.strip_prefix(root).ok().map(|p| p.to_string_lossy().into_owned())
        };
        let mut renamed = Vec::new();
        for group in &mut self.groups {
            if let Some(change) = &mut group.selected
                && let Some(path) = moved_change(&change.path)
            {
                change.path = path;
            }
            for (index, tab) in group.tabs.tabs.iter_mut().enumerate() {
                match &mut tab.item {
                    EditorItem::File(editor) => renamed.push((group.id, index, editor.clone())),
                    EditorItem::Diff(change) => {
                        if let Some(new) = moved_change(&change.path) {
                            change.path = new.clone();
                            tab.key = format!("diff:{:?}:{new}", change.group);
                        }
                    }
                    EditorItem::Commit { .. } | EditorItem::Terminal(_) => {}
                }
            }
        }
        for (group, index, editor) in renamed {
            let path = editor.read(cx).path.clone();
            if let Some(new) = moved(self, &path) {
                editor.update(cx, |editor, cx| editor.renamed(new.clone(), cx));
                if let Some(group) = self.group_by_mut(group) {
                    group.tabs.tabs[index].key = format!("file:{new}");
                }
            }
        }
        self.explorer.update(cx, |explorer, cx| explorer.note_moved(from, to, cx));
        self.explorer.update(cx, |explorer, cx| explorer.reveal(to, cx));
        self.refresh(cx);
        cx.notify();
    }

    /// The focused pane, or what it shows, changed: load a diff's change, or reveal a file.
    fn after_tab_change(&mut self, cx: &mut Context<Self>) {
        let id = self.active_group();
        // Where the next file or diff opens (spec 9.1).
        if matches!(self.active_item(), Some(EditorItem::File(_) | EditorItem::Diff(_) | EditorItem::Commit { .. })) {
            self.space_mut().last_editor = Some(id);
        }
        let path = match self.active_item() {
            Some(EditorItem::Diff(change)) => {
                let change = change.clone();
                let path = self.repo_file(&change.path);
                if self.group().selected.as_ref() != Some(&change) {
                    self.select(id, Some(change), cx);
                }
                path
            }
            Some(EditorItem::File(editor)) => {
                let path = editor.read(cx).path.clone();
                let group = self.group_mut();
                group.selected = None;
                group.diff_task = None;
                self.recent_files.retain(|p| *p != path);
                self.recent_files.insert(0, path.clone());
                self.recent_files.truncate(crate::quick_open::MAX_RECENT);
                Some(path)
            }
            // A commit's diff never changes: loaded once, not followed by refreshes.
            Some(EditorItem::Commit { commit, change }) => {
                let (commit, change) = (commit.clone(), change.clone());
                let path = self.repo_file(&change.path);
                let group = self.group_mut();
                group.selected = None;
                group.diff_view.update(cx, |view, cx| view.set_content(DiffContent::Loading, cx));
                if let Some(repo) = self.repo.clone() {
                    let contents = repo.commit_contents(commit, change.clone());
                    self.load_diff_from(id, change, false, contents, cx);
                }
                path
            }
            Some(EditorItem::Terminal(terminal)) => {
                let terminal = terminal.clone();
                self.terminal_focused(&terminal, cx);
                None
            }
            None => {
                self.select(id, None, cx);
                None
            }
        };
        if let Some(path) = path.and_then(|p| self.explorer_relative(&p, cx)) {
            self.explorer.update(cx, |explorer, cx| explorer.reveal(&path, cx));
        }
        cx.notify();
    }

    fn activate_tab(&mut self, group: GroupId, index: usize, window: &mut Window, cx: &mut Context<Self>) {
        let Some(g) = self.group_by_mut(group) else { return };
        if index < g.tabs.tabs.len() {
            g.tabs.active = Some(index);
            self.set_active_pane(group);
            self.after_tab_change(cx);
            self.focus_editor_area(window, cx);
        }
    }

    /// Closes a pane's item (and so the pane); an unsaved file asks Save / Don't Save / Cancel
    /// first, a terminal ends.
    pub fn close_tab(&mut self, group: GroupId, index: usize, window: &mut Window, cx: &mut Context<Self>) {
        let Some(tab) = self.group_by(group).and_then(|g| g.tabs.tabs.get(index)) else { return };
        if let EditorItem::File(editor) = &tab.item
            && editor.read(cx).is_dirty()
        {
            let editor = editor.clone();
            let name = editor.read(cx).name().to_string();
            let answer = window.prompt(
                gpui::PromptLevel::Warning,
                &format!("Do you want to save the changes you made to {name}?"),
                Some("Your changes will be lost if you don't save them."),
                &["Save", "Don't Save", "Cancel"],
                cx,
            );
            cx.spawn_in(window, async move |this, cx| {
                let answer = answer.await.unwrap_or(2);
                this.update_in(cx, |this, window, cx| {
                    if answer == 0 {
                        if let Err(error) = editor.update(cx, |e, cx| e.save(cx)) {
                            this.show_message(error, true, cx);
                            return;
                        }
                    }
                    if answer <= 1 && let Some((group, index)) = this.tab_of(&editor) {
                        this.finish_close(group, index, window, cx);
                    }
                })
                .ok();
            })
            .detach();
            return;
        }
        self.finish_close(group, index, window, cx);
    }

    fn finish_close(&mut self, group: GroupId, index: usize, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(tab) = self.group_by_mut(group).and_then(|g| g.tabs.close(index)) {
            self.release(tab.item, cx);
        }
        self.remove_group_if_empty(group, cx);
        if self.group_by(group).is_some() {
            self.set_active_pane(group);
        }
        self.after_tab_change(cx);
        self.focus_editor_area(window, cx);
    }

    /// ⌘W: closes the focused pane. `false` when it's empty (the project closes).
    pub fn close_active_editor(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        match self.group().tabs.active {
            Some(index) => {
                self.close_tab(self.active_group(), index, window, cx);
                true
            }
            None => false,
        }
    }

    /// ⌘S on the active file tab.
    pub fn save_active(&mut self, cx: &mut Context<Self>) {
        if let Some(EditorItem::File(editor)) = self.active_item() {
            let editor = editor.clone();
            match editor.update(cx, |e, cx| e.save(cx)) {
                Ok(()) => {
                    let name = editor.read(cx).name().to_string();
                    self.show_message(format!("Saved {name}"), false, cx);
                }
                Err(error) => self.show_message(error, true, cx),
            }
        }
    }

    /// Focuses the focused pane's content (Tab from the lists).
    pub fn focus_editor_area(&self, window: &mut Window, cx: &mut Context<Self>) {
        match self.active_item() {
            Some(EditorItem::File(editor)) => editor.update(cx, |e, cx| e.focus(window, cx)),
            Some(EditorItem::Terminal(terminal)) => terminal.update(cx, |t, cx| t.focus(window, cx)),
            _ => self.group().diff_view.update(cx, |v, cx| v.focus(window, cx)),
        }
    }

    /// After a refresh: open files reload when changed on disk; unsaved ones ask first (their
    /// `DiskConflict`).
    fn check_open_files(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let editors: Vec<Entity<FileEditor>> = self.file_editors().cloned().collect();
        for editor in editors {
            editor.update(cx, |e, cx| e.check_disk(window, cx));
        }
    }

    // MARK: Source control actions (spec 6.4, 6.6)

    /// Waits for a stage / unstage / discard running off the UI thread, then refreshes the list
    /// straight away (the watcher would notice too, a little later). Failures show git's message.
    fn run_git_action(&mut self, task: Option<Task<Result<(), String>>>, cx: &mut Context<Self>) {
        let Some(task) = task else { return };
        cx.spawn(async move |this, cx| {
            let result = task.await;
            this.update(cx, |this, cx| {
                if let Err(error) = result {
                    this.show_message(error, true, cx);
                }
                this.refresh(cx);
            })
            .ok();
        })
        .detach();
    }

    /// Commits (or amends) in the background, since hooks can take a while, then pushes for
    /// Commit & Push. Success clears the message; a failure shows git's full output (e.g. a hook's
    /// complaints) in a dialog. A failed push keeps the commit.
    fn commit(&mut self, message: String, stage_all: bool, mode: CommitMode, cx: &mut Context<Self>) {
        let Some(backend) = self.repo.clone() else { return };
        self.file_list.update(cx, |list, cx| list.set_committing(true, cx));
        cx.spawn(async move |this, cx| {
            let options = scry_core::CommitOptions { stage_all, amend: mode == CommitMode::Amend };
            // (commit id, push result when asked to push)
            let result = match backend.commit(message, options).await {
                Ok(id) if mode == CommitMode::CommitAndPush => Ok((id, Some(backend.push().await))),
                Ok(id) => Ok((id, None)),
                Err(error) => Err(error),
            };
            let failure: Option<(&str, String)> = match &result {
                Err(error) => Some((if mode == CommitMode::Amend { "Amend failed" } else { "Commit failed" }, error.clone())),
                Ok((id, Some(Err(error)))) => Some(("Push failed", format!("Committed {id}, but the push failed:\n\n{error}"))),
                Ok(_) => None,
            };
            this.update(cx, |this, cx| {
                this.file_list.update(cx, |list, cx| {
                    list.set_committing(false, cx);
                    if result.is_ok() {
                        list.commit_succeeded(cx);
                    }
                });
                if let Ok((id, pushed)) = &result {
                    let verb = if mode == CommitMode::Amend { "Amended" } else { "Committed" };
                    let text = match pushed {
                        Some(Ok(to)) => format!("{verb} {id} and pushed to {to}"),
                        _ => format!("{verb} {id}"),
                    };
                    this.show_message(text, false, cx);
                }
                this.refresh(cx);
            })
            .ok();
            if let Some((title, detail)) = failure
                && let Some(window) = cx.update(|cx| cx.active_window())
            {
                window
                    .update(cx, |_, window, cx| {
                        let _ = window.prompt(gpui::PromptLevel::Warning, title, Some(&detail), &["OK"], cx);
                    })
                    .ok();
            }
        })
        .detach();
    }

    /// Reloads the Explorer, the branch, `git status` and the shown diffs on a background
    /// thread. Requests that arrive while a refresh runs are merged into one follow-up refresh.
    pub fn refresh(&mut self, cx: &mut Context<Self>) {
        if self.refreshing {
            self.refresh_again = true;
            return;
        }
        self.refreshing = true;
        let repo = self.repo.clone();
        let explorer = self.explorer_backend(cx);
        // The Explorer's folder inside the repository, for its decorations.
        let prefix = repo.as_ref().and_then(|r| explorer.root().strip_prefix(r.root()).ok()).map(|p| p.to_string_lossy().into_owned());
        // The file tree is only listed while the Explorer is on screen.
        let want_files = self.left_view == LeftView::Explorer;
        cx.spawn(async move |this, cx| {
            let files = if want_files { Some(explorer.files().await) } else { None };
            let (graph, head, status) = match &repo {
                Some(repo) => (repo.log().await.unwrap_or_default(), repo.head().await.ok(), Some(repo.status().await)),
                None => (Vec::new(), None, None),
            };
            this.update(cx, |this, cx| {
                // The Explorer moved on meanwhile: the next refresh lists its new folder.
                let current = this.explorer.read(cx).root() == explorer.root();
                this.head = head;
                this.file_list.update(cx, |list, cx| list.set_graph(graph, cx));
                if let Some(files) = files.filter(|_| current) {
                    this.explorer.update(cx, |explorer, cx| explorer.set_files(files, cx));
                }
                match status {
                    Some(Ok(status)) => {
                        let first_load = this.status.is_none();
                        let changed = this.status.as_ref() != Some(&status);
                        if changed && !first_load && !this.is_active {
                            this.has_unseen_activity = true;
                        }
                        this.change_count = status.counts().files;
                        let flash = std::mem::take(&mut this.pending_flash);
                        this.file_list.update(cx, |list, cx| {
                            list.set_status(status.clone(), cx);
                            if !first_load {
                                list.flash(flash, cx);
                            }
                        });
                        if current {
                            this.explorer.update(cx, |explorer, cx| explorer.set_status(Some(&status), prefix.as_deref(), cx));
                        }
                        this.status = Some(status);
                        this.status_error = None;
                    }
                    Some(Err(error)) => {
                        let message = error;
                        this.file_list.update(cx, |list, cx| list.set_error(message.clone(), cx));
                        this.status_error = Some(message);
                    }
                    None => {
                        this.status = None;
                        this.status_error = None;
                        this.change_count = 0;
                        this.pending_flash.clear();
                        this.file_list.update(cx, |list, cx| list.set_error("The folder isn't a git repository".into(), cx));
                        this.explorer.update(cx, |explorer, cx| explorer.set_status(None, None, cx));
                    }
                }
                // A shown diff may have changed on disk even if its status didn't.
                let shown: Vec<(GroupId, Change)> = this.groups.iter().filter_map(|g| g.selected.clone().map(|c| (g.id, c))).collect();
                for (group, change) in shown {
                    this.load_diff(group, change, true, cx);
                }
                this.refreshing = false;
                if std::mem::take(&mut this.refresh_again) {
                    this.refresh(cx);
                }
                cx.notify();
            })
            .ok();
            // Open files may have changed on disk too (reloading needs the window).
            if let Ok(window) = this.read_with(cx, |this, _| this.window) {
                cx.update_window(window, |_, window, cx| {
                    this.update(cx, |this, cx| this.check_open_files(window, cx)).ok();
                })
                .ok();
            }
        })
        .detach();
    }

    /// A group's diff tab became active: load both sides and diff them in the background.
    fn select(&mut self, group: GroupId, change: Option<Change>, cx: &mut Context<Self>) {
        let Some(g) = self.group_by_mut(group) else { return };
        g.selected = change.clone();
        match change {
            Some(change) => {
                g.diff_view.update(cx, |view, cx| view.set_content(DiffContent::Loading, cx));
                self.load_diff(group, change, false, cx);
            }
            None => {
                g.diff_task = None;
                g.diff_view.update(cx, |view, cx| view.set_content(DiffContent::Empty, cx));
            }
        }
        cx.notify();
    }

    /// Diffs `change` in the background. A live `update` keeps the diff view's scroll position.
    fn load_diff(&mut self, group: GroupId, change: Change, update: bool, cx: &mut Context<Self>) {
        let Some(repo) = self.repo.clone() else { return };
        let contents = repo.contents(change.clone());
        self.load_diff_from(group, change, update, contents, cx);
    }

    /// Diffs `change` with the two sides `contents` reads (the working tree and index, or a
    /// commit), into the group's diff view.
    fn load_diff_from(
        &mut self,
        group: GroupId,
        change: Change,
        update: bool,
        contents: Task<scry_core::Contents>,
        cx: &mut Context<Self>,
    ) {
        let task = cx.spawn(async move |this, cx| {
            let contents = contents.await;
            let content = cx
                .background_executor()
                .spawn(async move {
                    match (&contents.old, &contents.new) {
                        (Side::TooLarge(n), _) | (_, Side::TooLarge(n)) => DiffContent::TooLarge(*n),
                        (Side::Binary, _) | (_, Side::Binary) => DiffContent::Binary,
                        _ => {
                            let old = contents.old.text().unwrap_or("");
                            let new = contents.new.text().unwrap_or("");
                            let old_path = change.orig_path.as_deref().unwrap_or(&change.path);
                            DiffContent::Diff(Arc::new(DiffData {
                                diff: FileDiff::compute(old, new),
                                old_syntax: scry_core::highlight::highlight(old_path, old),
                                new_syntax: scry_core::highlight::highlight(&change.path, new),
                            }))
                        }
                    }
                })
                .await;
            this.update(cx, |this, cx| {
                if let Some(g) = this.group_by(group) {
                    g.diff_view.update(cx, |view, cx| {
                        if update {
                            view.update_content(content, cx)
                        } else {
                            view.set_content(content, cx)
                        }
                    });
                }
            })
            .ok();
        });
        if let Some(g) = self.group_by_mut(group) {
            g.diff_task = Some(task);
        }
    }

    /// ⌘E (Enter / o in the diff): the selected change's file in a kept file tab at the diff's
    /// current line, focused (spec 9.1).
    pub fn open_selected(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(change) = self.group().selected.clone() else {
            if !matches!(self.active_item(), Some(EditorItem::File(_))) {
                self.show_message("Select a file to open it".into(), true, cx);
            }
            return;
        };
        if change.status == FileStatus::Deleted {
            self.show_message(format!("{} was deleted; nothing to open", change.path), true, cx);
            return;
        }
        let line = self.group().diff_view.read(cx).current_line();
        if let Some(path) = self.repo_file(&change.path) {
            self.open_file_tab(path, false, line, true, window, cx);
        }
    }

    // MARK: Terminals (Article 12)

    /// Shows a new terminal in the focused pane when it's empty, else in a new tab.
    fn add_terminal(&mut self, terminal: Entity<TerminalView>, window: &mut Window, cx: &mut Context<Self>) {
        self.watch_terminal(terminal.clone(), window, cx);
        self.place_terminal(terminal, window, cx);
    }

    fn place_terminal(&mut self, terminal: Entity<TerminalView>, window: &mut Window, cx: &mut Context<Self>) {
        if self.group().item().is_some() {
            self.new_space(window, cx);
        }
        let key = format!("terminal:{}", terminal.entity_id());
        self.group_mut().tabs.open(key, false, || EditorItem::Terminal(terminal.clone()));
        if self.last_terminal.as_ref().and_then(|t| t.upgrade()).is_none() {
            self.last_terminal = Some(terminal.downgrade());
        }
        self.after_tab_change(cx);
    }

    /// Retitles its tab; a new folder moves the Explorer when it's the followed terminal; its
    /// agent's plan file opens beside it.
    fn watch_terminal(&mut self, terminal: Entity<TerminalView>, window: &mut Window, cx: &mut Context<Self>) {
        cx.subscribe_in(&terminal, window, |this, terminal, event, window, cx| match event {
            TerminalEvent::TitleChanged => cx.notify(),
            TerminalEvent::CwdChanged => {
                if this.last_terminal.as_ref().is_some_and(|t| *t == terminal.downgrade()) {
                    this.follow_terminal(terminal, cx);
                }
            }
            TerminalEvent::PlanWritten(path) => this.plan_written(terminal, path.clone(), window, cx),
            // Right-click: its pane becomes the focused one, so the menu's pane actions act on it.
            TerminalEvent::ContextMenu(at) => {
                let pane = this.pane_of_terminal(terminal);
                let floating = pane.is_some_and(|id| this.is_floating(id));
                let zoomed = pane.is_some_and(|id| this.space_of(id).is_some_and(|i| this.spaces[i].zoomed == Some(id)));
                if let Some(id) = pane {
                    this.set_active_pane(id);
                    cx.notify();
                }
                let at = *at;
                terminal.update(cx, |t, cx| t.open_context_menu(at, crate::terminal::PaneState { floating, zoomed }, window, cx));
            }
        })
        .detach();
    }

    /// The terminal an editor's Add to Agent goes to (spec 12.7): the last-focused terminal when
    /// it runs an agent, else any that does.
    fn agent_terminal(&self, cx: &gpui::App) -> Option<Entity<TerminalView>> {
        let last = self.last_terminal.as_ref().and_then(|t| t.upgrade()).filter(|t| t.read(cx).runs_agent());
        last.or_else(|| self.terminals().into_iter().find(|t| t.read(cx).runs_agent()))
    }

    /// Add to Agent (spec 12.7): types a mention of the file (and lines) into the agent's
    /// terminal and focuses it.
    pub fn add_to_agent(&mut self, abs: &Path, lines: Option<(usize, usize)>, window: &mut Window, cx: &mut Context<Self>) {
        let Some(terminal) = self.agent_terminal(cx) else {
            self.show_message("No agent running in a terminal".into(), true, cx);
            return;
        };
        let text = crate::terminal_agent::mention(abs, terminal.read(cx).cwd(), lines);
        terminal.update(cx, |t, _| t.type_text(&text));
        if let Some(pane) = self.pane_of_terminal(&terminal) {
            self.activate_group(pane, cx);
            if let Some(group) = self.group_by_mut(pane)
                && let Some(index) = group.tabs.tabs.iter().position(|tab| matches!(&tab.item, EditorItem::Terminal(t) if *t == terminal))
            {
                group.tabs.active = Some(index);
            }
        }
        self.after_tab_change(cx);
        terminal.update(cx, |t, cx| t.focus(window, cx));
        self.terminal_focused(&terminal, cx);
    }

    /// The pane showing a terminal.
    fn pane_of_terminal(&self, terminal: &Entity<TerminalView>) -> Option<GroupId> {
        self.spaces.iter().flat_map(|space| space.panes()).find(|&id| {
            self.group_by(id).is_some_and(|group| group.tabs.tabs.iter().any(|tab| matches!(&tab.item, EditorItem::Terminal(t) if t == terminal)))
        })
    }

    /// An agent in `terminal` wrote its plan file (spec 12.7): it opens in a pane split right of
    /// the terminal, without taking focus, once the terminal's tab is on screen (until then the
    /// terminal says it again). A file already open stays where it is.
    pub fn plan_written(&mut self, terminal: &Entity<TerminalView>, abs: PathBuf, window: &mut Window, cx: &mut Context<Self>) {
        let Some(pane) = self.pane_of_terminal(terminal) else { return };
        if self.space_of(pane) != Some(self.active_space) {
            return;
        }
        terminal.update(cx, |t, _| t.plan_opened(abs.clone()));
        let path = self.project_path(&abs);
        if self.pane_with(&format!("file:{path}")).is_some() {
            return;
        }
        let was_active = self.active_group();
        self.set_active_pane(pane);
        let beside = self.split_empty(Axis::Row, window, cx);
        self.open_file_in(beside, path, false, None, false, window, cx);
        self.set_active_pane(was_active);
        cx.notify();
    }

    /// A new login shell in the focused pane if it's empty (else a new tab).
    fn new_terminal_in(&mut self, cwd: Option<PathBuf>, window: &mut Window, cx: &mut Context<Self>) {
        let terminal = cx.new(|cx| TerminalView::new_shell(self.backend.clone(), cwd, cx));
        self.add_terminal(terminal.clone(), window, cx);
        terminal.update(cx, |t, cx| t.focus(window, cx));
        self.terminal_focused(&terminal, cx);
    }

    /// The folder new terminals start in: the followed terminal's, else the project's.
    fn active_cwd(&self, cx: &gpui::App) -> Option<PathBuf> {
        let terminal = match self.active_item() {
            Some(EditorItem::Terminal(t)) => Some(t.clone()),
            _ => self.last_terminal.as_ref().and_then(|t| t.upgrade()),
        };
        terminal.and_then(|t| t.read(cx).cwd().map(Path::to_path_buf))
    }

    /// Opens the project's terminals: the ones still running on the server (in their saved
    /// places when a layout was restored, the rest each in a tab of its own), or else the agent
    /// shell (spec 12.1, 12.3).
    pub fn place_terminals(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let running = std::mem::take(&mut self.unplaced_terminals);
        let agent_command = cx.global::<Settings>().config.agent_command.clone();
        let have_terminal = !self.terminals().is_empty();
        if running.is_empty() && !have_terminal {
            let terminal = cx.new(|cx| TerminalView::new(self.backend.clone(), agent_command, None, cx));
            terminal.update(cx, |t, cx| t.focus_next_render(cx));
            self.add_terminal(terminal, window, cx);
            return;
        }
        for id in running {
            let agent = agent_command.clone().filter(|_| !have_terminal);
            let terminal = cx.new(|cx| TerminalView::attach(self.backend.clone(), id, agent, cx));
            self.add_terminal(terminal, window, cx);
        }
    }

    /// A terminal took focus: the Explorer follows it from now on (spec 12.6).
    fn terminal_focused(&mut self, terminal: &Entity<TerminalView>, cx: &mut Context<Self>) {
        if self.last_terminal.as_ref().is_some_and(|t| *t == terminal.downgrade()) {
            return;
        }
        self.last_terminal = Some(terminal.downgrade());
        self.follow_terminal(terminal, cx);
    }

    /// Moves the Explorer to the terminal's folder once it has settled for a moment.
    fn follow_terminal(&mut self, terminal: &Entity<TerminalView>, cx: &mut Context<Self>) {
        let Some(dir) = terminal.read(cx).cwd().map(Path::to_path_buf) else { return };
        self._cwd_task = Some(cx.spawn(async move |this, cx| {
            cx.background_executor().timer(CWD_SETTLE).await;
            this.update(cx, |this, cx| this.set_explorer_root(dir, cx)).ok();
        }));
    }

    /// Shows a folder in the Explorer, and Source Control follows it into or out of a repository
    /// (spec 6, 7.1, 12.6).
    pub fn set_explorer_root(&mut self, dir: PathBuf, cx: &mut Context<Self>) {
        if self.explorer.read(cx).root() == dir {
            return;
        }
        let explorer = self.backend.at(dir.clone());
        self.explorer.update(cx, |e, cx| e.set_root(explorer, cx));
        self.agent_panel.update(cx, |p, cx| p.set_cwd(dir.clone(), cx));
        // Still in the same repository: nothing to find.
        if self.repo.as_ref().is_some_and(|r| dir.starts_with(r.root())) {
            self.refresh(cx);
            cx.notify();
            return;
        }
        let task = self.backend.discover(dir.clone());
        cx.spawn(async move |this, cx| {
            let repo = task.await;
            this.update(cx, |this, cx| {
                // The Explorer may have moved on meanwhile.
                if this.explorer.read(cx).root() == dir {
                    this.set_repo(repo, cx);
                }
            })
            .ok();
        })
        .detach();
        cx.notify();
    }

    /// Source Control's repository changed (or there's none now): its views start over, the
    /// watcher follows, and diff tabs of the old one close.
    fn set_repo(&mut self, root: Option<PathBuf>, cx: &mut Context<Self>) {
        let same = match (&self.repo, &root) {
            (Some(repo), Some(root)) => repo.root() == root,
            (None, None) => true,
            _ => false,
        };
        if !same {
            self.repo = root.map(|root| self.backend.at(root));
            self.head = None;
            self.status = None;
            self.status_error = None;
            self.change_count = 0;
            self.pending_flash.clear();
            for group in &mut self.groups {
                group.tabs.tabs.retain(|t| !matches!(t.item, EditorItem::Diff(_) | EditorItem::Commit { .. }));
                group.tabs.active = group.tabs.active.map(|a| a.min(group.tabs.tabs.len().saturating_sub(1))).filter(|_| !group.tabs.is_empty());
                group.selected = None;
                group.diff_task = None;
            }
            let empty: Vec<GroupId> = self.groups.iter().filter(|g| g.tabs.is_empty()).map(|g| g.id).collect();
            for id in empty {
                self.remove_group_if_empty(id, cx);
            }
            self.file_list.update(cx, |list, cx| list.set_graph(Vec::new(), cx));
        }
        // Servers rely on the watcher only while it covers their root recursively (in git).
        let watched = self.repo.as_ref().is_some_and(|repo| self.backend.root().starts_with(repo.root()));
        self.lsp.update(cx, |m, cx| m.set_watches_files(watched, cx));
        // Outside git the watcher watches the Explorer's own folder, so it follows that too.
        if !same || self.repo.is_none() {
            self.start_watching(cx);
        }
        self.refresh(cx);
        cx.notify();
    }

    /// What closing would end: the shells running on a server, the unsaved files, and the agents
    /// working (5.2).
    pub fn work_in_progress(&self, cx: &gpui::App) -> (usize, usize, usize) {
        let terminals = self.terminals().iter().filter(|t| t.read(cx).running_server_id().is_some()).count();
        let unsaved = self.file_editors().filter(|e| e.read(cx).is_dirty()).count();
        (terminals, unsaved, self.agent_panel.read(cx).working())
    }

    fn file_editors(&self) -> impl Iterator<Item = &Entity<FileEditor>> {
        self.all_tabs().filter_map(|t| match &t.item {
            EditorItem::File(editor) => Some(editor),
            _ => None,
        })
    }

    /// The project tab is closing but its work goes on (5.2): the shells keep running and the
    /// unsaved text stays on the server, both picked up when the folder is opened again.
    pub fn detach(&mut self, cx: &mut Context<Self>) {
        let terminals = self.terminals().iter().filter_map(|t| t.read(cx).running_server_id()).collect();
        let buffers = self
            .file_editors()
            .filter_map(|e| {
                let editor = e.read(cx);
                editor.unsaved_text(cx).map(|text| (editor.abs_path().to_path_buf(), text))
            })
            .collect();
        self.backend.keep_for_later(terminals, buffers);
    }

    /// The project tab is closing (not detaching): its terminals end and the server forgets its
    /// unsaved buffers.
    pub fn shut_down(&mut self, cx: &mut Context<Self>) {
        for terminal in self.terminals() {
            terminal.update(cx, |t, _| t.kill());
        }
        // Agents stop; their threads are kept, saved (client-server.md 5.2).
        self.agent_panel.update(cx, |p, cx| p.stop_all(cx));
        for editor in self.file_editors().cloned().collect::<Vec<_>>() {
            editor.update(cx, |e, _| e.discard_unsaved());
        }
    }

    /// Shows `text` in the status bar for a few seconds.
    pub fn show_message(&mut self, text: String, error: bool, cx: &mut Context<Self>) {
        self.message = Some((text, error));
        self._message_task = Some(cx.spawn(async move |this, cx| {
            cx.background_executor().timer(std::time::Duration::from_secs(if error { 8 } else { 3 })).await;
            this.update(cx, |this, cx| {
                this.message = None;
                cx.notify();
            })
            .ok();
        }));
        cx.notify();
    }

    /// This tab's layout, for the saved session.
    /// The settings (fonts, vim mode…) changed: redraw every pane.
    /// Edits from rename and code actions: each file opens in a tab (if it isn't already) and
    /// gets its changes unsaved, as one undo step, for review (spec 11.7).
    fn apply_workspace_edit(&mut self, edit: &serde_json::Value, encoding: scry_core::lsp::Encoding, window: &mut Window, cx: &mut Context<Self>) -> bool {
        let (files, skipped) = crate::lsp::edits_by_file(edit);
        let start = self.active_group();
        let mut changed = 0;
        for (uri, edits) in &files {
            let Some(path) = scry_core::lsp::uri_path(uri) else { continue };
            if !self.backend.is_file(&path) {
                continue;
            }
            let path = self.project_path(&path);
            // A file that isn't open gets a tab of its own.
            if self.file_editor_at(&path).is_none() {
                let pane = self.new_space(window, cx);
                self.open_file_in(pane, path.clone(), false, None, false, window, cx);
            }
            if let Some(editor) = self.file_editor_at(&path)
                && editor.update(cx, |e, cx| e.apply_edits(edits, encoding, window, cx))
            {
                changed += 1;
            }
        }
        // Back to the pane the change started from.
        if self.group_by(start).is_some() {
            self.activate_tab(start, 0, window, cx);
        }
        let mut message = match changed {
            0 => "No changes".to_string(),
            1 => "Changed 1 file (unsaved)".to_string(),
            n => format!("Changed {n} files (unsaved)"),
        };
        if skipped > 0 {
            message.push_str(&format!("; {skipped} file operations (create / rename / delete) not supported"));
        }
        self.show_message(message, skipped > 0, cx);
        changed > 0 || files.is_empty()
    }

    /// New diagnostics for a file: into its tab, if open.
    fn apply_diagnostics(&mut self, uri: &str, cx: &mut Context<Self>) {
        let diagnostics = self.lsp.read(cx).diagnostics(uri).to_vec();
        for editor in self.file_editors().cloned().collect::<Vec<_>>() {
            if scry_core::lsp::file_uri(editor.read(cx).abs_path()) == uri {
                editor.update(cx, |e, cx| e.set_diagnostics(&diagnostics, cx));
            }
        }
        cx.notify();
    }

    pub fn settings_changed(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        // `[[agents]]` may have changed.
        if crate::agent_panel::AGENT_PANEL {
            self.agent_panel.update(cx, |panel, cx| panel.resolve_agents(cx));
        }
        // Server settings may have changed: restart them (open files reconnect).
        self.lsp.update(cx, |m, cx| m.restart_all(cx));
        for editor in self.file_editors().cloned().collect::<Vec<_>>() {
            editor.update(cx, |e, cx| e.settings_changed(window, cx));
        }
        for view in self.groups.iter().map(|g| g.diff_view.clone()).collect::<Vec<_>>() {
            view.update(cx, |v, cx| v.settings_changed(cx));
        }
        self.theme_changed(cx);
    }

    /// Panes are cached views: make each one redraw in the theme just installed.
    pub fn theme_changed(&mut self, cx: &mut Context<Self>) {
        for editor in self.file_editors().cloned().collect::<Vec<_>>() {
            editor.update(cx, |_, cx| cx.notify());
        }
        self.agent_panel.update(cx, |_, cx| cx.notify());
        self.file_list.update(cx, |_, cx| cx.notify());
        for group in &self.groups {
            group.diff_view.update(cx, |_, cx| cx.notify());
        }
        for terminal in self.terminals() {
            terminal.update(cx, |_, cx| cx.notify());
        }
        cx.notify();
    }

    pub fn tab_state(&self, cx: &gpui::App) -> TabState {
        let (agent_thread_ids, active_agent_thread) = self.agent_panel.read(cx).saved_threads();
        TabState {
            host: self.backend.host().map(str::to_string),
            path: self.backend.root().to_path_buf(),
            inline: self.diff_mode == DiffMode::Inline,
            show_files: self.show_files,
            show_agent: self.show_agent,
            files_width: self.files_width,
            show_panel: self.show_panel,
            panel_height: self.panel_height,
            agent_width: self.agent_width,
            tree: self.file_list.read(cx).is_tree(),
            explorer: self.left_view == LeftView::Explorer,
            left_view: Some(self.left_view.key().to_string()),
            search: self.search.read(cx).fields(cx),
            files: Vec::new(),
            active_file: None,
            recent: self.recent_files.clone(),
            groups: None,
            active_group: 0,
            spaces: self
                .spaces
                .iter()
                .map(|space| SpaceState {
                    layout: self.saved_layout(&space.layout, cx),
                    active_pane: space.layout.groups().iter().position(|id| *id == space.active).unwrap_or(0),
                    floating: space
                        .floating
                        .iter()
                        .filter_map(|f| match self.saved_layout(&Layout::Group(f.id), cx) {
                            GroupLayout::Group(pane) if !pane.tabs.is_empty() => Some(FloatState { pane, x: f.x, y: f.y, w: f.w, h: f.h }),
                            _ => None,
                        })
                        .collect(),
                })
                .collect(),
            active_space: self.active_space,
            explorer_root: Some(self.explorer.read(cx).root().to_path_buf()),
            agent_thread_ids,
            active_agent_thread,
            agent_threads: Vec::new(),
        }
    }

    /// A tab's split tree with each pane's kept item (a file or a terminal, not a preview or diff).
    fn saved_layout(&self, layout: &Layout, cx: &gpui::App) -> GroupLayout {
        match layout {
            Layout::Split { axis, children, ratios } => GroupLayout::Split {
                row: *axis == Axis::Row,
                ratios: ratios.clone(),
                children: children.iter().map(|c| self.saved_layout(c, cx)).collect(),
            },
            Layout::Group(id) => {
                let saved = self.group_by(*id).and_then(|g| g.tabs.active_tab()).and_then(|tab| match &tab.item {
                    EditorItem::File(editor) if !tab.preview => Some(SavedTab::File { file: editor.read(cx).path.clone() }),
                    // An agent's command's terminal belongs to its thread, not the layout (14.2).
                    EditorItem::Terminal(terminal) if terminal.read(cx).is_agent_terminal() => None,
                    EditorItem::Terminal(terminal) => Some(SavedTab::Terminal { terminal: terminal.read(cx).running_server_id() }),
                    _ => None,
                });
                GroupLayout::Group(GroupState { active: saved.as_ref().map(|_| 0), tabs: saved.into_iter().collect() })
            }
        }
    }

    /// Restores the saved tabs, then opens the terminals (adopting the server's, spec 12.5).
    pub fn apply_tab_state(&mut self, state: &TabState, window: &mut Window, cx: &mut Context<Self>) {
        self.show_files = state.show_files;
        // A panel set aside stays closed (spec Article 14).
        self.show_agent = state.show_agent && crate::agent_panel::AGENT_PANEL;
        self.files_width = state.files_width.clamp(MIN_FILES, MAX_FILES);
        self.show_panel = state.show_panel;
        self.panel_height = state.panel_height.max(MIN_PANEL);
        self.agent_width = state.agent_width.clamp(MIN_AGENT, MAX_AGENT);
        self.agent_panel.update(cx, |p, cx| p.restore_threads(&state.agent_thread_ids, &state.agent_threads, state.active_agent_thread, window, cx));
        self.set_diff_mode(if state.inline { DiffMode::Inline } else { DiffMode::SideBySide }, cx);
        self.file_list.update(cx, |list, cx| list.set_tree(state.tree, cx));
        let view = match state.left_view.as_deref() {
            Some("search") => LeftView::Search,
            Some("explorer") => LeftView::Explorer,
            Some("source-control") => LeftView::SourceControl,
            _ if state.explorer => LeftView::Explorer,
            _ => LeftView::SourceControl,
        };
        self.set_left_view(view, cx);
        self.search.update(cx, |search, cx| search.restore(&state.search, cx));
        let (spaces, active_space) = state.spaces_or_migrated();
        // Start over; terminals already open stay open, in the saved terminal panes in order, and
        // the rest each in a tab of its own.
        self.restore_pool = self.terminals().into();
        self.groups.clear();
        self.spaces.clear();
        for saved in &spaces {
            let id = self.new_space(window, cx);
            self.restore_layout(&saved.layout, id, window, cx);
            // Floating panes, at their saved places (spec 9.8).
            for float in &saved.floating {
                let pane = self.new_group(window, cx);
                let place = Floating { id: pane, x: float.x, y: float.y, w: float.w, h: float.h }.moved(0., 0.).resized(0., 0.);
                self.space_mut().floating.push(place);
                self.restore_layout(&GroupLayout::Group(float.pane.clone()), pane, window, cx);
            }
            let order = self.space().layout.groups();
            if let Some(&pane) = order.get(saved.active_pane) {
                self.space_mut().active = pane;
            }
        }
        if self.spaces.is_empty() {
            self.new_space(window, cx);
        }
        // Panes whose items are gone, and tabs left with none.
        let target = self.spaces.get(active_space).map(|s| s.active);
        for id in self.pane_order() {
            self.remove_group_if_empty(id, cx);
        }
        self.active_space = target.and_then(|id| self.space_of(id)).unwrap_or(0);
        let shown = self.active_space;
        for terminal in std::mem::take(&mut self.restore_pool) {
            self.place_terminal(terminal, window, cx);
        }
        self.active_space = shown.min(self.spaces.len() - 1);
        if let Some(dir) = state.explorer_root.clone() {
            self.set_explorer_root(dir, cx);
        }
        self.place_terminals(window, cx);
        self.after_tab_change(cx);
        // Restoring isn't a change to animate.
        self.pane_motion = None;
        // Opening the files above reordered the list; the saved order wins (the active file first).
        let backend = self.backend.clone();
        let mut recent: Vec<String> = state.recent.iter().filter(|p| backend.is_file(p)).cloned().collect();
        if let Some(active) = self.active_file_path(cx) {
            recent.retain(|p| *p != active);
            recent.insert(0, active);
        }
        if !recent.is_empty() {
            self.recent_files = recent;
        }
    }

    /// Fills pane `id` (already in the tab on screen) from a saved tree, splitting it as saved.
    fn restore_layout(&mut self, saved: &GroupLayout, id: GroupId, window: &mut Window, cx: &mut Context<Self>) {
        match saved {
            GroupLayout::Group(state) => {
                self.space_mut().active = id;
                let backend = self.backend.clone();
                // One item per pane: the active one of an older group.
                match state.active.and_then(|i| state.tabs.get(i)).or(state.tabs.first()) {
                    Some(SavedTab::File { file }) if backend.is_file(file) => {
                        self.open_file_in(id, file.clone(), false, None, false, window, cx);
                    }
                    Some(SavedTab::Terminal { terminal: Some(server_id) }) if self.unplaced_terminals.contains(server_id) => {
                        let server_id = *server_id;
                        self.unplaced_terminals.retain(|t| *t != server_id);
                        let terminal = cx.new(|cx| TerminalView::attach(self.backend.clone(), server_id, None, cx));
                        self.add_terminal(terminal, window, cx);
                    }
                    Some(SavedTab::Terminal { terminal: saved }) if !self.restore_pool.is_empty() => {
                        let index = self.restore_pool.iter().position(|t| saved.is_some() && t.read(cx).running_server_id() == *saved).unwrap_or(0);
                        if let Some(terminal) = self.restore_pool.remove(index) {
                            self.place_terminal(terminal, window, cx);
                        }
                    }
                    _ => {}
                }
            }
            GroupLayout::Split { row, ratios, children } => {
                let axis = if *row { Axis::Row } else { Axis::Column };
                // Make the panes first (all beside `id`), then fill each.
                let mut ids = vec![id];
                for _ in 1..children.len() {
                    let new = self.new_group(window, cx);
                    let last = *ids.last().unwrap();
                    self.space_mut().layout.split(last, axis, new);
                    ids.push(new);
                }
                if let Some(path) = self.path_of_split(id, axis)
                    && let Some((_, own)) = self.space_mut().layout.split_at_mut(&path)
                    && own.len() == ratios.len()
                {
                    let total: f32 = ratios.iter().sum();
                    *own = ratios.iter().map(|r| r / total.max(f32::EPSILON)).collect();
                }
                for (child, id) in children.iter().zip(ids) {
                    self.restore_layout(child, id, window, cx);
                }
            }
        }
    }

    /// The path of the split along `axis` directly holding group `id`.
    fn path_of_split(&self, id: GroupId, axis: Axis) -> Option<Vec<usize>> {
        fn find(layout: &Layout, id: GroupId, axis: Axis, path: &mut Vec<usize>) -> bool {
            let Layout::Split { axis: own, children, .. } = layout else { return false };
            if *own == axis && children.contains(&Layout::Group(id)) {
                return true;
            }
            for (i, child) in children.iter().enumerate() {
                path.push(i);
                if find(child, id, axis, path) {
                    return true;
                }
                path.pop();
            }
            false
        }
        let mut path = Vec::new();
        find(&self.space().layout, id, axis, &mut path).then_some(path)
    }

    // MARK: Quick Open

    /// The active tab's file, if it's a file tab.
    fn active_file_path(&self, cx: &gpui::App) -> Option<String> {
        match self.active_item() {
            Some(EditorItem::File(editor)) => Some(editor.read(cx).path.clone()),
            _ => None,
        }
    }

    fn active_file_editor(&self) -> Option<Entity<FileEditor>> {
        match self.active_item() {
            Some(EditorItem::File(editor)) => Some(editor.clone()),
            _ => None,
        }
    }

    /// ⌘P: opens Quick Open, or moves to its next row when it's already open (like VS Code).
    pub fn toggle_quick_open(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some((view, _)) = &self.quick_open {
            view.update(cx, |v, cx| v.select_next(cx));
            return;
        }
        let backend = self.backend.clone();
        let view = cx.new(|cx| QuickOpen::new(backend, self.recent_files.clone(), self.quick_open_files.clone(), self.active_file_path(cx), cx));
        cx.subscribe_in(&view, window, Self::on_quick_open_event).detach();
        // Where focus goes back to, taken before the field takes it.
        let restore = window.focused(cx);
        view.update(cx, |v, cx| v.focus(window, cx));
        self.quick_open = Some((view.clone(), restore));
        // Re-list the files in the background: the repository's (gitignored ones left out), or
        // outside git the Explorer's folder's (spec 9.4); as tab paths.
        let (repo, explorer) = (self.repo.clone(), self.explorer_backend(cx));
        let project_root = self.backend.root().to_path_buf();
        let weak_view = view.downgrade();
        self._quick_open_tasks = vec![cx.spawn(async move |this, cx| {
            let (base, files) = match repo {
                Some(repo) => {
                    let files = repo.files().await.map(|entries| entries.into_iter().filter(|e| !e.ignored && !e.is_dir).map(|e| e.path).collect::<Vec<_>>());
                    (repo.root().to_path_buf(), files)
                }
                None => (explorer.root().to_path_buf(), Ok(explorer.walk(WALK_CAP).await)),
            };
            let Ok(files) = files else { return };
            let files: Vec<String> = match base.strip_prefix(&project_root) {
                Ok(prefix) if prefix.as_os_str().is_empty() => files,
                Ok(prefix) => files.into_iter().map(|f| format!("{}/{f}", prefix.to_string_lossy())).collect(),
                Err(_) => files.into_iter().map(|f| base.join(f).to_string_lossy().into_owned()).collect(),
            };
            this.update(cx, |this, _| this.quick_open_files = files.clone()).ok();
            weak_view.update(cx, |v, cx| v.set_files(files, cx)).ok();
        })];
        cx.notify();
    }

    /// Puts the editor back where it was before Quick Open previewed symbols in it.
    fn restore_previewed_view(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some((editor, view)) = self.quick_open_view.take() {
            editor.update(cx, |e, cx| e.restore_view_state(view, window, cx));
        }
    }

    fn close_quick_open(&mut self, restore_focus: bool, window: &mut Window, cx: &mut Context<Self>) {
        if let Some((_, focus)) = self.quick_open.take() {
            self._quick_open_tasks.clear();
            if restore_focus && let Some(focus) = focus {
                window.focus(&focus, cx);
            }
            cx.notify();
        }
    }

    fn on_quick_open_event(&mut self, view: &Entity<QuickOpen>, event: &QuickOpenEvent, window: &mut Window, cx: &mut Context<Self>) {
        match event {
            QuickOpenEvent::Dismiss => {
                self.restore_previewed_view(window, cx);
                self.close_quick_open(true, window, cx);
            }
            QuickOpenEvent::Preview(None) => self.restore_previewed_view(window, cx),
            QuickOpenEvent::Preview(Some(offset)) => {
                let Some(editor) = self.active_file_editor() else { return };
                if self.quick_open_view.is_none()
                    && let Some(view) = editor.read(cx).view_state(cx)
                {
                    self.quick_open_view = Some((editor.clone(), view));
                }
                editor.update(cx, |e, cx| e.go_to_offset(*offset, window, cx));
            }
            QuickOpenEvent::RemoveRecent(path) => self.recent_files.retain(|p| p != path),
            QuickOpenEvent::WantSymbols => {
                let Some(editor) = self.active_file_editor() else { return };
                let task = editor.update(cx, |e, cx| e.document_symbols(cx));
                let view = view.downgrade();
                self._quick_open_tasks.push(cx.spawn(async move |_, cx| {
                    let symbols = task.await.map_err(|e| e.to_string());
                    view.update(cx, |v, cx| v.set_symbols(symbols, cx)).ok();
                }));
            }
            QuickOpenEvent::OpenFile { path, line, column } => {
                self.restore_previewed_view(window, cx);
                self.close_quick_open(false, window, cx);
                self.open_file_tab(path.clone(), false, None, true, window, cx);
                if let (Some(line), Some(editor)) = (line, self.active_file_editor()) {
                    let column = column.unwrap_or(1);
                    editor.update(cx, |e, cx| e.go_to(line - 1, column - 1, window, cx));
                }
            }
            QuickOpenEvent::GoToLine { line, column } => {
                self.restore_previewed_view(window, cx);
                self.close_quick_open(false, window, cx);
                if let Some(editor) = self.active_file_editor() {
                    let column = column.unwrap_or(1);
                    editor.update(cx, |e, cx| {
                        e.go_to(line - 1, column - 1, window, cx);
                        e.focus(window, cx);
                    });
                }
            }
            QuickOpenEvent::GoToSymbol(offset) => {
                // The preview already went there: keep it.
                self.quick_open_view = None;
                self.close_quick_open(false, window, cx);
                if let Some(editor) = self.active_file_editor() {
                    editor.update(cx, |e, cx| {
                        e.go_to_offset(*offset, window, cx);
                        e.focus(window, cx);
                    });
                }
            }
        }
    }

    /// Switches the file list between a flat list and a folder tree.
    pub fn toggle_tree_view(&mut self, cx: &mut Context<Self>) {
        self.file_list.update(cx, |list, cx| {
            let tree = list.is_tree();
            list.set_tree(!tree, cx);
        });
        cx.notify();
    }

    /// ⌘`: into the last-focused terminal (a new one if there's none), or back to the file list
    /// from a terminal (spec 5.3).
    pub fn toggle_terminal_focus(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.terminals().iter().any(|t| t.read(cx).is_focused(window)) {
            self.focus_file_list(window, cx);
            return;
        }
        let terminal = self.last_terminal.as_ref().and_then(|t| t.upgrade()).or_else(|| self.terminals().into_iter().next());
        match terminal.and_then(|t| self.tab_of_terminal(&t)) {
            Some((group, index)) => self.activate_tab(group, index, window, cx),
            None => self.new_tab(window, cx),
        }
    }

    /// Tab: between the left list and the editor area.
    pub fn focus_other_pane(&self, window: &mut Window, cx: &mut Context<Self>) {
        if self.group().diff_view.read(cx).is_focused(window) {
            self.focus_file_list(window, cx);
        } else {
            self.focus_editor_area(window, cx);
        }
    }

    /// Focuses the left pane's list (the Explorer or the Source Control file list).
    pub fn focus_file_list(&self, window: &mut Window, cx: &mut Context<Self>) {
        match self.left_view {
            LeftView::Explorer => self.explorer.update(cx, |v, cx| v.focus(window, cx)),
            LeftView::SourceControl => self.file_list.update(cx, |v, cx| v.focus_list(window, cx)),
            LeftView::Search => self.search.update(cx, |v, cx| v.focus_query(None, window, cx)),
        }
    }

    /// ⇧⌘F: the Search view, its query filled with the active editor's selection (spec 6.8).
    pub fn show_search(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let seed = self.active_file_editor().and_then(|e| e.read(cx).selected_line_text(cx));
        self.set_left_view(LeftView::Search, cx);
        self.show_files = true;
        self.search.update(cx, |v, cx| v.focus_query(seed, window, cx));
        cx.notify();
    }

    /// Runs the Search view's query on the project's files (on the server for a remote one); an
    /// open file with unsaved changes is searched in its editor's text instead.
    fn run_search(&mut self, query: scry_core::search::Query, include: String, exclude: String, cx: &mut Context<Self>) {
        use scry_core::search;
        if query.is_empty() {
            self._search_task = None;
            self.search.update(cx, |v, cx| v.set_result(&query, Ok(search::SearchResult::default()), cx));
            return;
        }
        let unsaved: Vec<(String, String)> = self
            .file_editors()
            .filter(|e| e.read(cx).is_dirty())
            .map(|e| (self.project_path(e.read(cx).abs_path()), e.read(cx).text(cx)))
            .collect();
        let task = self.backend.search(None, query.clone(), include.clone(), exclude.clone(), search::MAX_MATCHES);
        self._search_task = Some(cx.spawn(async move |this, cx| {
            let result = task.await.map(|mut result| {
                if let Ok(re) = query.compile() {
                    for (path, text) in &unsaved {
                        result.files.retain(|f| f.path != *path);
                        if search::path_included(path, &include, &exclude) {
                            let matches = search::matches_in_text(&re, text, search::MAX_MATCHES);
                            if !matches.is_empty() {
                                result.files.push(search::FileMatches { path: path.clone(), matches });
                            }
                        }
                    }
                    result.files.sort_by(|a, b| a.path.cmp(&b.path));
                }
                result
            });
            this.update(cx, |this, cx| this.search.update(cx, |v, cx| v.set_result(&query, result, cx))).ok();
        }));
    }

    /// Replaces Search matches (spec 6.8): Replace All asks first. Open files get the change
    /// unsaved, one undo step each; the others are written to disk. Then it searches again.
    fn replace_search_matches(
        &mut self,
        files: Vec<(String, Vec<std::ops::Range<usize>>)>,
        query: scry_core::search::Query,
        replacement: String,
        confirm: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !confirm {
            self.do_replace_search_matches(files, query, replacement, window, cx);
            return;
        }
        let total: usize = files.iter().map(|(_, ranges)| ranges.len()).sum();
        let plural = |n: usize, word: &str| if n == 1 { format!("1 {word}") } else { format!("{n} {word}s") };
        let title = format!("Replace {} in {} with “{replacement}”?", plural(total, "match"), plural(files.len(), "file"));
        let detail = "Files that aren’t open are saved; open files keep the change unsaved.";
        let answer = window.prompt(gpui::PromptLevel::Warning, &title, Some(detail), &["Replace", "Cancel"], cx);
        cx.spawn_in(window, async move |this, cx| {
            if answer.await == Ok(0) {
                this.update_in(cx, |this, window, cx| this.do_replace_search_matches(files, query, replacement, window, cx)).ok();
            }
        })
        .detach();
    }

    fn do_replace_search_matches(
        &mut self,
        files: Vec<(String, Vec<std::ops::Range<usize>>)>,
        query: scry_core::search::Query,
        replacement: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let (mut replaced, mut changed) = (0, 0);
        let mut writes = Vec::new();
        for (path, ranges) in files {
            if let Some(editor) = self.file_editor_at(&path) {
                let n = editor.update(cx, |e, cx| e.replace_matches(&query, &ranges, &replacement, window, cx));
                replaced += n;
                changed += usize::from(n > 0);
            } else {
                writes.push(self.backend.replace_in_file(self.abs_path(&path), query.clone(), ranges, replacement.clone()));
            }
        }
        cx.spawn(async move |this, cx| {
            let mut errors = Vec::new();
            for write in writes {
                match write.await {
                    Ok(n) => {
                        replaced += n;
                        changed += usize::from(n > 0);
                    }
                    Err(e) => errors.push(e),
                }
            }
            this.update(cx, |this, cx| {
                let plural = |n: usize, word: &str| if n == 1 { format!("1 {word}") } else { format!("{n} {word}s") };
                match errors.first() {
                    Some(error) => this.show_message(format!("Replaced {} in {}; {error}", plural(replaced, "match"), plural(changed, "file")), true, cx),
                    None => this.show_message(format!("Replaced {} in {}", plural(replaced, "match"), plural(changed, "file")), false, cx),
                }
                this.search.update(cx, |v, cx| v.run(cx));
            })
            .ok();
        })
        .detach();
    }

    /// Switches the side pane (its tabs, ⇧⌘E / ⌃⇧G), showing it if hidden, and focuses its list.
    pub fn show_left_view(&mut self, view: LeftView, window: &mut Window, cx: &mut Context<Self>) {
        self.set_left_view(view, cx);
        self.show_files = true;
        self.focus_file_list(window, cx);
        cx.notify();
    }

    fn set_left_view(&mut self, view: LeftView, cx: &mut Context<Self>) {
        if self.left_view != view {
            self.left_view = view;
            if view == LeftView::Explorer {
                self.refresh(cx); // list the files
            }
            cx.notify();
        }
    }


    pub fn focus_filter(&self, window: &mut Window, cx: &mut Context<Self>) {
        self.file_list.update(cx, |list, cx| list.focus_filter(window, cx));
    }

    pub fn set_diff_mode(&mut self, mode: DiffMode, cx: &mut Context<Self>) {
        self.diff_mode = mode;
        for group in &self.groups {
            group.diff_view.update(cx, |view, cx| view.set_mode(mode, cx));
        }
        cx.notify();
    }

    /// ⌘B: shows or hides the left pane. Hiding it while it has focus moves focus to the editor.
    pub fn toggle_files(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let had_focus = self.show_files
            && (self.file_list.read(cx).contains_focus(window, cx) || self.explorer.read(cx).is_focused(window) || self.search.read(cx).contains_focus(window, cx));
        let width = f32::from(window.viewport_size().width);
        if crate::motion::enabled(cx) {
            self.files_motion = Some((self.files_drawn(width), crate::motion::Motion::new(crate::motion::PANE)));
        }
        self.show_files = !self.show_files;
        if had_focus {
            self.focus_editor_area(window, cx);
        }
        cx.notify();
    }

    /// ⌘J: shows or hides the bottom panel (spec 5.2). Hiding it while it has focus moves focus to
    /// the editor.
    pub fn toggle_panel(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let had_focus = self.show_panel && self.problems.read(cx).contains_focus(window, cx);
        self.show_panel = !self.show_panel;
        if had_focus {
            self.focus_editor_area(window, cx);
        }
        cx.notify();
    }

    /// ⇧⌘M, or the status bar's counts: the panel with Problems focused (spec 11.9).
    pub fn show_problems(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.show_panel = true;
        self.problems.update(cx, |p, cx| p.focus_list(window, cx));
        cx.notify();
    }

    /// A diagnostic from Problems: its file at its place; `focus` moves focus there too.
    fn open_problem(&mut self, path: &std::path::Path, line: u32, character: u32, focus: bool, window: &mut Window, cx: &mut Context<Self>) {
        let path = self.project_path(path);
        self.open_file_tab(path.clone(), !focus, None, focus, window, cx);
        if let Some(editor) = self.file_editor_at(&path) {
            editor.update(cx, |e, cx| e.go_to(line as usize, character as usize, window, cx));
        }
    }

    /// F8 / ⇧F8: the next / previous diagnostic in the active file (spec 11.3).
    pub fn go_to_problem(&mut self, forward: bool, window: &mut Window, cx: &mut Context<Self>) {
        let Some(editor) = self.active_file_editor() else { return };
        if !editor.update(cx, |e, cx| e.go_to_diagnostic(forward, 1, window, cx)) {
            self.show_message("No diagnostics in this file".into(), false, cx);
        }
    }

    /// Whether the left pane is on screen in a window `width` wide: shown, and not collapsed
    /// for a narrow window (spec 5.4).
    pub fn files_visible(&self, width: f32) -> bool {
        self.show_files && width - self.files_width - DIVIDER >= MIN_DIFF
    }

    /// The side pane's width, without its line.
    pub fn files_width(&self) -> f32 {
        self.files_width
    }

    /// The side pane's width as drawn now: growing or shrinking after ⌘B (spec 4.9).
    pub fn files_drawn(&self, width: f32) -> f32 {
        let target = if self.files_visible(width) { self.files_width } else { 0.0 };
        side_drawn(self.files_motion.as_ref(), target)
    }

    /// The agent pane's width as drawn now in a window `width` wide (0 when hidden): the title
    /// bar's part above it follows it (spec 4.4).
    pub fn agent_drawn_now(&self, width: f32) -> f32 {
        let files = self.files_drawn(width);
        let files_space = if files > 0.5 { files + DIVIDER } else { 0.0 };
        self.agent_drawn(width, files_space)
    }

    /// Whether a side pane is still growing or shrinking (the title bar follows it).
    pub fn side_motion_running(&self) -> bool {
        [&self.files_motion, &self.agent_motion].iter().any(|m| m.as_ref().is_some_and(|(_, motion)| !motion.done()))
    }

    /// The agent pane's width as drawn now, when the left pane takes `files_space` of `width`.
    fn agent_drawn(&self, width: f32, files_space: f32) -> f32 {
        let fits = width - self.agent_width - files_space - DIVIDER >= MIN_DIFF;
        let target = if self.show_agent && fits { self.agent_width } else { 0.0 };
        side_drawn(self.agent_motion.as_ref(), target)
    }

    /// ⌘L: shows the agent pane with its prompt box focused (spec 14).
    pub fn focus_agent(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.show_agent {
            self.toggle_agent(window, cx);
        }
        let panel = self.agent_panel.clone();
        panel.update(cx, |panel, cx| panel.focus_prompt(window, cx));
        cx.notify();
    }

    /// Opens a file (a project path or an absolute one) in a pane beside the focused one, unless
    /// it's already open (spec 7.2, 14.3).
    pub fn open_beside(&mut self, path: String, window: &mut Window, cx: &mut Context<Self>) {
        if self.pane_with(&format!("file:{path}")).is_none() {
            self.split_empty(Axis::Row, window, cx);
        }
        self.open_file_tab(path, false, None, true, window, cx);
    }

    /// Saves the open editor showing `abs` if it has unsaved edits.
    pub fn save_file_at(&mut self, abs: &Path, cx: &mut Context<Self>) {
        for editor in self.file_editors().cloned().collect::<Vec<_>>() {
            if editor.read(cx).abs_path() == abs && editor.read(cx).is_dirty() {
                let _ = editor.update(cx, |e, cx| e.save(cx));
            }
        }
    }

    /// Open in Pane (spec 14.2): an agent's command's terminal in a pane right of the focused
    /// one, to watch, scroll, type into or stop; its pane is focused if it's already open.
    pub fn open_agent_terminal(&mut self, id: u64, window: &mut Window, cx: &mut Context<Self>) {
        let key = format!("agent-terminal:{id}");
        if let Some(pane) = self.pane_with(&key) {
            self.activate_group(pane, cx);
            self.focus_editor_area(window, cx);
            return;
        }
        let terminal = cx.new(|cx| TerminalView::agent(self.backend.clone(), id, false, cx));
        self.watch_terminal(terminal.clone(), window, cx);
        let pane = self.split_empty(Axis::Row, window, cx);
        if let Some(group) = self.group_by_mut(pane) {
            group.tabs.open(key, false, || EditorItem::Terminal(terminal.clone()));
        }
        self.after_tab_change(cx);
        terminal.update(cx, |t, cx| t.focus(window, cx));
    }

    /// An agent wrote `abs`: open editors showing it look at the disk again.
    pub fn reload_file_at(&mut self, abs: &Path, window: &mut Window, cx: &mut Context<Self>) {
        for editor in self.file_editors().cloned().collect::<Vec<_>>() {
            if editor.read(cx).abs_path() == abs {
                editor.update(cx, |e, cx| e.check_disk(window, cx));
            }
        }
    }

    /// ⌥⌘B: shows or hides the agent pane (ACP, spec Article 14).
    pub fn toggle_agent(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if crate::motion::enabled(cx) {
            let width = f32::from(window.viewport_size().width);
            let files = self.files_drawn(width);
            let files_space = if files > 0.5 { files + DIVIDER } else { 0.0 };
            self.agent_motion = Some((self.agent_drawn(width, files_space), crate::motion::Motion::new(crate::motion::PANE)));
        }
        self.show_agent = !self.show_agent;
        cx.notify();
    }

    // MARK: Resizing by dragging the gaps between cards

    /// A floating pane being moved or resized follows the pointer (spec 9.8). Heard at the window
    /// level: the card takes the mouse, so the elements around it don't see the moves.
    fn float_drag_move(&mut self, event: &MouseMoveEvent, cx: &mut Context<Self>) {
        let Some(drag) = self.float_drag else { return };
        if event.pressed_button != Some(MouseButton::Left) {
            self.float_drag = None;
            return;
        }
        let area = self.float_area.get();
        let (w, h) = (f32::from(area.size.width), f32::from(area.size.height));
        if w > 0. && h > 0. {
            let (dx, dy) = (f32::from(event.position.x - drag.last.x) / w, f32::from(event.position.y - drag.last.y) / h);
            if let Some(float) = self.space_mut().floating.iter_mut().find(|f| f.id == drag.id) {
                *float = match drag.edges {
                    Some(edges) => float.resized_by(edges, dx, dy),
                    None => float.moved(dx, dy),
                };
            }
            self.float_drag = Some(FloatDrag { last: event.position, ..drag });
            cx.notify();
        }
    }

    fn drag(&mut self, event: &MouseMoveEvent, window: &mut Window, cx: &mut Context<Self>) {
        if self.float_drag.is_some() {
            return;
        }
        if let Some(sash) = self.sash_drag.clone() {
            if event.pressed_button != Some(MouseButton::Left) {
                self.sash_drag = None;
                return;
            }
            let bounds = self.split_bounds.borrow().get(&sash.path).copied();
            let axis = self.space_mut().layout.split_at_mut(&sash.path).map(|(axis, _)| *axis);
            if let (Some(b), Some(axis)) = (bounds, axis) {
                let fraction = match axis {
                    Axis::Row => (event.position.x - b.origin.x) / b.size.width,
                    Axis::Column => (event.position.y - b.origin.y) / b.size.height,
                };
                if fraction.is_finite() {
                    self.space_mut().layout.drag_sash(&sash.path, sash.index, fraction);
                    cx.notify();
                }
            }
            return;
        }
        let Some(divider) = self.dragging else { return };
        if event.pressed_button != Some(MouseButton::Left) {
            self.dragging = None;
            return;
        }
        let x = f32::from(event.position.x);
        let width = f32::from(window.viewport_size().width);
        match divider {
            Divider::Panel => {
                // The panel's bottom is the status bar's top.
                let height = f32::from(window.viewport_size().height);
                let bottom = height - STATUS_BAR_HEIGHT;
                let max = (height - MIN_EDITOR_HEIGHT).max(MIN_PANEL);
                self.panel_height = (bottom - f32::from(event.position.y) - DIVIDER).clamp(MIN_PANEL, max);
            }
            Divider::Files => {
                let agent = if self.show_agent { self.agent_width + DIVIDER } else { 0.0 };
                // The side pane is at the window's right edge.
                let max = MAX_FILES.min(width - agent - MIN_DIFF - DIVIDER).max(MIN_FILES);
                self.files_width = (width - x - DIVIDER).clamp(MIN_FILES, max);
            }
            Divider::Agent => {
                let files = if self.show_files { self.files_width + DIVIDER } else { 0.0 };
                let max = MAX_AGENT.min(width - files - MIN_DIFF - DIVIDER).max(MIN_AGENT);
                self.agent_width = (width - files - x - DIVIDER).clamp(MIN_AGENT, max);
            }
        }
        cx.notify();
    }
}

impl Render for Project {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        crate::frame_counter::rendered("Project");
        let theme = Theme::get(cx).clone();
        // Panes settling after a change: draw again next frame until they're done (spec 4.9).
        if self.pane_motion.as_ref().is_some_and(|m| m.motion.done()) {
            self.pane_motion = None;
        }
        if self.pane_motion.is_some() {
            window.request_animation_frame();
        }
        // A terminal that took focus (a click, a key) focuses its pane, and is the one the
        // Explorer follows (12.6).
        let focused = self.terminals().into_iter().find(|t| t.read(cx).is_focused(window));
        if let Some(terminal) = focused.as_ref().filter(|t| self.focus_seen != Some(t.entity_id())) {
            if let Some((group, _)) = self.tab_of_terminal(terminal) {
                self.set_active_pane(group);
            }
            self.terminal_focused(terminal, cx);
        }
        self.focus_seen = focused.map(|t| t.entity_id());

        // Narrow windows: the agent pane collapses first, then the file list (spec 5.4).
        let width = f32::from(window.viewport_size().width);
        // Side panes at their drawn widths, growing or shrinking after ⌘B / ⌥⌘B (spec 4.9): the
        // content keeps its full width, clipped, so it slides in from the window's edge.
        for motion in [&mut self.files_motion, &mut self.agent_motion] {
            if motion.as_ref().is_some_and(|(_, m)| m.done()) {
                *motion = None;
            }
        }
        if self.side_motion_running() {
            window.request_animation_frame();
        }
        let files_drawn = self.files_drawn(width);
        let show_files = files_drawn > 0.5;
        let files_space = if show_files { files_drawn + DIVIDER } else { 0.0 };
        let agent_drawn = self.agent_drawn(width, files_space);
        let show_agent = agent_drawn > 0.5;

        // Flush panes separated by lines (spec 4.3).
        let dragging = self.dragging;
        // The editor area, the agent panel, then the side pane (Explorer / Source Control) at the
        // right edge (spec 6.1).
        // The editor area, with the bottom panel under it (spec 4.3).
        let height = f32::from(window.viewport_size().height);
        let panel_height = self.panel_height.min((height - MIN_EDITOR_HEIGHT).max(MIN_PANEL));
        let editor_column = div()
            .flex()
            .flex_col()
            .flex_1()
            .min_w_0()
            .min_h_0()
            .child(self.render_editor_area(&theme, cx))
            .when(self.show_panel, |d| {
                d.child(hdivider("panel-divider", dragging == Some(Divider::Panel), &theme, cx.listener(|this, _: &MouseDownEvent, _, _| {
                    this.dragging = Some(Divider::Panel)
                })))
                .child(div().flex().flex_col().flex_none().h(px(panel_height)).w_full().overflow_hidden().child(cached(self.problems.clone())))
            });
        let mut cards = div().flex().flex_row().flex_1().min_h_0().child(editor_column);
        if show_agent {
            cards = cards
                .child(divider("agent-divider", dragging == Some(Divider::Agent), &theme, cx.listener(|this, _: &MouseDownEvent, _, _| {
                    this.dragging = Some(Divider::Agent)
                })))
                .child(div().flex_none().h_full().w(px(agent_drawn)).overflow_hidden().child(self.render_agent(&theme, cx)));
        }
        if show_files {
            cards = cards
                .child(divider("files-divider", dragging == Some(Divider::Files), &theme, cx.listener(|this, _: &MouseDownEvent, _, _| {
                    this.dragging = Some(Divider::Files)
                })))
                // It grows and shrinks sliding at the window's edge (4.9).
                .child(div().flex_none().h_full().w(px(files_drawn)).overflow_hidden().child(self.render_files(&theme, cx)));
        }

        // Quick Open floats at the top of the window, centered, over everything.
        let quick_open = self.quick_open.as_ref().map(|(view, _)| {
            gpui::deferred(div().absolute().top(px(4.)).left_0().right_0().flex().justify_center().child(view.clone())).with_priority(1)
        });

        div()
            .relative()
            .flex()
            .flex_col()
            .size_full()
            .bg(theme.window_bg)
            .children(quick_open)
            .on_mouse_move(cx.listener(Self::drag))
            .on_mouse_up(MouseButton::Left, cx.listener(|this, _: &MouseUpEvent, _, cx| {
                this.dragging = None;
                // A pane drag that ended outside every pane.
                if this.float_drag.take().is_some() || this.pane_drop.take().is_some() {
                    cx.notify();
                }
                if this.sash_drag.take().is_some() {
                    cx.notify();
                }
            }))
            .child(cards)
            .child(self.render_status_bar(&theme, cx))
    }
}

impl Project {
    fn render_files(&self, theme: &Theme, cx: &mut Context<Self>) -> impl IntoElement {
        // Its tabs are in the title bar, above it (spec 6.1).
        // The left pane's text is 1 px smaller than the rest of the UI (spec 4.6).
        let card = card(theme).w(px(self.files_width)).flex_none().text_size(px(12.));
        match self.left_view {
            LeftView::Explorer => card
                .child(title_row(theme, "Explorer", vec![icon_button(theme, icons::ELLIPSIS, true)]))
                .child(cached(self.explorer.clone())),
            LeftView::SourceControl => {
                // List / tree toggle: shows the view you'd switch to, like VS Code.
                let tree = self.file_list.read(cx).is_tree();
                let toggle = div()
                    .id("toggle-tree")
                    .child(icon_button(theme, if tree { icons::LIST_FLAT } else { icons::LIST_TREE }, true))
                    .on_click(cx.listener(|this, _, _, cx| this.toggle_tree_view(cx)));
                card.child(title_row(theme, "Source Control", vec![toggle.into_any_element(), icon_button(theme, icons::ELLIPSIS, true)]))
                    .child(cached(self.file_list.clone()))
            }
            LeftView::Search => {
                let refresh = div()
                    .id("search-refresh")
                    .child(icon_button(theme, icons::REFRESH, true))
                    .on_click(cx.listener(|this, _, _, cx| this.search.update(cx, |v, cx| v.run(cx))));
                card.child(title_row(theme, "Search", vec![refresh.into_any_element()])).child(cached(self.search.clone()))
            }
        }
    }

    /// The middle card: the tab on screen's split tree of panes (spec 9.8).
    fn render_editor_area(&self, theme: &Theme, cx: &mut Context<Self>) -> impl IntoElement {
        self.split_bounds.borrow_mut().clear();
        let space = self.space();
        let layout = &space.layout;
        let single = matches!(layout, Layout::Group(_));
        // Full: the zoomed pane alone (spec 9.8); while panes settle, drawn where they are (4.9).
        let splits = match (self.running_motion(), space.zoomed.filter(|id| layout.groups().contains(id))) {
            (Some(motion), _) => self.render_moving(motion, theme, cx),
            (None, Some(id)) => self.render_group(id, true, theme, cx),
            (None, None) => self.render_layout(layout, Vec::new(), single, theme, cx),
        };
        // A newly shown tab's panes slide in from the side of the tab left, fading in (4.9).
        let splits = if crate::motion::enabled(cx) {
            let side = self.tab_enter_side;
            div()
                .relative()
                .flex()
                .flex_col()
                .size_full()
                .min_w_0()
                .min_h_0()
                .child(splits)
                .with_animation(
                    gpui::ElementId::Name(format!("tab-enter-{}", space.id).into()),
                    gpui::Animation::new(crate::motion::TAB).with_easing(crate::motion::ease_out),
                    move |element, t| element.left(px(side * 24. * (1. - t))).opacity(t),
                )
                .into_any_element()
        } else {
            splits
        };
        let area = self.float_area.clone();
        let entity = cx.entity().downgrade();
        let measure = gpui::canvas(
            move |bounds, _, _| area.set(bounds),
            // A float drag follows the pointer wherever it goes, and ends on release.
            move |_, _, window, _| {
                let (moves, ups) = (entity.clone(), entity.clone());
                window.on_mouse_event(move |event: &MouseMoveEvent, phase, _, cx| {
                    if phase == gpui::DispatchPhase::Bubble {
                        moves.update(cx, |this, cx| this.float_drag_move(event, cx)).ok();
                    }
                });
                window.on_mouse_event(move |_: &MouseUpEvent, phase, _, cx| {
                    if phase == gpui::DispatchPhase::Bubble {
                        ups.update(cx, |this, cx| {
                            if this.float_drag.take().is_some() {
                                cx.notify();
                            }
                        })
                        .ok();
                    }
                });
            },
        )
        .absolute()
        .size_full();
        // Floating panes above the splits, at their places as fractions of the area.
        let animate = crate::motion::enabled(cx);
        let floats: Vec<AnyElement> = space
            .floating
            .iter()
            .map(|float| {
                let id = float.id;
                // Resize handles like a window's: each edge, and each corner (two edges).
                const EDGE: f32 = 6.;
                const CORNER: f32 = 14.;
                let handle = |index: usize, edges: Edges, cx: &mut Context<Self>| {
                    let (vertical, horizontal) = (edges.top || edges.bottom, edges.left || edges.right);
                    div()
                        .id(("float-resize", id as usize * 8 + index))
                        .absolute()
                        .map(|d| match (vertical, horizontal) {
                            (true, true) => d.size(px(CORNER)),
                            (true, false) => d.h(px(EDGE)).left(px(CORNER)).right(px(CORNER)),
                            _ => d.w(px(EDGE)).top(px(CORNER)).bottom(px(CORNER)),
                        })
                        .when(edges.top, |d| d.top_0())
                        .when(edges.bottom, |d| d.bottom_0())
                        .when(edges.left, |d| d.left_0())
                        .when(edges.right, |d| d.right_0())
                        .map(|d| match (edges.left, edges.top, edges.right, edges.bottom) {
                            (true, true, _, _) | (_, _, true, true) => d.cursor_nwse_resize(),
                            (_, true, true, _) | (true, _, _, true) => d.cursor_nesw_resize(),
                            _ if vertical => d.cursor_ns_resize(),
                            _ => d.cursor_ew_resize(),
                        })
                        .on_mouse_down(MouseButton::Left, cx.listener(move |this, event: &MouseDownEvent, _, cx| {
                            cx.stop_propagation();
                            this.set_active_pane(id);
                            this.float_drag = Some(FloatDrag { id, edges: Some(edges), last: event.position });
                            cx.notify();
                        }))
                        .into_any_element()
                };
                let e = |left, top, right, bottom| Edges { left, top, right, bottom };
                let handles = [
                    e(true, false, false, false),
                    e(false, false, true, false),
                    e(false, true, false, false),
                    e(false, false, false, true),
                    e(true, true, false, false),
                    e(false, true, true, false),
                    e(true, false, false, true),
                    e(false, false, true, true),
                ]
                .into_iter()
                .enumerate()
                .map(|(index, edges)| handle(index, edges, cx))
                .collect::<Vec<_>>();
                div()
                    .absolute()
                    .left(gpui::relative(float.x))
                    .top(gpui::relative(float.y))
                    .w(gpui::relative(float.w))
                    .h(gpui::relative(float.h))
                    .flex()
                    .flex_col()
                    .rounded(px(8.))
                    .overflow_hidden()
                    .border_1()
                    .border_color(theme.card_border)
                    .shadow_lg()
                    .bg(theme.editor)
                    // The card takes the mouse: the panes beneath never see it (spec 9.8).
                    .occlude()
                    .child(self.render_group(id, false, theme, cx))
                    .children(handles)
                    // Floated: the card fades in, growing from 96 % about its centre (spec 4.9).
                    .map(|card| {
                        if !animate {
                            return card.into_any_element();
                        }
                        let (x, y, w, h) = (float.x, float.y, float.w, float.h);
                        card.with_animation(
                            gpui::ElementId::Name(format!("float-in-{id}").into()),
                            gpui::Animation::new(crate::motion::PANE).with_easing(crate::motion::ease_out),
                            move |card, t| {
                                let k = 0.96 + 0.04 * t;
                                card.left(gpui::relative(x + w * (1. - k) / 2.))
                                    .top(gpui::relative(y + h * (1. - k) / 2.))
                                    .w(gpui::relative(w * k))
                                    .h(gpui::relative(h * k))
                                    .opacity(t)
                            },
                        )
                        .into_any_element()
                    })
            })
            .collect();
        card(theme).bg(theme.editor).flex_1().min_w_0().relative().child(measure).child(splits).children(floats)
    }

    /// The tab's panes while they settle (spec 4.9): each at its moving rectangle, its content at
    /// its final size (clipped while it's bigger than the rectangle, so a terminal resizes once);
    /// a new pane fading in, a closed pane's ghost shrinking away.
    fn render_moving(&self, m: &PaneMotion, theme: &Theme, cx: &mut Context<Self>) -> AnyElement {
        use crate::editor_groups::Rect;
        use crate::motion::{collapsed, lerp_rect};
        let t = m.motion.progress();
        let area = self.float_area.get();
        let (area_w, area_h) = (f32::from(area.size.width), f32::from(area.size.height));
        let targets = self.target_rects();
        let single = targets.len() == 1;
        // Sashes take 5 px between panes: half on each side of an inner edge.
        const GAP: f32 = 2.5;
        let placed = |r: Rect| {
            div()
                .absolute()
                .left(gpui::relative(r.x))
                .top(gpui::relative(r.y))
                .w(gpui::relative(r.w))
                .h(gpui::relative(r.h))
                .overflow_hidden()
                .when(r.x > 0.001, |d| d.pl(px(GAP)))
                .when(r.x + r.w < 0.999, |d| d.pr(px(GAP)))
                .when(r.y > 0.001, |d| d.pt(px(GAP)))
                .when(r.y + r.h < 0.999, |d| d.pb(px(GAP)))
        };
        let mut frame = div().relative().size_full();
        for (id, rect) in self.moving_rects(m) {
            let to = targets.iter().find(|(pane, _)| *pane == id).map(|(_, r)| *r).unwrap_or(rect);
            let inset = |start: f32, len: f32| (if start > 0.001 { GAP } else { 0. }) + (if start + len < 0.999 { GAP } else { 0. });
            let (w, h) = ((to.w * area_w - inset(to.x, to.w)).max(0.), (to.h * area_h - inset(to.y, to.h)).max(0.));
            let fade = if m.appear.is_some_and(|(pane, _)| pane == id) { t } else { 1. };
            let content = div().flex().flex_col().flex_none().w(px(w)).h(px(h)).opacity(fade).child(self.render_group(id, single, theme, cx));
            frame = frame.child(placed(rect).child(content));
        }
        if let Some((rect, axis)) = m.vanish {
            let ghost = div().size_full().bg(theme.editor).border_1().border_color(theme.card_border).opacity(1. - t);
            frame = frame.child(placed(lerp_rect(rect, collapsed(rect, axis, true), t)).child(ghost));
        }
        frame.into_any_element()
    }

    fn render_layout(&self, layout: &Layout, path: Vec<usize>, single: bool, theme: &Theme, cx: &mut Context<Self>) -> AnyElement {
        let (axis, children, ratios) = match layout {
            Layout::Group(id) => return self.render_group(*id, single, theme, cx),
            Layout::Split { axis, children, ratios } => (*axis, children, ratios),
        };
        let bounds = self.split_bounds.clone();
        let key = path.clone();
        let mut container = div()
            .relative()
            .flex()
            .flex_1()
            .size_full()
            .min_w_0()
            .min_h_0()
            .when(axis == Axis::Column, |d| d.flex_col())
            .child(
                gpui::canvas(move |b, _, _| { bounds.borrow_mut().insert(key.clone(), b); }, |_, _, _, _| {})
                    .absolute()
                    .size_full(),
            );
        let dragging = self.sash_drag.as_ref().is_some_and(|d| d.path == path);
        for (index, (child, ratio)) in children.iter().zip(ratios).enumerate() {
            if index > 0 {
                container = container.child(self.render_sash(&path, index - 1, axis, dragging && self.sash_drag.as_ref().is_some_and(|d| d.index == index - 1), theme, cx));
            }
            let mut child_path = path.clone();
            child_path.push(index);
            let cell = div()
                .flex()
                .flex_col()
                .min_w_0()
                .min_h_0()
                // Shares of what's left after the sashes.
                .flex_basis(px(0.))
                .flex_grow(*ratio)
                .flex_shrink(1.)
                .map(|d| if axis == Axis::Row { d.h_full() } else { d.w_full() })
                .child(self.render_layout(child, child_path, false, theme, cx));
            container = container.child(cell);
        }
        container.into_any_element()
    }

    /// A sash between two panes: drag to resize, double-click to even out (spec 9.8).
    fn render_sash(&self, path: &[usize], index: usize, axis: Axis, dragging: bool, theme: &Theme, cx: &mut Context<Self>) -> AnyElement {
        let id = format!("sash-{path:?}-{index}");
        let line = div().bg(theme.card_border).when(dragging, |d| d.bg(theme.focus_border)).group_hover(id.clone(), |s| s.bg(theme.focus_border));
        let (down_path, click_path) = (path.to_vec(), path.to_vec());
        div()
            .id(gpui::SharedString::from(id.clone()))
            .group(id)
            .flex()
            .flex_none()
            .justify_center()
            .items_center()
            .map(|d| match axis {
                Axis::Row => d.w(px(SASH)).h_full().cursor_col_resize().child(line.w(px(1.)).h_full()),
                Axis::Column => d.h(px(SASH)).w_full().flex_col().cursor_row_resize().child(line.h(px(1.)).w_full()),
            })
            .on_mouse_down(MouseButton::Left, cx.listener(move |this, _: &MouseDownEvent, _, cx| {
                this.sash_drag = Some(SashDrag { path: down_path.clone(), index });
                cx.stop_propagation();
                cx.notify();
            }))
            .on_click(cx.listener(move |this, event: &gpui::ClickEvent, _, cx| {
                if event.click_count() == 2 {
                    this.space_mut().layout.even_out(&click_path);
                    cx.notify();
                }
            }))
            .into_any_element()
    }

    /// One pane: its header, then its item (spec 9.8).
    fn render_group(&self, id: GroupId, single: bool, theme: &Theme, cx: &mut Context<Self>) -> AnyElement {
        let Some(group) = self.group_by(id) else { return div().into_any_element() };
        let activate = cx.listener(move |this, _: &MouseDownEvent, _, cx| this.activate_group(id, cx));
        let zone = self.pane_drop.filter(|(pane, _)| *pane == id).map(|(_, zone)| zone);
        // A pane dragged over this one shows where it would land (spec 9.8).
        let overlay = zone.map(|zone| {
            let tint = div().absolute().bg(gpui::Hsla::from(theme.focus_border).opacity(0.25)).border_1().border_color(theme.focus_border);
            match zone {
                DropZone::Center => tint.inset_0(),
                DropZone::Left => tint.top_0().bottom_0().left_0().w_1_2(),
                DropZone::Right => tint.top_0().bottom_0().right_0().w_1_2(),
                DropZone::Top => tint.left_0().right_0().top_0().h_1_2(),
                DropZone::Bottom => tint.left_0().right_0().bottom_0().h_1_2(),
            }
        });
        let frame = div()
            .id(("pane", id as usize))
            .relative()
            .flex()
            .flex_col()
            .size_full()
            .min_w_0()
            .min_h_0()
            .on_any_mouse_down(activate)
            .on_drag_move(cx.listener(move |this, event: &gpui::DragMoveEvent<DraggedPane>, _, cx| this.pane_drag_over(id, event, cx)))
            .on_drop(cx.listener(move |this, dragged: &DraggedPane, window, cx| {
                if let Some((_, zone)) = this.pane_drop.take().filter(|(pane, _)| *pane == id) {
                    this.move_pane(dragged.id, id, zone, cx);
                    this.focus_editor_area(window, cx);
                }
            }));
        let content = match group.item() {
            None => return frame.child(self.render_empty_group(theme)).children(overlay).into_any_element(),
            // Not cached: the editor's popups (completion, hover, code actions) are placed from the
            // caret's position in the current frame, which a cached view would reuse stale.
            Some(EditorItem::File(editor)) => div().flex().flex_col().flex_1().min_h_0().min_w_0().child(editor.clone()).into_any_element(),
            Some(EditorItem::Terminal(terminal)) => cached(terminal.clone()).into_any_element(),
            Some(EditorItem::Diff(_) | EditorItem::Commit { .. }) => cached(group.diff_view.clone()).into_any_element(),
        };
        frame.child(self.render_pane_header(group, single, theme, cx)).child(content).children(overlay).into_any_element()
    }

    /// An empty pane (the project's last one, its item closed).
    fn render_empty_group(&self, theme: &Theme) -> impl IntoElement {
        let hint = |label: &'static str, keys: &'static str| {
            div().flex().gap_3().child(div().w(px(120.)).flex().justify_end().child(label)).child(div().text_color(theme.foreground).child(keys))
        };
        div()
            .flex()
            .flex_col()
            .flex_1()
            .items_center()
            .justify_center()
            .gap_2()
            .text_size(px(13.))
            .text_color(theme.description)
            .child(hint("New Terminal", "⌘T"))
            .child(hint("Go to File", "⌘P"))
    }

    /// A pane's slim header (spec 9.8): icon and title on the left, the item's actions, split and
    /// close on the right. The focused pane's title is bright when there are several.
    fn render_pane_header(&self, group: &Group, single: bool, theme: &Theme, cx: &mut Context<Self>) -> AnyElement {
        let id = group.id;
        let Some(tab) = group.tabs.active_tab() else { return div().into_any_element() };
        let focused = single || id == self.active_group();
        let fg: gpui::Hsla = if focused { theme.tab_active_fg.into() } else { theme.tab_inactive_fg.into() };
        let (title, glyph) = self.item_title(&tab.item, cx);
        let folder = self.item_subtitle(&tab.item, cx);
        let (title_color, dirty) = match &tab.item {
            EditorItem::File(editor) => (None, editor.read(cx).is_dirty()),
            EditorItem::Diff(change) | EditorItem::Commit { change, .. } => (Some(status_color(theme, change.status)), false),
            EditorItem::Terminal(_) => (None, false),
        };
        let deleted = matches!(&tab.item, EditorItem::File(editor) if editor.read(cx).deleted);
        let header_group: gpui::SharedString = format!("pane-header-{id}").into();
        let floating = self.is_floating(id);
        let zoomed = self.space().zoomed == Some(id);
        let mut actions = div().flex().flex_none().items_center().gap_0p5();
        match &tab.item {
            EditorItem::Diff(_) | EditorItem::Commit { .. } => {
                let position = group.diff_view.read(cx).change_position();
                let (previous, next) = (group.diff_view.clone(), group.diff_view.clone());
                actions = actions
                    .when_some(position, |d, (current, total)| d.child(div().pr_1().text_color(theme.description).child(format!("{current} of {total}"))))
                    .child(
                        self.header_button(id, "previous-change", icons::CHEVRON_LEFT, position.is_some(), false, theme, cx)
                            .on_click(move |_, _, cx| previous.update(cx, |v, cx| v.previous_change(cx))),
                    )
                    .child(
                        self.header_button(id, "next-change", icons::CHEVRON_RIGHT, position.is_some(), false, theme, cx)
                            .on_click(move |_, _, cx| next.update(cx, |v, cx| v.next_change(cx))),
                    );
            }
            EditorItem::File(editor) => actions = actions.children(self.editor_tab_actions(id, editor, theme, cx)),
            EditorItem::Terminal(_) => {}
        }
        for (name, glyph, axis) in [("split-right", icons::SPLIT_HORIZONTAL, Axis::Row), ("split-down", icons::SPLIT_VERTICAL, Axis::Column)] {
            actions = actions.child(self.header_button(id, name, glyph, true, false, theme, cx).on_click(cx.listener(move |this, _, window, cx| {
                this.activate_group(id, cx);
                this.split(axis, window, cx);
            })));
        }
        // Floating, then full (not for a floating pane) (spec 9.8).
        actions = actions.child(
            self.header_button(id, "float-pane", icons::MULTIPLE_WINDOWS, true, floating, theme, cx)
                .on_click(cx.listener(move |this, _, window, cx| this.toggle_float(id, window, cx))),
        );
        if !floating {
            actions = actions.child(
                self.header_button(id, "zoom-pane", if zoomed { icons::SCREEN_NORMAL } else { icons::SCREEN_FULL }, true, false, theme, cx)
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.set_active_pane(id);
                        this.toggle_zoom(id, cx);
                    })),
            );
        }

        // Close; a dot stands in for it while a file has unsaved changes (× on hover).
        let close_hovered = self.hovered_button == Some((id, "close-pane"));
        let close = div()
            .id(("close-pane", id as usize))
            .flex()
            .flex_none()
            .items_center()
            .justify_center()
            .size(px(HEADER_BUTTON))
            .rounded(px(4.))
            .when(close_hovered, |d| d.bg(theme.button_hover_bg))
            .map(|d| {
                if dirty && !close_hovered {
                    d.child(icon(icons::CIRCLE_FILLED, 9.).text_color(fg))
                } else {
                    d.child(icon(icons::CLOSE, HEADER_ICON).text_color(if dirty { fg } else { theme.description.into() }))
                }
            })
            .on_hover(self.hover_listener(id, "close-pane", cx))
            .on_click(cx.listener(move |this, _, window, cx| {
                cx.stop_propagation();
                this.close_tab(id, 0, window, cx);
            }));

        let dragged = DraggedPane { id, title: title.clone(), glyph };
        div()
            .id(("pane-header", id as usize))
            // Drag by the header: a split pane onto another place, a floating one around the tab
            // (spec 9.8).
            .map(|d| {
                if floating {
                    d.on_mouse_down(MouseButton::Left, cx.listener(move |this, event: &MouseDownEvent, _, cx| {
                        this.set_active_pane(id);
                        this.float_drag = Some(FloatDrag { id, edges: None, last: event.position });
                        cx.notify();
                    }))
                } else {
                    d.on_drag(dragged, |pane, _, _, cx| cx.new(|_| DragPill { title: pane.title.clone(), glyph: pane.glyph }))
                }
            })
            .group(header_group.clone())
            .flex()
            .flex_none()
            .items_center()
            .gap_1p5()
            .h(px(PANE_HEADER_HEIGHT))
            .pl(px(10.))
            .pr_1()
            // Part of the pane: its colour, no line under it; the focused pane's title is bright
            // (9.8).
            .bg(theme.editor)
            .text_size(px(12.))
            .text_color(fg)
            // A terminal's plain prompt glyph; a file's or diff's own icon.
            .map(|d| match &tab.item {
                EditorItem::Terminal(_) => d.child(icon(icons::TERMINAL, 14.).text_color(fg)),
                _ => d.child(crate::process_icons::render(self.item_icon(&tab.item, cx), 14., fg)),
            })
            .child(
                div()
                    .min_w_0()
                    .flex_shrink_1()
                    .truncate()
                    .when_some(title_color, |d, c| d.text_color(c))
                    .when(tab.preview, |d| d.italic())
                    .when(deleted, |d| d.line_through())
                    .child(title),
            )
            .when_some(folder, |d, folder| d.child(div().min_w_0().flex_shrink_1().truncate().text_color(theme.description).child(folder)))
            .child(div().flex_1())
            // Faint until the header is hovered (or a file has unsaved changes, its dot).
            .child(
                div()
                    .flex()
                    .flex_none()
                    .items_center()
                    .gap_0p5()
                    .when(!dirty && !floating, |d| d.opacity(0.45).group_hover(header_group, |s| s.opacity(1.)))
                    .child(actions)
                    .child(close),
            )
            // Double-clicking a preview's header keeps it (spec 9.1).
            .on_click(cx.listener(move |this, event: &gpui::ClickEvent, _, cx| {
                if event.click_count() == 2
                    && let Some(group) = this.group_by_mut(id)
                {
                    group.tabs.pin(0);
                    cx.notify();
                }
            }))
            .into_any_element()
    }

    /// A round pane header button (spec 9.8), lit while `active` or hovered. Its hover is project
    /// state, not a hover style, so it answers without redrawing the whole window.
    #[allow(clippy::too_many_arguments)]
    fn header_button(&self, pane: GroupId, name: &'static str, glyph: &'static str, enabled: bool, active: bool, theme: &Theme, cx: &mut Context<Self>) -> gpui::Stateful<Div> {
        let lit = active || (enabled && self.hovered_button == Some((pane, name)));
        div()
            .id((name, pane as usize))
            .flex()
            .flex_none()
            .items_center()
            .justify_center()
            .size(px(HEADER_BUTTON))
            .rounded(px(4.))
            .when(lit, |d| d.bg(theme.button_hover_bg))
            .child(icon(glyph, HEADER_ICON).text_color(if enabled { theme.description } else { theme.disabled }))
            .on_hover(self.hover_listener(pane, name, cx))
    }

    /// Keeps `hovered_button` in step with the pointer.
    fn hover_listener(&self, pane: GroupId, name: &'static str, cx: &mut Context<Self>) -> impl Fn(&bool, &mut Window, &mut gpui::App) + 'static {
        cx.listener(move |this, hovered: &bool, _, cx| {
            let now = if *hovered { Some((pane, name)) } else { this.hovered_button.filter(|b| *b != (pane, name)) };
            if now != this.hovered_button {
                this.hovered_button = now;
                cx.notify();
            }
        })
    }

    /// Buttons for a file's type in its pane header (like VS Code's editor actions): Markdown gets
    /// "Open Preview to the Side" (⌘K V).
    fn editor_tab_actions(&self, pane: GroupId, editor: &Entity<FileEditor>, theme: &Theme, cx: &mut Context<Self>) -> Option<AnyElement> {
        if !editor.read(cx).is_markdown() {
            return None;
        }
        use crate::file_editor::Preview;
        let preview = editor.read(cx).preview();
        // "Open Preview" (in place; while showing, "go to file" goes back) and "Open Preview to
        // the Side". Each toggles its mode and is highlighted while showing.
        let mut button = |name: &'static str, glyph: &'static str, mode: Preview| {
            let editor = editor.clone();
            self.header_button(pane, name, glyph, true, preview == mode, theme, cx)
                .on_click(move |_, window, cx| editor.update(cx, |e, cx| e.toggle_preview(mode, window, cx)))
        };
        let in_place = button("open-preview", if preview == Preview::Only { icons::GO_TO_FILE } else { icons::PREVIEW }, Preview::Only);
        let side = button("open-preview-to-side", icons::OPEN_PREVIEW, Preview::Side);
        Some(div().flex().flex_none().items_center().gap_0p5().child(in_place).child(side).into_any_element())
    }

    /// The right card: the agent panel, for agents over ACP (spec Article 14, Planned).
    fn render_agent(&self, theme: &Theme, _cx: &mut Context<Self>) -> impl IntoElement {
        card(theme).w(px(self.agent_width)).flex_none().child(self.agent_panel.clone())
    }

    fn render_status_bar(&self, theme: &Theme, cx: &mut Context<Self>) -> impl IntoElement {
        // An extension's badge and command line (vim's mode) come from the active tab.
        let status = match self.active_item() {
            Some(EditorItem::File(editor)) => editor.read(cx).ext_status().cloned(),
            Some(EditorItem::Terminal(_)) => None,
            _ => self.group().diff_view.read(cx).ext_status().cloned(),
        };
        let command_line = status.as_ref().and_then(|s| s.line.clone());
        let code_font = Fonts::get(cx).code_font();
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
            .px(px(12.))
            .border_t_1()
            .border_color(theme.card_border)
            .gap_3()
            .text_size(px(12.))
            .text_color(theme.description)
            .when_some(status, |d, status| {
                use crate::extensions::StatusColor;
                let color = match status.color {
                    StatusColor::Visual => theme.mode_visual,
                    StatusColor::Search => theme.mode_search,
                    StatusColor::Command => theme.mode_command,
                    StatusColor::Normal => theme.mode_normal,
                };
                let label = status.label;
                d.child(
                    div()
                        .px_2()
                        .rounded_full()
                        .bg(color)
                        .text_color(theme.on_accent)
                        .font_weight(FontWeight::BOLD)
                        .text_size(px(11.))
                        .child(label),
                )
            })
            // While typing `:` or `/`, the status bar becomes the command line (in the code font).
            .when_some(command_line.clone(), |d, line| {
                d.child(
                    div()
                        .flex()
                        .items_center()
                        .font(code_font.clone())
                        .text_color(theme.foreground)
                        .child(line)
                        .child(div().w(px(7.)).h(px(14.)).bg(theme.cursor)),
                )
            })
            // Outside a repository there's no branch or counts (spec 6).
            .when(self.repo.is_some(), |d| {
                d.child(div().flex().items_center().gap_1().child(icon(branch_icon, 14.).text_color(theme.description)).child(branch))
                    .child(
                        div()
                            .flex()
                            .gap_2()
                            .child(count("M", counts.modified, theme.git_modified))
                            .child(count("A", counts.added, theme.git_added))
                            .child(count("D", counts.deleted, theme.git_deleted))
                            .when(counts.conflicted > 0, |d| d.child(count("!", counts.conflicted, theme.git_conflict))),
                    )
            })
            .child(div().flex_1())
            .when_some(self.message.clone(), |d, (text, error)| {
                d.child(div().truncate().text_color(if error { theme.git_deleted } else { theme.foreground }).child(text))
            })
            .map(|d| match self.active_item() {
                // A file tab: its path and the cursor, VS Code's `Ln, Col`.
                Some(EditorItem::File(editor)) => {
                    let editor = editor.read(cx);
                    // "3 of 12" while finding (spec 4.8, 9.9), else `Ln, Col`.
                    let cursor = editor.find_label(cx).or_else(|| editor.cursor(cx).map(|(line, column)| format!("Ln {line}, Col {column}"))).unwrap_or_default();
                    let lsp = self.lsp.read(cx);
                    let server = lsp.status(&scry_core::lsp::file_uri(editor.abs_path()));
                    let (errors, warnings) = lsp.counts();
                    d.when(errors + warnings > 0, |d| {
                        // Clicking the counts opens Problems (spec 4.8, 11.9).
                        d.child(
                            div()
                                .id("problem-counts")
                                .flex()
                                .gap_1()
                                .px_1()
                                .rounded_sm()
                                .cursor_pointer()
                                .hover(|s| s.bg(theme.button_hover_bg))
                                .child(div().text_color(if errors > 0 { theme.diagnostic_error } else { theme.description }).child(format!("⊗ {errors}")))
                                .child(div().text_color(if warnings > 0 { theme.diagnostic_warning } else { theme.description }).child(format!("⚠ {warnings}")))
                                .on_click(cx.listener(|this, _, window, cx| this.show_problems(window, cx))),
                        )
                    })
                    .child(editor.path.clone())
                    .child(cursor)
                    .when_some(server, |d, server| d.child(div().text_color(theme.description).child(server)))
                }
                Some(EditorItem::Terminal(terminal)) => d.child(terminal.read(cx).cwd().map(tilde).unwrap_or_default()),
                _ => d.child(self.group().selected.as_ref().map(|c| c.path.clone()).unwrap_or_else(|| "No file".into())),
            })
            .when(matches!(self.active_item(), Some(EditorItem::Diff(_) | EditorItem::Commit { .. })), |d| d.child(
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
            ))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_1()
                    .map(|d| match (&self.watch_state, self.backend.link_state()) {
                        (_, Some(crate::link::LinkState::Reconnecting { attempt, error })) => d
                            .text_color(theme.git_deleted)
                            .child(icon(icons::CIRCLE_FILLED, 8.).text_color(theme.git_deleted))
                            .child(format!("Reconnecting to {}… (attempt {attempt}: {})", self.host_label(), short(&error))),
                        (_, Some(crate::link::LinkState::Stopped)) => d
                            .text_color(theme.git_deleted)
                            .child(icon(icons::CIRCLE_FILLED, 8.).text_color(theme.git_deleted))
                            .child("Server stopped"),
                        // Nothing while all is well (spec 4.8).
                        (WatchState::Live | WatchState::Starting, _) => d,
                        (WatchState::Error(message), _) => d
                            .text_color(theme.git_deleted)
                            .child(icon(icons::CIRCLE_FILLED, 8.).text_color(theme.git_deleted))
                            .child(format!("Not watching: {message}")),
                    }),
            )
    }
}

/// A side pane's drawn width: from where it was towards `target` while its motion runs.
fn side_drawn(motion: Option<&(f32, crate::motion::Motion)>, target: f32) -> f32 {
    match motion {
        Some((from, motion)) if !motion.done() => crate::motion::lerp(*from, target, motion.progress()),
        _ => target,
    }
}

/// A flat pane (spec 4.3); the lines between panes are `divider`s.
fn card(theme: &Theme) -> Div {
    div()
        .flex()
        .flex_col()
        .h_full()
        .overflow_hidden()
        .bg(theme.card_bg)
}

/// "Source Control ⋯": bold title on the left, actions on the right.
fn title_row(theme: &Theme, title: impl Into<gpui::SharedString>, actions: Vec<AnyElement>) -> Div {
    div()
        .flex()
        .flex_none()
        .items_center()
        .h(px(TITLE_ROW_HEIGHT))
        .pl_3()
        .pr_1p5()
        .text_size(px(11.))
        .font_weight(FontWeight::SEMIBOLD)
        .text_color(theme.side_bar_title)
        .child(div().truncate().child(title.into()))
        .child(div().flex_1())
        .children(actions)
}

/// A pane header button's size: clear of the 24 px header's edges (spec 9.8).
const HEADER_BUTTON: f32 = 20.0;
/// Its icon: Codicons' own 16 px grid, so their lines stay sharp on 1x screens.
const HEADER_ICON: f32 = 16.0;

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

/// The 1 px line between two panes (spec 4.3). Dragging it resizes them (5.4): a 5 px grab area
/// centred on it, deferred so it's hit-tested above the panes on either side, shows the focus
/// colour on hover and while dragging, like an editor group's sash (9.8).
fn divider(
    id: &'static str,
    dragging: bool,
    theme: &Theme,
    on_down: impl Fn(&MouseDownEvent, &mut Window, &mut gpui::App) + 'static,
) -> impl IntoElement {
    let highlight = div()
        .w(px(1.))
        .h_full()
        .when(dragging, |d| d.bg(theme.focus_border))
        .group_hover(id, |s| s.bg(theme.focus_border));
    let grab = div()
        .id(id)
        .group(id)
        .absolute()
        .top_0()
        .bottom_0()
        .left(px(-(SASH - DIVIDER) / 2.))
        .w(px(SASH))
        .flex()
        .justify_center()
        .cursor_col_resize()
        .child(highlight)
        .on_mouse_down(MouseButton::Left, on_down);
    div().relative().flex_none().w(px(DIVIDER)).h_full().bg(theme.card_border).child(gpui::deferred(grab))
}

/// The line above the bottom panel (spec 4.3), its grab area resizing it (5.4).
fn hdivider(
    id: &'static str,
    dragging: bool,
    theme: &Theme,
    on_down: impl Fn(&MouseDownEvent, &mut Window, &mut gpui::App) + 'static,
) -> impl IntoElement {
    let highlight = div()
        .h(px(1.))
        .w_full()
        .when(dragging, |d| d.bg(theme.focus_border))
        .group_hover(id, |s| s.bg(theme.focus_border));
    let grab = div()
        .id(id)
        .group(id)
        .absolute()
        .left_0()
        .right_0()
        .top(px(-(SASH - DIVIDER) / 2.))
        .h(px(SASH))
        .flex()
        .flex_col()
        .justify_center()
        .cursor_row_resize()
        .child(highlight)
        .on_mouse_down(MouseButton::Left, on_down);
    div().relative().flex_none().h(px(DIVIDER)).w_full().bg(theme.card_border).child(gpui::deferred(grab))
}

/// A child view that GPUI redraws only when it notifies (its previous layout and paint are reused
/// otherwise), so terminal output or a status refresh doesn't redraw the diff, and vice versa.
fn cached<V: Render>(view: Entity<V>) -> impl IntoElement {
    gpui::AnyView::from(view).cached(gpui::StyleRefinement::default().flex().flex_col().flex_1().min_h_0().min_w_0())
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui::{TestAppContext, VisualTestContext};
    use std::path::PathBuf;

    fn project(cx: &mut TestAppContext, name: &str) -> (Entity<Project>, VisualTestContext, PathBuf) {
        cx.executor().allow_parking();
        let dir = std::env::temp_dir().join(format!("scry-project-{name}-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        std::process::Command::new("git").args(["init", "--quiet"]).current_dir(&dir).status().unwrap();
        cx.update(|cx| {
            gpui_kit::init(cx);
            cx.set_global(crate::settings::Settings::defaults());
            crate::theme::Theme::dark_2026().install(cx);
            crate::actions::bind_keys(cx);
        });
        let backend = cx.update(|cx| Backend::open(&crate::hosts::Location { host: None, path: dir.clone() }, cx)).unwrap();
        let window = cx.add_window(|window, cx| {
            let mut project = Project::new(backend, window, cx);
            project.place_terminals(window, cx);
            project
        });
        let project = window.root(cx).unwrap();
        let vcx = VisualTestContext::from_window(window.into(), cx);
        vcx.run_until_parked();
        (project, vcx, dir)
    }

    #[gpui::test]
    fn hiding_the_focused_pane_moves_focus_and_the_session_keeps_it(cx: &mut TestAppContext) {
        let (project, mut vcx, dir) = project(cx, "panes");
        // The left pane has focus; hiding it hands focus to the editor area.
        vcx.update(|window, cx| {
            let list = project.read(cx).file_list.clone();
            list.update(cx, |l, cx| l.focus_list(window, cx));
        });
        vcx.update(|window, cx| project.update(cx, |p, cx| p.toggle_files(window, cx)));
        let (shown, left_focused) = vcx.update(|window, cx| {
            let p = project.read(cx);
            (p.show_files, p.file_list.read(cx).contains_focus(window, cx))
        });
        assert!(!shown);
        assert!(!left_focused, "focus left the hidden pane");

        // The agent panel starts hidden (ACP isn't built yet) and toggles.
        assert!(!vcx.update(|_, cx| project.read(cx).show_agent));
        vcx.update(|window, cx| project.update(cx, |p, cx| p.toggle_agent(window, cx)));
        assert!(vcx.update(|_, cx| project.read(cx).show_agent));

        // Showing a pane again doesn't take focus.
        vcx.update(|window, cx| project.update(cx, |p, cx| p.toggle_files(window, cx)));
        assert!(vcx.update(|_, cx| project.read(cx).show_files));

        // The session keeps which panes are shown.
        let state = vcx.update(|_, cx| project.read(cx).tab_state(cx));
        assert_eq!((state.show_files, state.show_agent), (true, true));
        let file = dir.join("session-test.toml");
        scry_core::session::Session { tabs: vec![state], ..Default::default() }.save_to(&file).unwrap();
        let restored = scry_core::session::Session::load_from(&file).tabs.remove(0);
        vcx.update(|window, cx| project.update(cx, |p, cx| {
            p.show_agent = false;
            p.apply_tab_state(&restored, window, cx);
        }));
        let shown = vcx.update(|_, cx| project.read(cx).show_agent);
        assert_eq!(shown, crate::agent_panel::AGENT_PANEL, "shown again after the restart, while the panel isn't set aside");
        drop(vcx);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Each tab's panes' items, as `kind:last part of the key` (`file:a.rs`, `terminal:…`).
    fn pane_keys(project: &Entity<Project>, vcx: &mut VisualTestContext) -> Vec<Vec<String>> {
        vcx.update(|_, cx| {
            let p = project.read(cx);
            p.spaces
                .iter()
                .map(|space| {
                    space
                        .layout
                        .groups()
                        .iter()
                        .map(|id| match p.group_by(*id).unwrap().tabs.active_tab() {
                            Some(t) => t.key.split(':').next().unwrap().to_string() + ":" + t.key.rsplit(':').next().unwrap(),
                            None => "empty".into(),
                        })
                        .collect()
                })
                .collect()
        })
    }

    #[gpui::test]
    fn a_project_opens_on_a_terminal(cx: &mut TestAppContext) {
        let (project, mut vcx, dir) = project(cx, "terminal-first");
        let (terminals, spaces, panes, item_is_terminal) = vcx.update(|_, cx| {
            let p = project.read(cx);
            (p.terminals().len(), p.spaces.len(), p.space().layout.groups().len(), matches!(p.active_item(), Some(EditorItem::Terminal(_))))
        });
        assert_eq!((terminals, spaces, panes), (1, 1, 1));
        assert!(item_is_terminal, "the terminal is the focused pane");
        drop(vcx);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[gpui::test]
    fn panes_split_close_and_come_back_with_the_session(cx: &mut TestAppContext) {
        let (project, mut vcx, dir) = project(cx, "panes-split");
        std::fs::write(dir.join("a.rs"), "fn main() {}\n").unwrap();
        // Split the terminal right: a second terminal. A file can't replace a terminal, so it
        // opens in a new pane to the right; splitting that down shows the same file under it.
        vcx.update(|window, cx| project.update(cx, |p, cx| p.split(Axis::Row, window, cx)));
        vcx.update(|window, cx| project.update(cx, |p, cx| p.open_file_tab("a.rs".into(), false, None, true, window, cx)));
        vcx.update(|window, cx| project.update(cx, |p, cx| p.split(Axis::Column, window, cx)));
        vcx.run_until_parked();
        let keys = pane_keys(&project, &mut vcx);
        assert_eq!(keys.len(), 1, "one tab: {keys:?}");
        let keys = &keys[0];
        assert_eq!(keys.len(), 4, "{keys:?}");
        assert!(keys[0].starts_with("terminal:") && keys[1].starts_with("terminal:"), "{keys:?}");
        assert_eq!((keys[2].as_str(), keys[3].as_str()), ("file:a.rs", "file:a.rs"));
        assert_eq!(vcx.update(|_, cx| project.read(cx).terminals().len()), 2);

        // Focus moves between neighbours.
        let order = vcx.update(|_, cx| project.read(cx).space().layout.groups());
        vcx.update(|window, cx| project.update(cx, |p, cx| p.focus_group(Direction::Up, window, cx)));
        assert_eq!(vcx.update(|_, cx| project.read(cx).active_group()), order[2]);
        vcx.update(|window, cx| project.update(cx, |p, cx| p.focus_group(Direction::Left, window, cx)));
        assert_eq!(vcx.update(|_, cx| project.read(cx).active_group()), order[1]);

        // The session keeps the tree and its panes; restoring rebuilds it.
        let state = vcx.update(|_, cx| project.read(cx).tab_state(cx));
        assert_eq!(state.spaces.len(), 1);
        let GroupLayout::Split { row: true, children, .. } = &state.spaces[0].layout else { panic!("{:?}", state.spaces) };
        assert!(matches!(&children[2], GroupLayout::Split { row: false, .. }));
        assert_eq!(state.spaces[0].active_pane, 1);
        vcx.update(|window, cx| project.update(cx, |p, cx| p.apply_tab_state(&state, window, cx)));
        vcx.run_until_parked();
        let restored = pane_keys(&project, &mut vcx);
        assert_eq!(restored[0][2], "file:a.rs", "{restored:?}");
        assert_eq!(vcx.update(|_, cx| project.read(cx).space().layout.groups().iter().position(|id| *id == project.read(cx).active_group())), Some(1));

        // Closing a pane gives its space away.
        let file = vcx.update(|_, cx| project.read(cx).space().layout.groups()[2]);
        vcx.update(|window, cx| project.update(cx, |p, cx| p.close_tab(file, 0, window, cx)));
        assert_eq!(pane_keys(&project, &mut vcx)[0].len(), 3);
        drop(vcx);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Search across the project (spec 6.8): an open file's unsaved text is searched, Replace All
    /// leaves open files unsaved and writes the others.
    #[gpui::test]
    fn search_and_replace_across_files(cx: &mut TestAppContext) {
        let (project, mut vcx, dir) = project(cx, "search");
        std::fs::write(dir.join("a.rs"), "let foo = 1;\n").unwrap();
        std::fs::write(dir.join("b.rs"), "foo(foo)\n").unwrap();
        std::fs::write(dir.join("c.txt"), "nothing\n").unwrap();
        vcx.update(|window, cx| project.update(cx, |p, cx| p.open_file_tab("a.rs".into(), false, None, false, window, cx)));
        // a.rs, open with unsaved changes: its editor's text is what's searched.
        let a = vcx.update(|_, cx| project.read(cx).file_editor_at("a.rs").unwrap());
        vcx.update(|window, cx| {
            a.update(cx, |e, cx| {
                let state = e.state_entity().unwrap();
                state.update(cx, |s, cx| s.set_value("let foo = foo;\n", window, cx));
                e.set_dirty_for_test(true);
            })
        });
        vcx.update(|window, cx| project.update(cx, |p, cx| p.show_search(window, cx)));
        let search = vcx.update(|_, cx| project.read(cx).search.clone());
        vcx.update(|window, cx| search.update(cx, |v, cx| {
            v.focus_query(Some("foo".into()), window, cx);
            v.run(cx);
        }));
        vcx.run_until_parked();
        let found = |vcx: &mut VisualTestContext| {
            vcx.update(|_, cx| search.read(cx).result_for_test().files.iter().map(|f| (f.path.clone(), f.matches.len())).collect::<Vec<_>>())
        };
        assert_eq!(found(&mut vcx), [("a.rs".to_string(), 2), ("b.rs".to_string(), 2)]);

        let files = vcx.update(|_, cx| search.read(cx).all_matches_for_test());
        let query = vcx.update(|_, cx| search.read(cx).query(cx));
        vcx.update(|window, cx| project.update(cx, |p, cx| p.do_replace_search_matches(files, query, "bar".into(), window, cx)));
        vcx.run_until_parked();
        assert_eq!(std::fs::read_to_string(dir.join("b.rs")).unwrap(), "bar(bar)\n", "a file that isn't open is written");
        assert_eq!(std::fs::read_to_string(dir.join("a.rs")).unwrap(), "let foo = 1;\n", "an open one isn't saved");
        assert_eq!(vcx.update(|_, cx| a.read(cx).text(cx)), "let bar = bar;\n");
        assert!(found(&mut vcx).is_empty(), "searched again");
        drop(vcx);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[gpui::test]
    fn two_editors_side_by_side(cx: &mut TestAppContext) {
        let (project, mut vcx, dir) = project(cx, "side-by-side");
        std::fs::write(dir.join("a.rs"), "fn a() {}\n").unwrap();
        std::fs::write(dir.join("b.rs"), "fn b() {}\n").unwrap();
        vcx.update(|window, cx| project.update(cx, |p, cx| p.open_file_tab("a.rs".into(), false, None, true, window, cx)));
        // Splitting a file pane shows the same file in a second editor beside it.
        vcx.update(|window, cx| project.update(cx, |p, cx| p.split(Axis::Row, window, cx)));
        assert_eq!(pane_keys(&project, &mut vcx)[0][1..], ["file:a.rs", "file:a.rs"]);
        let editors = vcx.update(|_, cx| project.read(cx).file_editors().cloned().collect::<Vec<_>>());
        assert_eq!(editors.len(), 2);
        assert_ne!(editors[0], editors[1], "two editors");
        // The next file fills the focused (new) pane: a.rs | b.rs.
        vcx.update(|window, cx| project.update(cx, |p, cx| p.open_file_tab("b.rs".into(), false, None, true, window, cx)));
        assert_eq!(pane_keys(&project, &mut vcx)[0][1..], ["file:a.rs", "file:b.rs"]);
        drop(vcx);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[gpui::test]
    fn sidebar_files_open_in_new_tabs(cx: &mut TestAppContext) {
        let (project, mut vcx, dir) = project(cx, "sidebar-placement");
        for name in ["a.rs", "b.rs", "c.rs", "d.rs", "e.rs", "f.rs", "g.rs"] {
            std::fs::write(dir.join(name), "fn main() {}\n").unwrap();
        }
        let open = |vcx: &mut VisualTestContext, path: &str, preview: bool| {
            vcx.update(|window, cx| project.update(cx, |p, cx| p.open_sidebar_file(path.into(), preview, false, window, cx)))
        };
        let active = |vcx: &mut VisualTestContext| vcx.update(|_, cx| project.read(cx).active_space);

        // From the terminal's tab: a new tab, its terminal left alone.
        open(&mut vcx, "a.rs", true);
        assert_eq!(pane_keys(&project, &mut vcx)[1..], [vec!["file:a.rs".to_string()]]);
        assert!(pane_keys(&project, &mut vcx)[0][0].starts_with("terminal:"));
        assert_eq!(active(&mut vcx), 1);
        // Browsing reuses the preview's tab; keeping it (Enter, double-click) ends that.
        open(&mut vcx, "b.rs", true);
        assert_eq!(pane_keys(&project, &mut vcx).len(), 2);
        assert_eq!(pane_keys(&project, &mut vcx)[1], ["file:b.rs"]);
        open(&mut vcx, "b.rs", false);
        // A lone kept file isn't replaced: the next file gets a tab of its own.
        open(&mut vcx, "c.rs", true);
        assert_eq!(pane_keys(&project, &mut vcx)[1..], [vec!["file:b.rs".to_string()], vec!["file:c.rs".to_string()]]);

        // The split button's copy takes the next file; a split of different files doesn't.
        vcx.update(|window, cx| project.update(cx, |p, cx| p.activate_space(1, window, cx)));
        vcx.update(|window, cx| project.update(cx, |p, cx| p.split(Axis::Row, window, cx)));
        assert_eq!(pane_keys(&project, &mut vcx)[1], ["file:b.rs", "file:b.rs"]);
        open(&mut vcx, "d.rs", false);
        assert_eq!(pane_keys(&project, &mut vcx)[1], ["file:b.rs", "file:d.rs"]);
        assert_eq!(pane_keys(&project, &mut vcx).len(), 3);
        open(&mut vcx, "e.rs", false);
        assert_eq!(pane_keys(&project, &mut vcx)[1], ["file:b.rs", "file:d.rs"], "the split was left alone");
        assert_eq!(pane_keys(&project, &mut vcx)[2], ["file:e.rs"], "the preview's tab took it");

        // Terminal | file: its file pane is left alone; with no preview tab left, a new tab.
        vcx.update(|window, cx| project.update(cx, |p, cx| p.activate_space(0, window, cx)));
        vcx.update(|window, cx| project.update(cx, |p, cx| p.open_file_tab("f.rs".into(), false, None, false, window, cx)));
        assert_eq!(pane_keys(&project, &mut vcx)[0][1], "file:f.rs");
        open(&mut vcx, "a.rs", false);
        let keys = pane_keys(&project, &mut vcx);
        assert_eq!(keys.len(), 4, "{keys:?}");
        assert_eq!(keys[3], ["file:a.rs"]);
        assert_eq!(keys[0][1], "file:f.rs", "the terminal's split kept its file");
        assert_eq!(active(&mut vcx), 3);

        // A copy with unsaved changes isn't replaced.
        vcx.update(|window, cx| project.update(cx, |p, cx| p.split(Axis::Row, window, cx)));
        let copy = vcx.update(|_, cx| match project.read(cx).active_item() {
            Some(EditorItem::File(editor)) => editor.clone(),
            _ => panic!("the copy is focused"),
        });
        vcx.update(|_, cx| copy.update(cx, |e, _| e.set_dirty_for_test(true)));
        open(&mut vcx, "g.rs", false);
        let keys = pane_keys(&project, &mut vcx);
        assert_eq!(keys[3], ["file:a.rs", "file:a.rs"], "{keys:?}");
        assert_eq!(keys[4], ["file:g.rs"]);
        vcx.update(|_, cx| copy.update(cx, |e, _| e.set_dirty_for_test(false)));

        // A file already open is focused where it is.
        open(&mut vcx, "d.rs", true);
        assert_eq!(active(&mut vcx), 1);
        assert_eq!(pane_keys(&project, &mut vcx).len(), 5);
        vcx.run_until_parked();
        drop(vcx);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[gpui::test]
    fn files_and_diffs_open_where_they_may(cx: &mut TestAppContext) {
        let (project, mut vcx, dir) = project(cx, "placement");
        for name in ["a.rs", "b.rs", "c.rs"] {
            std::fs::write(dir.join(name), "fn main() {}\n").unwrap();
        }
        let open = |vcx: &mut VisualTestContext, path: &str, preview: bool| {
            vcx.update(|window, cx| project.update(cx, |p, cx| p.open_file_tab(path.into(), preview, None, false, window, cx)))
        };
        // From the terminal: a new pane to the right; the next file replaces it (a preview, or
        // kept without unsaved changes).
        open(&mut vcx, "a.rs", true);
        open(&mut vcx, "b.rs", false);
        assert_eq!(pane_keys(&project, &mut vcx)[0][1..], ["file:b.rs"]);

        // With the terminal focused again, files still go to that pane.
        vcx.update(|window, cx| project.update(cx, |p, cx| p.toggle_terminal_focus(window, cx)));
        open(&mut vcx, "a.rs", false);
        assert_eq!(pane_keys(&project, &mut vcx)[0].len(), 2);
        assert_eq!(pane_keys(&project, &mut vcx)[0][1], "file:a.rs");

        // A file with unsaved changes is never replaced: the next one splits.
        let editor = vcx.update(|_, cx| project.read(cx).file_editor_at("a.rs").unwrap());
        vcx.update(|_, cx| editor.update(cx, |e, _| e.set_dirty_for_test(true)));
        assert!(vcx.update(|_, cx| editor.read(cx).is_dirty()));
        open(&mut vcx, "c.rs", false);
        assert_eq!(pane_keys(&project, &mut vcx)[0][1..], ["file:a.rs", "file:c.rs"]);

        // An open file is focused where it is, even from another tab.
        vcx.update(|window, cx| project.update(cx, |p, cx| p.new_tab(window, cx)));
        assert_eq!(vcx.update(|_, cx| project.read(cx).active_space), 1);
        open(&mut vcx, "c.rs", false);
        assert_eq!(vcx.update(|_, cx| project.read(cx).active_space), 0);
        assert_eq!(pane_keys(&project, &mut vcx)[1].len(), 1, "the new tab kept its terminal alone");
        vcx.update(|_, cx| editor.update(cx, |e, _| e.set_dirty_for_test(false)));
        drop(vcx);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[gpui::test]
    fn tabs_open_close_and_come_back(cx: &mut TestAppContext) {
        let (project, mut vcx, dir) = project(cx, "tabs");
        vcx.update(|window, cx| project.update(cx, |p, cx| p.new_tab(window, cx)));
        vcx.update(|window, cx| project.update(cx, |p, cx| p.split(Axis::Row, window, cx)));
        let (spaces, active, panes) = vcx.update(|_, cx| {
            let p = project.read(cx);
            (p.spaces.len(), p.active_space, p.space().layout.groups().len())
        });
        assert_eq!((spaces, active, panes), (2, 1, 2));
        let (infos, shown) = vcx.update(|_, cx| project.read(cx).space_infos(cx));
        assert_eq!((infos.len(), shown, infos[1].icons.len()), (2, 1, 2), "an icon per pane");
        // A terminal tab's subtitle is its folder (once the shell reports one).
        let cwd = vcx.update(|_, cx| project.read(cx).terminals()[0].read(cx).cwd().map(tilde));
        assert_eq!(infos[0].subtitle, cwd);

        // The session keeps both tabs and the one on screen.
        let state = vcx.update(|_, cx| project.read(cx).tab_state(cx));
        assert_eq!((state.spaces.len(), state.active_space), (2, 1));
        vcx.update(|window, cx| project.update(cx, |p, cx| p.cycle_spaces(true, window, cx)));
        assert_eq!(vcx.update(|_, cx| project.read(cx).active_space), 0, "wraps around");
        vcx.update(|window, cx| project.update(cx, |p, cx| p.apply_tab_state(&state, window, cx)));
        vcx.run_until_parked();
        let (spaces, active) = vcx.update(|_, cx| (project.read(cx).spaces.len(), project.read(cx).active_space));
        assert_eq!((spaces, active), (2, 1));

        // Closing a tab's last pane closes the tab; the project's last pane stays, empty.
        vcx.update(|window, cx| project.update(cx, |p, cx| p.close_space(1, window, cx)));
        assert_eq!(vcx.update(|_, cx| project.read(cx).spaces.len()), 1);
        let only = vcx.update(|_, cx| project.read(cx).active_group());
        vcx.update(|window, cx| project.update(cx, |p, cx| p.close_tab(only, 0, window, cx)));
        assert_eq!(pane_keys(&project, &mut vcx), [["empty"]]);
        assert!(!vcx.update(|window, cx| project.update(cx, |p, cx| p.close_active_editor(window, cx))), "⌘W closes the project now");
        drop(vcx);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[gpui::test]
    fn panes_and_tabs_move_by_dragging(cx: &mut TestAppContext) {
        let (project, mut vcx, dir) = project(cx, "drag");
        // Tab 0: two terminals side by side; tab 1: one terminal.
        vcx.update(|window, cx| project.update(cx, |p, cx| p.split(Axis::Row, window, cx)));
        vcx.update(|window, cx| project.update(cx, |p, cx| p.new_tab(window, cx)));
        let panes = |vcx: &mut VisualTestContext| vcx.update(|_, cx| project.read(cx).spaces.iter().map(|s| s.layout.groups()).collect::<Vec<_>>());
        let start = panes(&mut vcx);
        let (a, b, c) = (start[0][0], start[0][1], start[1][0]);

        // In the middle the two swap; on an edge it moves beside.
        vcx.update(|_, cx| project.update(cx, |p, cx| p.move_pane(a, b, DropZone::Center, cx)));
        assert_eq!(panes(&mut vcx), [vec![b, a], vec![c]]);
        vcx.update(|_, cx| project.update(cx, |p, cx| p.move_pane(a, b, DropZone::Top, cx)));
        assert_eq!(panes(&mut vcx), [vec![a, b], vec![c]]);
        let column = vcx.update(|_, cx| matches!(project.read(cx).spaces[0].layout, Layout::Split { axis: Axis::Column, .. }));
        assert!(column, "a, now above b");

        // Moving a tab's only pane into another tab closes the empty tab.
        vcx.update(|_, cx| project.update(cx, |p, cx| p.move_pane_to_space(c, 0, cx)));
        assert_eq!(panes(&mut vcx).len(), 1);
        assert_eq!(vcx.update(|_, cx| project.read(cx).active_group()), c, "the moved pane is focused");

        // Tabs reorder; the one on screen stays on screen.
        vcx.update(|window, cx| project.update(cx, |p, cx| p.new_tab(window, cx)));
        let shown = vcx.update(|_, cx| project.read(cx).active_group());
        vcx.update(|_, cx| project.update(cx, |p, cx| p.move_space(1, 0, cx)));
        let (first, active) = vcx.update(|_, cx| (project.read(cx).spaces[0].layout.groups(), project.read(cx).active_space));
        assert_eq!((first, active), (vec![shown], 0));
        drop(vcx);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[gpui::test]
    fn panes_float_zoom_and_come_back(cx: &mut TestAppContext) {
        let (project, mut vcx, dir) = project(cx, "float");
        let only = vcx.update(|_, cx| project.read(cx).active_group());
        // The only split pane can't float.
        vcx.update(|window, cx| project.update(cx, |p, cx| p.toggle_float(only, window, cx)));
        assert!(!vcx.update(|_, cx| project.read(cx).is_floating(only)));

        // Split, float the new pane: it leaves the splits, stays focused; dock it back.
        vcx.update(|window, cx| project.update(cx, |p, cx| p.split(Axis::Row, window, cx)));
        let second = vcx.update(|_, cx| project.read(cx).active_group());
        vcx.update(|window, cx| project.update(cx, |p, cx| p.toggle_float(second, window, cx)));
        let (splits, floats, active) = vcx.update(|_, cx| {
            let p = project.read(cx);
            (p.space().layout.groups(), p.space().floating.iter().map(|f| f.id).collect::<Vec<_>>(), p.active_group())
        });
        assert_eq!((splits, floats, active), (vec![only], vec![second], second));
        assert_eq!(vcx.update(|_, cx| project.read(cx).terminals().len()), 2, "a float's terminal still counts");

        // The session keeps the float and its place.
        vcx.update(|_, cx| project.update(cx, |p, _| p.space_mut().floating[0] = p.space().floating[0].moved(0.1, 0.0)));
        let state = vcx.update(|_, cx| project.read(cx).tab_state(cx));
        assert_eq!(state.spaces[0].floating.len(), 1);
        assert!((state.spaces[0].floating[0].x - 0.3).abs() < 1e-6);
        vcx.update(|window, cx| project.update(cx, |p, cx| p.apply_tab_state(&state, window, cx)));
        vcx.run_until_parked();
        let floats = vcx.update(|_, cx| project.read(cx).space().floating.clone());
        assert_eq!(floats.len(), 1, "restored floating");
        assert!((floats[0].x - 0.3).abs() < 1e-6);
        let second = floats[0].id;

        // Dock: back in the splits.
        vcx.update(|window, cx| project.update(cx, |p, cx| p.toggle_float(second, window, cx)));
        assert_eq!(vcx.update(|_, cx| project.read(cx).space().layout.groups().len()), 2);
        assert!(vcx.update(|_, cx| project.read(cx).space().floating.is_empty()));

        // Full: zoom, then focusing the other pane restores; zoom again, splitting restores.
        vcx.update(|_, cx| project.update(cx, |p, cx| p.toggle_zoom(second, cx)));
        assert_eq!(vcx.update(|_, cx| project.read(cx).space().zoomed), Some(second));
        let first = vcx.update(|_, cx| project.read(cx).space().layout.groups()[0]);
        vcx.update(|_, cx| project.update(cx, |p, cx| p.activate_group(first, cx)));
        assert_eq!(vcx.update(|_, cx| project.read(cx).space().zoomed), None);
        vcx.update(|_, cx| project.update(cx, |p, cx| p.toggle_zoom(first, cx)));
        vcx.update(|window, cx| project.update(cx, |p, cx| p.split(Axis::Column, window, cx)));
        assert_eq!(vcx.update(|_, cx| project.read(cx).space().zoomed), None);
        drop(vcx);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[gpui::test]
    fn agent_threads_are_kept_on_the_server_and_old_ones_are_handed_to_it(cx: &mut TestAppContext) {
        use crate::agent_panel::{Entry, Status};
        use scry_core::session::{AgentThreadState, SavedEntry};
        let script = concat!(env!("CARGO_MANIFEST_DIR"), "/tests-data/fake_acp_agent.py");

        // A layout from before threads lived on the server (spec 14.1) keeps their transcripts:
        // they're handed to the server, shown saved, their agent not started until used.
        let old = TabState {
            agent_threads: vec![AgentThreadState {
                agent: "Fake".into(),
                title: "From before".into(),
                entries: vec![SavedEntry::User { text: "hi".into() }, SavedEntry::Agent { text: "Hello **there**".into() }],
                ..Default::default()
            }],
            active_agent_thread: Some(0),
            ..Default::default()
        };
        let (first, mut vcx, dir) = project(cx, "agent-keep");
        let panel = vcx.update(|window, cx| {
            cx.global_mut::<crate::settings::Settings>().config.agents =
                vec![scry_core::AgentConfig { name: "Fake".into(), command: "python3".into(), args: vec![script.into()], env: Default::default() }];
            first.update(cx, |p, cx| p.apply_tab_state(&old, window, cx));
            let panel = first.read(cx).agent_panel.clone();
            panel.update(cx, |p, cx| p.resolve_agents(cx));
            panel
        });
        vcx.update(|_, cx| {
            let thread = panel.read(cx).thread().expect("the kept thread");
            assert_eq!((thread.status.clone(), thread.transcript.title.as_str()), (Status::Saved, "From before"));
            assert!(matches!(&thread.transcript.entries[..], [Entry::User(u), Entry::Agent(a)] if u == "hi" && a == "Hello **there**"));
        });

        // Sending to it starts its agent (the fake one, which can't load sessions: a new one),
        // and the prompt runs once it's ready.
        let wait_for = |vcx: &mut VisualTestContext, what: &str, done: &dyn Fn(&crate::agent_panel::AgentPanel) -> bool| {
            for _ in 0..200 {
                vcx.run_until_parked();
                if vcx.update(|_, cx| done(panel.read(cx))) {
                    return;
                }
                std::thread::sleep(std::time::Duration::from_millis(50));
            }
            panic!("timed out waiting for {what}");
        };
        wait_for(&mut vcx, "agents", &|p| p.agents().is_some_and(|a| a.iter().any(|a| a.name == "Fake")));
        let file = dir.join("notes.txt");
        std::fs::write(&file, "kept").unwrap();
        vcx.update(|window, cx| panel.update(cx, |p, cx| p.send_text(&file.to_string_lossy(), window, cx)));
        wait_for(&mut vcx, "the reply", &|p| p.thread().is_some_and(|t| t.transcript.entries.iter().any(|e| matches!(e, Entry::Agent(a) if a.contains("file says: kept")))));
        vcx.update(|_, cx| {
            let thread = panel.read(cx).thread().unwrap();
            let users = thread.transcript.entries.iter().filter(|e| matches!(e, Entry::User(_))).count();
            assert_eq!(users, 2, "the kept message and the new one");
            assert!(matches!(&thread.transcript.entries[0], Entry::User(u) if u == "hi"));
        });

        // The layout now keeps the thread by its id, through the session file, and no transcript.
        let state = vcx.update(|_, cx| first.read(cx).tab_state(cx));
        let session = dir.join("session.toml");
        scry_core::session::Session { tabs: vec![state], ..Default::default() }.save_to(&session).unwrap();
        let restored = scry_core::session::Session::load_from(&session).tabs.remove(0);
        assert_eq!((restored.agent_thread_ids.len(), restored.agent_threads.len(), restored.active_agent_thread), (1, 0, Some(0)));

        // Another window on the same folder shows the server's thread as it is.
        let (again, mut vcx2, dir2) = project(cx, "agent-keep-2");
        vcx2.update(|window, cx| again.update(cx, |p, cx| p.apply_tab_state(&restored, window, cx)));
        vcx2.update(|_, cx| {
            let thread = again.read(cx).agent_panel.read(cx).thread().expect("the server's thread");
            assert!(thread.transcript.entries.iter().any(|e| matches!(e, Entry::Agent(a) if a.contains("file says: kept"))));
        });
        drop((vcx, vcx2));
        let _ = std::fs::remove_dir_all(&dir);
        let _ = std::fs::remove_dir_all(&dir2);
    }

    #[gpui::test]
    fn an_agents_plan_file_opens_beside_its_terminal_without_taking_focus(cx: &mut TestAppContext) {
        let (project, mut vcx, dir) = project(cx, "agent-plan");
        let terminal = vcx.update(|_, cx| project.read(cx).terminals()[0].clone());
        let terminal_pane = vcx.update(|_, cx| project.read(cx).active_group());
        let plan = dir.join("plan.md");
        std::fs::write(&plan, "# Plan").unwrap();
        let written = |vcx: &mut VisualTestContext| {
            let (terminal, plan) = (terminal.clone(), plan.clone());
            vcx.update(|window, cx| project.update(cx, |p, cx| p.plan_written(&terminal, plan, window, cx)));
        };
        written(&mut vcx);
        vcx.update(|_, cx| {
            let p = project.read(cx);
            assert_eq!(p.space().layout.groups().len(), 2, "split beside the terminal");
            assert!(p.pane_with(&format!("file:{}", p.project_path(&plan))).is_some(), "the plan is open");
            assert_eq!(p.active_group(), terminal_pane, "the terminal keeps focus");
        });
        // Written again: it stays where it is, no second pane.
        written(&mut vcx);
        assert_eq!(vcx.update(|_, cx| project.read(cx).space().layout.groups().len()), 2);

        // Add to Agent with no agent running says so.
        vcx.update(|window, cx| project.update(cx, |p, cx| p.add_to_agent(&plan, Some((1, 2)), window, cx)));
        let message = vcx.update(|_, cx| project.read(cx).message.clone());
        assert_eq!(message, Some(("No agent running in a terminal".to_string(), true)));
        drop(vcx);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[gpui::test]
    fn text_in_an_agent_thread_can_be_selected_and_copied(cx: &mut TestAppContext) {
        use crate::agent_panel::Entry;
        use gpui::{Modifiers, MouseButton, point};
        let (project, mut vcx, dir) = project(cx, "agent-select");
        let panel = vcx.update(|_, cx| project.read(cx).agent_panel.clone());
        vcx.update(|_, cx| panel.update(cx, |p, cx| p.show_entries(vec![Entry::User("hi".into()), Entry::Agent("Hello selectable world".into())], cx)));
        vcx.update(|window, cx| project.update(cx, |p, cx| p.focus_agent(window, cx)));
        // Let the panel slide in (spec 4.9) before dragging over it: it starts at the window's edge.
        vcx.update(|window, _| window.refresh());
        vcx.run_until_parked();
        let settle = crate::motion::PANE + std::time::Duration::from_millis(50);
        std::thread::sleep(settle);
        vcx.executor().advance_clock(settle);
        vcx.update(|window, _| window.refresh());
        vcx.run_until_parked();
        vcx.update(|window, cx| {
            let _ = window.draw(cx);
        });
        let bounds = vcx.debug_bounds("agent-reply-1").expect("the reply is drawn");
        // Drag across the reply's first line, then ⌘C.
        let y = bounds.origin.y + px(8.);
        let (from, to) = (point(bounds.origin.x + px(1.), y), point(bounds.right() - px(1.), y));
        vcx.simulate_mouse_down(from, MouseButton::Left, Modifiers::default());
        vcx.simulate_mouse_move(to, Some(MouseButton::Left), Modifiers::default());
        vcx.simulate_mouse_up(to, MouseButton::Left, Modifiers::default());
        vcx.run_until_parked();
        vcx.simulate_keystrokes("cmd-c");
        let copied = vcx.update(|_, cx| cx.read_from_clipboard().and_then(|c| c.text()));
        assert_eq!(copied.as_deref(), Some("Hello selectable world"));
        drop(vcx);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[gpui::test]
    fn an_agent_thread_draws_tool_cards_the_running_card_and_the_change_bar(cx: &mut TestAppContext) {
        use crate::agent_panel::{Entry, Tool};
        use agent_client_protocol::v1::schema::{PlanEntryStatus, ToolCallStatus, ToolKind};
        let (project, mut vcx, dir) = project(cx, "agent-cards");
        let panel = vcx.update(|_, cx| project.read(cx).agent_panel.clone());
        let root = dir.clone();
        let tool = |id: &str, kind, title: &str, raw: serde_json::Value, status, diffs: Vec<(std::path::PathBuf, Option<String>, String)>| {
            Entry::Tool(Tool { id: id.into(), title: title.into(), kind, status, text: String::new(), diffs, terminals: Vec::new(), raw_input: Some(raw) })
        };
        let a = root.join("src/a.rs");
        let b = root.join("src/b.rs");
        let entries = vec![
            Entry::User("fix the flicker".into()),
            Entry::Agent("The flicker comes from `SearchResults`.".into()),
            tool("1", ToolKind::Read, "Read", serde_json::json!({"file_path": a}), ToolCallStatus::Completed, Vec::new()),
            tool("2", ToolKind::Edit, "Write", serde_json::json!({"file_path": b, "content": "x\ny\n"}), ToolCallStatus::Completed, vec![(b.clone(), None, "x\ny\n".into())]),
            tool("3", ToolKind::Edit, "Edit", serde_json::json!({"file_path": a, "old_string": "p", "new_string": "q"}), ToolCallStatus::InProgress, vec![(a.clone(), Some("p\n".into()), "q\n".into())]),
            Entry::Plan(vec![("one".into(), PlanEntryStatus::Completed), ("two".into(), PlanEntryStatus::InProgress), ("three".into(), PlanEntryStatus::Pending)]),
        ];
        vcx.update(|_, cx| panel.update(cx, |p, cx| p.show_entries(entries, cx)));
        vcx.update(|_, cx| panel.update(cx, |p, cx| p.show_working(18_000, cx)));
        vcx.update(|window, cx| project.update(cx, |p, cx| p.focus_agent(window, cx)));
        let draw = |vcx: &mut VisualTestContext| {
            vcx.update(|window, _| window.refresh());
            vcx.run_until_parked();
            vcx.update(|window, cx| {
                let _ = window.draw(cx);
            });
        };
        draw(&mut vcx);
        for selector in ["agent-tool-2", "agent-tool-3", "agent-tool-4", "agent-running", "agent-change-bar"] {
            assert!(vcx.debug_bounds(selector).is_some(), "{selector} is drawn");
        }
        let edits = vcx.update(|_, cx| panel.read(cx).thread().unwrap().transcript.edits());
        assert_eq!(edits.len(), 2, "two files changed");
        assert_eq!(vcx.update(|_, cx| panel.read(cx).thread().unwrap().transcript.tasks().unwrap().current), Some((2, "two".to_string())));

        // Chips: × takes the mention out of the prompt.
        vcx.update(|window, cx| panel.update(cx, |p, cx| p.set_prompt_text("look at @src/a.rs and @src/b.rs", window, cx)));
        vcx.update(|window, cx| panel.update(cx, |p, cx| p.remove_chip("src/a.rs", window, cx)));
        assert_eq!(vcx.update(|_, cx| panel.read(cx).prompt_text(cx)), "look at and @src/b.rs");
        drop(vcx);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[gpui::test]
    fn an_agents_command_shows_live_in_its_thread_and_opens_in_a_pane(cx: &mut TestAppContext) {
        use crate::agent_panel::{Entry, Status};
        let (project, mut vcx, dir) = project(cx, "agent-terminal");
        let script = concat!(env!("CARGO_MANIFEST_DIR"), "/tests-data/fake_acp_agent.py");
        let panel = vcx.update(|_, cx| {
            cx.global_mut::<crate::settings::Settings>().config.agents =
                vec![scry_core::AgentConfig { name: "Fake".into(), command: "python3".into(), args: vec![script.into()], env: Default::default() }];
            let panel = project.read(cx).agent_panel.clone();
            panel.update(cx, |p, cx| p.resolve_agents(cx));
            panel
        });
        let wait_for = |vcx: &mut VisualTestContext, what: &str, done: &dyn Fn(&mut VisualTestContext) -> bool| {
            for _ in 0..200 {
                vcx.update(|window, _| window.refresh());
                vcx.run_until_parked();
                if done(vcx) {
                    return;
                }
                std::thread::sleep(std::time::Duration::from_millis(50));
            }
            panic!("timed out waiting for {what}");
        };
        wait_for(&mut vcx, "agents", &|vcx| vcx.update(|_, cx| panel.read(cx).agents().is_some_and(|a| a.iter().any(|a| a.name == "Fake"))));
        let fake = vcx.update(|_, cx| panel.read(cx).agents().unwrap().iter().find(|a| a.name == "Fake").cloned().unwrap());
        vcx.update(|window, cx| panel.update(cx, |p, cx| p.new_thread(fake, window, cx)));
        wait_for(&mut vcx, "the session", &|vcx| vcx.update(|_, cx| panel.read(cx).thread().is_some_and(|t| t.status == Status::Idle)));
        vcx.update(|window, cx| project.update(cx, |p, cx| p.focus_agent(window, cx)));

        // The agent runs a command in a terminal (spec 14.2): its tool call shows it live.
        let command = "run 1000 printf 'line %s\\n' 1 2 3 4 5 6 7 8 9 10 11 12; sleep 3";
        vcx.update(|window, cx| panel.update(cx, |p, cx| p.send_text(command, window, cx)));
        let terminal = |vcx: &mut VisualTestContext| {
            vcx.update(|_, cx| {
                panel.read(cx).thread().and_then(|t| t.transcript.entries.iter().find_map(|e| if let Entry::Tool(tool) = e { tool.terminals.first().copied() } else { None }))
            })
        };
        wait_for(&mut vcx, "the command's tool call", &|vcx| terminal(vcx).is_some());
        let id = terminal(&mut vcx).unwrap();
        wait_for(&mut vcx, "its lines in the preview", &|vcx| {
            vcx.update(|_, cx| panel.read(cx).terminal_preview(id)).is_some_and(|preview| vcx.update(|_, cx| preview.update(cx, |t, _| t.screen_text().contains("line 12"))))
        });

        // Open in Pane: the whole terminal beside, once; it isn't kept in the layout.
        vcx.update(|window, cx| project.update(cx, |p, cx| p.open_agent_terminal(id, window, cx)));
        let panes = vcx.update(|_, cx| project.read(cx).space().layout.groups().len());
        vcx.update(|window, cx| project.update(cx, |p, cx| p.open_agent_terminal(id, window, cx)));
        vcx.update(|_, cx| {
            let p = project.read(cx);
            assert_eq!(p.space().layout.groups().len(), panes, "focused again, not opened twice");
            assert!(matches!(p.active_item(), Some(EditorItem::Terminal(t)) if t.read(cx).is_agent_terminal()));
            let saved = format!("{:?}", p.tab_state(cx));
            assert_eq!(saved.matches("Terminal {").count(), p.terminals().len() - 1, "the agent's terminal isn't saved: {saved}");
        });

        // Closing its pane leaves the command to the agent: it runs to its end.
        vcx.update(|window, cx| project.update(cx, |p, cx| p.close_active_editor(window, cx)));
        wait_for(&mut vcx, "the command's end", &|vcx| {
            vcx.update(|_, cx| panel.read(cx).thread().is_some_and(|t| t.transcript.entries.iter().any(|e| matches!(e, Entry::Agent(a) if a.contains("exit 0:") && a.contains("line 12")))))
        });
        drop(vcx);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[gpui::test]
    fn an_agent_thread_streams_markdown_and_its_plan_opens_beside_for_editing(cx: &mut TestAppContext) {
        use crate::agent_panel::{Entry, Status};
        let (project, mut vcx, dir) = project(cx, "agent");
        let script = concat!(env!("CARGO_MANIFEST_DIR"), "/tests-data/fake_acp_agent.py");
        // A configured agent (spec 14.1): the fake one.
        let panel = vcx.update(|_, cx| {
            cx.global_mut::<crate::settings::Settings>().config.agents =
                vec![scry_core::AgentConfig { name: "Fake".into(), command: "python3".into(), args: vec![script.into()], env: Default::default() }];
            let panel = project.read(cx).agent_panel.clone();
            panel.update(cx, |p, cx| p.resolve_agents(cx));
            panel
        });
        // The agent runs on its own threads: wait in real time.
        let wait_for = |vcx: &mut VisualTestContext, what: &str, done: &dyn Fn(&crate::agent_panel::AgentPanel) -> bool| {
            for _ in 0..200 {
                vcx.run_until_parked();
                if vcx.update(|_, cx| done(panel.read(cx))) {
                    return;
                }
                std::thread::sleep(std::time::Duration::from_millis(50));
            }
            panic!("timed out waiting for {what}");
        };
        wait_for(&mut vcx, "agents", &|p| p.agents().is_some_and(|a| a.iter().any(|a| a.name == "Fake")));
        let fake = vcx.update(|_, cx| panel.read(cx).agents().unwrap().iter().find(|a| a.name == "Fake").cloned().unwrap());
        vcx.update(|window, cx| panel.update(cx, |p, cx| p.new_thread(fake, window, cx)));
        wait_for(&mut vcx, "the session", &|p| p.thread().is_some_and(|t| t.status == Status::Idle));

        // The prompt names a file the agent reads through Scry.
        let file = dir.join("notes.txt");
        std::fs::write(&file, "hello").unwrap();

        // `@` lists the project's files; Enter takes the chosen one (14.2). The panel is drawn
        // (shown, ⌘L) so its prompt takes typing.
        vcx.update(|window, cx| project.update(cx, |p, cx| p.focus_agent(window, cx)));
        vcx.update(|window, _| window.refresh());
        vcx.run_until_parked();
        vcx.simulate_input("see @note");
        wait_for(&mut vcx, "file completion", &|p| p.completion_labels().iter().any(|l| l == "notes.txt"));
        vcx.simulate_keystrokes("enter");
        vcx.run_until_parked();
        vcx.update(|_, cx| {
            assert_eq!(panel.read(cx).prompt_text(cx), "see @notes.txt ");
            assert!(panel.read(cx).completion_labels().is_empty(), "closed after taking one");
        });
        vcx.update(|window, cx| panel.update(cx, |p, cx| p.send_text("", window, cx)));
        vcx.update(|window, cx| panel.update(cx, |p, cx| p.send_text(&file.to_string_lossy(), window, cx)));
        let has_plan = |p: &crate::agent_panel::AgentPanel| p.thread().is_some_and(|t| t.transcript.entries.iter().any(|e| matches!(e, Entry::Permission(x) if x.plan.is_some())));
        wait_for(&mut vcx, "the plan", &has_plan);
        vcx.update(|_, cx| {
            let thread = panel.read(cx).thread().unwrap();
            assert!(thread.transcript.entries.iter().any(|e| matches!(e, Entry::Agent(t) if t == "# Hello\nfile says: hello")), "the reply, as markdown");
            assert!(thread.transcript.entries.iter().any(|e| matches!(e, Entry::Plan(p) if p.len() == 2)));
        });

        // ⌘E: the plan opens in a pane beside the focused one.
        let panes_before = vcx.update(|_, cx| project.read(cx).space().panes().len());
        vcx.update(|window, cx| panel.update(cx, |p, cx| p.edit_pending_plan(window, cx)));
        vcx.run_until_parked();
        let plan_file = vcx.update(|_, cx| {
            let thread = panel.read(cx).thread().unwrap();
            thread.transcript.entries.iter().find_map(|e| match e {
                Entry::Permission(x) => x.plan.as_ref().and_then(|p| p.scry_file.clone()),
                _ => None,
            })
        });
        let plan_file = plan_file.expect("Scry wrote the plan for editing");
        assert_eq!(std::fs::read_to_string(&plan_file).unwrap(), "# Plan\n1. Change it");
        vcx.update(|_, cx| {
            let project = project.read(cx);
            assert_eq!(project.space().panes().len(), panes_before + 1, "a pane beside");
            assert!(project.pane_with(&format!("file:{}", plan_file.display())).is_some(), "showing the plan");
        });

        // Edited, then approved (⌘↵): the agent goes on, and gets the edited plan after its turn.
        std::fs::write(&plan_file, "# Plan\n1. Change it differently").unwrap();
        vcx.update(|window, cx| panel.update(cx, |p, cx| p.approve_pending_plan(window, cx)));
        wait_for(&mut vcx, "the edited plan sent", &|p| {
            p.thread().is_some_and(|t| t.transcript.entries.iter().any(|e| matches!(e, Entry::User(text) if text.contains("Change it differently"))))
        });
        vcx.update(|_, cx| {
            let thread = panel.read(cx).thread().unwrap();
            assert!(thread.transcript.entries.iter().any(|e| matches!(e, Entry::Agent(t) if t == "chose yes")));
        });
        let _ = std::fs::remove_file(&plan_file);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[gpui::test]
    fn a_float_moves_by_its_header_and_resizes_by_its_corner(cx: &mut TestAppContext) {
        let (project, mut vcx, dir) = project(cx, "float-drag");
        vcx.update(|window, cx| project.update(cx, |p, cx| p.split(Axis::Row, window, cx)));
        let id = vcx.update(|_, cx| project.read(cx).active_group());
        vcx.update(|window, cx| project.update(cx, |p, cx| p.toggle_float(id, window, cx)));
        let draw = |vcx: &mut VisualTestContext| {
            vcx.update(|window, _| window.refresh());
            vcx.run_until_parked();
        };
        // Let the float's arrival (spec 4.9) play out, as a person would before grabbing it: it
        // starts when the card is first drawn.
        draw(&mut vcx);
        let settle = crate::motion::PANE + std::time::Duration::from_millis(50);
        std::thread::sleep(settle);
        vcx.executor().advance_clock(settle);
        draw(&mut vcx);
        let area = vcx.update(|_, cx| project.read(cx).float_area.get());
        assert!(area.size.width > px(0.), "the area was measured");
        let float = |vcx: &mut VisualTestContext| vcx.update(|_, cx| project.read(cx).space().floating[0]);
        let at = |f: Floating, fx: f32, fy: f32, dx: f32, dy: f32| {
            gpui::point(area.origin.x + area.size.width * (f.x + f.w * fx) + px(dx), area.origin.y + area.size.height * (f.y + f.h * fy) + px(dy))
        };
        let none = gpui::Modifiers::none();

        // Resize from the bottom-right corner.
        let before = float(&mut vcx);
        let corner = at(before, 1., 1., -4., -4.);
        vcx.simulate_mouse_down(corner, MouseButton::Left, none);
        vcx.simulate_mouse_move(corner - gpui::point(px(100.), px(80.)), MouseButton::Left, none);
        vcx.simulate_mouse_up(corner - gpui::point(px(100.), px(80.)), MouseButton::Left, none);
        let after = float(&mut vcx);
        assert!(after.w < before.w - 0.01 && after.h < before.h - 0.01, "resized: {before:?} → {after:?}");
        assert_eq!((after.x, after.y), (before.x, before.y));
        draw(&mut vcx);

        // Resize from the left edge: the right edge stays.
        let edge = at(after, 0., 0.5, 2., 0.);
        vcx.simulate_mouse_down(edge, MouseButton::Left, none);
        vcx.simulate_mouse_move(edge - gpui::point(px(60.), px(0.)), MouseButton::Left, none);
        vcx.simulate_mouse_up(edge - gpui::point(px(60.), px(0.)), MouseButton::Left, none);
        let wider = float(&mut vcx);
        assert!(wider.x < after.x - 0.01 && (wider.x + wider.w - (after.x + after.w)).abs() < 1e-4, "left edge: {after:?} → {wider:?}");
        draw(&mut vcx);

        // Move by the header; the float, not the pane beneath, takes the click.
        let header = at(wider, 0., 0., 40., 10.);
        vcx.simulate_mouse_down(header, MouseButton::Left, none);
        vcx.simulate_mouse_move(header + gpui::point(px(50.), px(30.)), MouseButton::Left, none);
        vcx.simulate_mouse_up(header + gpui::point(px(50.), px(30.)), MouseButton::Left, none);
        let moved = float(&mut vcx);
        assert!(moved.x > wider.x + 0.01 && moved.y > wider.y + 0.01, "moved: {wider:?} → {moved:?}");
        assert_eq!(vcx.update(|_, cx| project.read(cx).active_group()), id, "the pane beneath didn't take the click");
        drop(vcx);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Server terminals in splits, detached and reopened (as on a relaunch): the splits come back
    /// with each terminal in its saved pane, not a tab each.
    #[gpui::test]
    fn server_terminals_come_back_in_their_splits(cx: &mut TestAppContext) {
        cx.executor().allow_parking();
        let dir = std::env::temp_dir().join(format!("scry-project-relaunch-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        cx.update(|cx| {
            gpui_kit::init(cx);
            cx.set_global(crate::settings::Settings::defaults());
            crate::theme::Theme::dark_2026().install(cx);
            crate::actions::bind_keys(cx);
        });
        let server = scry_server::Server::new(None);
        let link = crate::backend::test_link(&server);
        let open = |cx: &mut TestAppContext, state: Option<TabState>| {
            let backend = cx.update(|cx| crate::backend::test_remote_backend(link.clone(), &dir, cx));
            let window = cx.add_window(|window, cx| {
                let mut project = Project::new(backend, window, cx);
                match &state {
                    Some(state) => project.apply_tab_state(state, window, cx),
                    None => project.place_terminals(window, cx),
                }
                project
            });
            let project = window.root(cx).unwrap();
            let vcx = VisualTestContext::from_window(window.into(), cx);
            vcx.run_until_parked();
            (project, vcx)
        };

        // A terminal, split right (a second one) and down (a third), then a second tab.
        let (project, mut vcx) = open(cx, None);
        vcx.update(|window, cx| project.update(cx, |p, cx| p.split(Axis::Row, window, cx)));
        vcx.update(|window, cx| project.update(cx, |p, cx| p.split(Axis::Column, window, cx)));
        vcx.update(|window, cx| project.update(cx, |p, cx| p.new_tab(window, cx)));
        vcx.run_until_parked();
        let ids = |vcx: &mut VisualTestContext, project: &Entity<Project>| {
            vcx.update(|_, cx| {
                let p = project.read(cx);
                p.spaces.iter().map(|s| s.layout.groups().iter().map(|g| match p.group_by(*g).and_then(Group::item) {
                    Some(EditorItem::Terminal(t)) => t.read(cx).running_server_id(),
                    _ => None,
                }).collect::<Vec<_>>()).collect::<Vec<_>>()
            })
        };
        let before = ids(&mut vcx, &project);
        assert_eq!(before.iter().map(Vec::len).collect::<Vec<_>>(), [3, 1], "{before:?}");
        assert!(before.iter().flatten().all(Option::is_some), "server terminals: {before:?}");

        // Saved, detached (the window closes; the shells keep running), reopened from the save.
        let state = vcx.update(|_, cx| project.read(cx).tab_state(cx));
        vcx.update(|_, cx| project.update(cx, |p, cx| p.detach(cx)));
        drop(vcx);
        let (reopened, mut vcx) = open(cx, Some(state));
        let after = ids(&mut vcx, &reopened);
        assert_eq!(after, before, "the same terminals in the same splits and tabs");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn side_panes_grow_and_shrink_from_where_they_were() {
        use crate::motion::Motion;
        use std::time::Duration;
        assert_eq!(side_drawn(None, 280.0), 280.0, "settled");
        assert_eq!(side_drawn(Some(&(0.0, Motion::new(Duration::ZERO))), 280.0), 280.0, "done");
        // Just started hiding: still drawn at its old width.
        let hiding = (280.0, Motion::new(Duration::from_secs(60)));
        assert!((side_drawn(Some(&hiding), 0.0) - 280.0).abs() < 1.0);
    }

    #[gpui::test]
    fn an_old_session_gets_a_tab_per_item(cx: &mut TestAppContext) {
        let (project, mut vcx, dir) = project(cx, "old-session");
        std::fs::write(dir.join("a.rs"), "\n").unwrap();
        std::fs::write(dir.join("b.rs"), "\n").unwrap();
        let state = TabState { path: dir.clone(), files: vec!["a.rs".into(), "b.rs".into()], active_file: Some(1), ..Default::default() };
        vcx.update(|window, cx| project.update(cx, |p, cx| p.apply_tab_state(&state, window, cx)));
        let keys = pane_keys(&project, &mut vcx);
        assert_eq!(keys.len(), 3, "{keys:?}");
        assert_eq!((keys[0][0].as_str(), keys[1][0].as_str()), ("file:b.rs", "file:a.rs"));
        assert!(keys[2][0].starts_with("terminal:"), "the open terminal gets a tab: {keys:?}");
        assert_eq!(vcx.update(|_, cx| project.read(cx).active_space), 0, "the old active file's tab shows");
        drop(vcx);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[gpui::test]
    fn the_explorer_follows_into_and_out_of_repositories(cx: &mut TestAppContext) {
        let (project, mut vcx, dir) = project(cx, "follow");
        let settle = |vcx: &mut VisualTestContext| {
            for _ in 0..30 {
                vcx.run_until_parked();
                std::thread::sleep(std::time::Duration::from_millis(5));
            }
        };
        let dir = dir.canonicalize().unwrap();
        std::fs::create_dir_all(dir.join("src")).unwrap();
        std::fs::write(dir.join("src/lib.rs"), "\n").unwrap();
        let plain = std::env::temp_dir().join(format!("scry-follow-plain-{}", std::process::id())).canonicalize().unwrap_or_else(|_| {
            let p = std::env::temp_dir().join(format!("scry-follow-plain-{}", std::process::id()));
            std::fs::create_dir_all(&p).unwrap();
            p.canonicalize().unwrap()
        });
        std::fs::write(plain.join("note.txt"), "x").unwrap();
        settle(&mut vcx);
        assert_eq!(vcx.update(|_, cx| project.read(cx).repo.as_ref().map(|r| r.root().to_path_buf())), Some(dir.clone()));

        // Into a folder of the same repository: the tree moves, Source Control stays.
        vcx.update(|_, cx| project.update(cx, |p, cx| p.set_explorer_root(dir.join("src"), cx)));
        settle(&mut vcx);
        let (root, repo) = vcx.update(|_, cx| {
            let p = project.read(cx);
            (p.explorer.read(cx).root().to_path_buf(), p.repo.as_ref().map(|r| r.root().to_path_buf()))
        });
        assert_eq!((root, repo), (dir.join("src"), Some(dir.clone())));

        // Out of git: no repository, and the file list says so.
        vcx.update(|_, cx| project.update(cx, |p, cx| p.set_explorer_root(plain.clone(), cx)));
        settle(&mut vcx);
        let (repo, status) = vcx.update(|_, cx| {
            let p = project.read(cx);
            (p.repo.is_some(), p.status.is_some())
        });
        assert!(!repo && !status);
        // Opening a file there gives it an absolute tab path.
        vcx.update(|window, cx| project.update(cx, |p, cx| {
            let path = p.project_path(&plain.join("note.txt"));
            p.open_file_tab(path, false, None, false, window, cx)
        }));
        let key = vcx.update(|_, cx| project.read(cx).group().tabs.active_tab().unwrap().key.clone());
        assert_eq!(key, format!("file:{}", plain.join("note.txt").display()));

        // Back into the repository.
        vcx.update(|_, cx| project.update(cx, |p, cx| p.set_explorer_root(dir.clone(), cx)));
        settle(&mut vcx);
        assert!(vcx.update(|_, cx| project.read(cx).repo.is_some()));
        drop(vcx);
        let _ = std::fs::remove_dir_all(&dir);
        let _ = std::fs::remove_dir_all(&plain);
    }

    #[gpui::test]
    fn renaming_a_file_follows_its_tab_and_recent_entry(cx: &mut TestAppContext) {
        let (project, mut vcx, dir) = project(cx, "rename-tab");
        std::fs::write(dir.join("a.rs"), "fn main() {}\n").unwrap();
        vcx.update(|window, cx| {
            project.update(cx, |p, cx| p.open_file_tab("a.rs".into(), false, None, true, window, cx));
        });
        assert!(vcx.update(|_, cx| project.read(cx).recent_files.first().is_some_and(|p| p == "a.rs")));

        std::fs::rename(dir.join("a.rs"), dir.join("b.rs")).unwrap();
        vcx.update(|_, cx| project.update(cx, |p, cx| p.apply_move("a.rs", "b.rs", cx)));

        let (keys, paths, recent) = vcx.update(|_, cx| {
            let p = project.read(cx);
            let files = p.all_tabs().filter(|t| matches!(t.item, EditorItem::File(_)));
            let keys = files.map(|tab| tab.key.clone()).collect::<Vec<_>>();
            let paths = p.file_editors().map(|e| e.read(cx).path.clone()).collect::<Vec<_>>();
            (keys, paths, p.recent_files.clone())
        });
        assert_eq!(keys, ["file:b.rs"], "the tab key follows the file");
        assert_eq!(paths, ["b.rs"], "the editor follows the file");
        assert_eq!(recent, ["b.rs"], "Quick Open's recent list follows the file");
        drop(vcx);
        let _ = std::fs::remove_dir_all(&dir);
    }
}

/// A path with the home folder as `~` (the Explorer's title row, spec 7.1).
pub(crate) fn tilde(path: &Path) -> String {
    match std::env::var_os("HOME").map(PathBuf::from).and_then(|home| path.strip_prefix(&home).ok().map(Path::to_path_buf)) {
        Some(rest) if rest.as_os_str().is_empty() => "~".into(),
        Some(rest) => format!("~/{}", rest.display()),
        None => path.display().to_string(),
    }
}

/// An error's first line, cut to fit the status bar.
fn short(error: &str) -> String {
    let line = error.lines().next().unwrap_or_default();
    match line.char_indices().nth(80) {
        Some((cut, _)) => format!("{}…", &line[..cut]),
        None => line.to_string(),
    }
}
