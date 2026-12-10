//! One project tab: three pane cards (files | diff | agent) and the status bar (spec 4.1).
//! Stays alive while its tab is in the background.

use gpui::{
    AnyElement, Context, Div, Entity, FontWeight, IntoElement, MouseButton, MouseDownEvent, MouseMoveEvent,
    MouseUpEvent, Render, Task, Window, div, prelude::*, px,
};
use std::sync::Arc;

use futures::StreamExt as _;
use scry_core::{Change, FileDiff, FileStatus, Head, Side, Status, TabState, WatchEvent};

use crate::backend::{Backend, WatchGuard};
use crate::diff_view::{DiffContent, DiffData, DiffView, DiffViewEvent};
use crate::settings::Settings;
use crate::card_tabs;
use crate::terminal::{TerminalEvent, TerminalView};
use crate::editor_area::{TabLook, Tabs, active_after_removal, render_tab};
use crate::explorer::{Explorer, ExplorerEvent};
use crate::file_editor::{FileEditor, FileEditorEvent};
use crate::lsp::{LspEvent, LspManager};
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
/// Height of the terminal panel's tab bar.
const TITLE_ROW_HEIGHT: f32 = 30.0;

/// What an editor tab holds (spec 9.1).
pub enum EditorItem {
    File(Entity<FileEditor>),
    /// Diff tabs share the project's one diff view; activating one loads its change.
    Diff(Change),
    /// A file's change in a commit (from the Graph): read-only, shown in the same diff view.
    Commit { commit: String, change: Change },
}

/// What the left pane shows (spec 6.1).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LeftView {
    Explorer,
    SourceControl,
}

/// The file watcher's state, shown in the status bar.
#[derive(Clone, Debug, PartialEq)]
pub enum WatchState {
    Starting,
    Live,
    Error(String),
}

pub struct Project {
    pub backend: Backend,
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
    dragging: Option<Divider>,
    pub file_list: Entity<FileList>,
    pub explorer: Entity<Explorer>,
    pub left_view: LeftView,
    /// Tabs in the middle card.
    pub editor_tabs: Tabs<EditorItem>,
    /// Language servers for this project's file tabs.
    pub lsp: Entity<LspManager>,
    /// The window, for work that needs it after a background refresh (reloading open files).
    window: gpui::AnyWindowHandle,
    /// The selected file row, if any.
    pub selected: Option<Change>,
    pub diff_view: Entity<DiffView>,
    _diff_task: Option<Task<()>>,
    /// A refresh is running; another one was requested meanwhile.
    refreshing: bool,
    refresh_again: bool,
    /// Files the watcher saw change since the last refresh, flashed in the list after it.
    pending_flash: Vec<String>,
    _watcher: Option<WatchGuard>,
    _watch_task: Option<Task<()>>,
    /// Terminal tabs in the agent panel: the agent's shell first, then + shells and editors.
    pub terminals: Vec<Entity<TerminalView>>,
    pub active_terminal: usize,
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
}

impl Project {
    pub fn new(backend: Backend, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let mut project = Self {
            backend: backend.clone(),
            head: None,
            status: None,
            status_error: None,
            change_count: 0,
            has_unseen_activity: false,
            is_active: false,
            watch_state: WatchState::Starting,
            diff_mode: DiffMode::SideBySide,
            show_files: true,
            show_agent: true,
            files_width: 280.0,
            agent_width: 400.0,
            dragging: None,
            file_list: cx.new(FileList::new),
            explorer: cx.new(|cx| Explorer::new(backend.clone(), cx)),
            left_view: LeftView::SourceControl,
            editor_tabs: Tabs::default(),
            lsp: cx.new(|_| LspManager::new(backend.clone())),
            window: window.window_handle(),
            selected: None,
            diff_view: cx.new(DiffView::new),
            _diff_task: None,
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
            terminals: Vec::new(),
            active_terminal: 0,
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
        let agent_command = cx.global::<Settings>().config.agent_command.clone();
        // Terminals still running on the server in this folder come back (client-server.md 4.7);
        // otherwise the agent shell starts.
        let running = backend.take_running_terminals();
        if running.is_empty() {
            let agent = cx.new(|cx| TerminalView::new(backend.clone(), agent_command, cx));
            project.add_terminal(agent, cx);
        } else {
            for (i, id) in running.into_iter().enumerate() {
                let agent = agent_command.clone().filter(|_| i == 0);
                let terminal = cx.new(|cx| TerminalView::attach(backend.clone(), id, agent, cx));
                project.add_terminal(terminal, cx);
            }
            project.active_terminal = 0;
        }
        cx.subscribe_in(&project.file_list, window, |this, _, event, window, cx| match event {
            // A file row opens its diff in a preview tab; Enter / double-click keeps the tab.
            FileListEvent::SelectionChanged(Some(change)) => this.open_diff_tab(change.clone(), true, cx),
            FileListEvent::SelectionChanged(None) => {}
            // The automatic first pick shows a diff only when no tabs were restored.
            FileListEvent::AutoSelected(change) => {
                if this.editor_tabs.is_empty() {
                    this.open_diff_tab(change.clone(), true, cx);
                }
            }
            FileListEvent::Open(change) => this.open_diff_tab(change.clone(), false, cx),
            FileListEvent::OpenFile(change) => {
                if change.status == FileStatus::Deleted {
                    this.show_message(format!("{} was deleted; nothing to open", change.path), true, cx);
                } else {
                    this.open_file_tab(change.path.clone(), false, None, true, window, cx);
                }
            }
            FileListEvent::Stage(changes) => this.run_git_action(this.backend.stage(changes.clone()), cx),
            FileListEvent::Unstage(changes) => this.run_git_action(this.backend.unstage(changes.clone()), cx),
            FileListEvent::Discard(changes) => this.run_git_action(this.backend.discard(changes.clone()), cx),
            FileListEvent::Commit { message, stage_all, mode } => this.commit(message.clone(), *stage_all, *mode, cx),
            FileListEvent::Notice(text) => this.show_message(text.clone(), false, cx),
            FileListEvent::GenerateMessage => this.generate_commit_message(cx),
            FileListEvent::LoadCommitFiles(id) => this.load_commit_files(id.clone(), cx),
            FileListEvent::OpenCommitFile { commit, change } => this.open_commit_tab(commit.clone(), change.clone(), cx),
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
        cx.subscribe_in(&project.explorer, window, |this, _, event, window, cx| match event {
            ExplorerEvent::Selected(path) => this.open_file_tab(path.clone(), true, None, false, window, cx),
            ExplorerEvent::Open(path) => this.open_file_tab(path.clone(), false, None, true, window, cx),
            // A kept tab for now; a real side group comes with split editors (spec 9.8).
            ExplorerEvent::OpenToSide(path) => this.open_file_tab(path.clone(), false, None, true, window, cx),
            ExplorerEvent::Reveal(path) => {
                let root = this.backend.root();
                let target = if path.is_empty() { root.to_path_buf() } else { root.join(path) };
                if let Err(error) = crate::backend::reveal(&target) {
                    this.show_message(error, true, cx);
                }
            }
            ExplorerEvent::Create { parent, name, folder } => {
                let (parent, name, folder) = (parent.clone(), name.clone(), *folder);
                let handle = this.window;
                let task = this.backend.create(parent, name, folder);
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
                                    this.open_file_tab(path.clone(), false, None, true, window, cx);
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
                let task = this.backend.rename(path.clone(), name);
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
                let task = this.backend.trash(path.clone());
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
                let task = this.backend.copy_path(from, into);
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
        cx.subscribe_in(&project.diff_view, window, |this, _, event, window, cx| match event {
            // Double-click / Enter on a diff line: the file in a tab at that line.
            DiffViewEvent::OpenAt(line) => {
                if let Some(change) = this.selected.clone().filter(|c| c.status != FileStatus::Deleted) {
                    this.open_file_tab(change.path, false, Some(*line), true, window, cx);
                }
            }
            DiffViewEvent::Message(text, error) => this.show_message(text.clone(), *error, cx),
        })
        .detach();
        // The breadcrumb's "change n of m" follows the diff view.
        cx.observe(&project.diff_view, |_, _, cx| cx.notify()).detach();
        project.start_watching(cx);
        project.refresh(cx);
        project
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

    /// Starts the file watcher; each relevant change triggers a refresh (spec 6.3).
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

    fn start_watching(&mut self, cx: &mut Context<Self>) {
        let mut rx = match self.backend.watch() {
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

    /// Reloads the branch, `git status` and the selected file's diff on a background thread.
    /// Requests that arrive while a refresh runs are merged into one follow-up refresh.
    // MARK: Editor tabs (spec 9.1)

    // MARK: Graph and Generate Commit Message (spec 6.5, 6.7)

    /// A file's change in a commit, in a preview tab.
    fn open_commit_tab(&mut self, commit: String, change: Change, cx: &mut Context<Self>) {
        let key = format!("commit:{commit}:{}", change.path);
        self.editor_tabs.open(key, true, || EditorItem::Commit { commit, change });
        self.after_tab_change(cx);
    }

    /// An expanded Graph commit: list its files in the background.
    fn load_commit_files(&mut self, id: String, cx: &mut Context<Self>) {
        let task = self.backend.commit_files(id.clone());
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
        let setting = cx.global::<Settings>().config.commit_message_command.clone();
        let task = self.backend.generate_commit_message(setting);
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

    /// Opens a change's diff in a tab (a preview tab unless `preview` is false).
    fn open_diff_tab(&mut self, change: Change, preview: bool, cx: &mut Context<Self>) {
        let key = format!("diff:{:?}:{}", change.group, change.path);
        let item = change.clone();
        let index = self.editor_tabs.open(key, preview, || EditorItem::Diff(item));
        // The status may have moved on (e.g. M to A); keep the tab's change current.
        self.editor_tabs.tabs[index].item = EditorItem::Diff(change);
        self.after_tab_change(cx);
    }

    /// Opens a repo-relative file in a tab, optionally at a 1-based line and focused.
    pub fn open_file_tab(&mut self, path: String, preview: bool, line: Option<usize>, focus: bool, window: &mut Window, cx: &mut Context<Self>) {
        let key = format!("file:{path}");
        let backend = self.backend.clone();
        let mut created = None;
        let index = self.editor_tabs.open(key, preview, || {
            let lsp = Some(self.lsp.downgrade());
            let editor = cx.new(|cx| FileEditor::new(backend.clone(), path.clone(), lsp, window, cx));
            created = Some(editor.clone());
            EditorItem::File(editor)
        });
        if let Some(editor) = created {
            self.watch_file_editor(&editor, window, cx);
            // Diagnostics the server already published for this file.
            let uri = scry_core::lsp::file_uri(editor.read(cx).abs_path());
            self.apply_diagnostics(&uri, cx);
        }
        self.after_tab_change(cx);
        if let EditorItem::File(editor) = &self.editor_tabs.tabs[index].item {
            let editor = editor.clone();
            if let Some(line) = line {
                editor.update(cx, |e, cx| e.go_to_line(line, window, cx));
            }
            if focus {
                editor.update(cx, |e, cx| e.focus(window, cx));
            }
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
            FileEditorEvent::Close => {
                if let Some(index) = this.tab_of(editor) {
                    this.close_editor_tab(index, window, cx);
                }
            }
            FileEditorEvent::Cycle(forward) => this.cycle_editor_tabs(*forward, window, cx),
            // A definition in another file (inside the repo or not, e.g. the standard library).
            FileEditorEvent::OpenLocation { path, line, character } => {
                let root = this.backend.root();
                let relative = path.strip_prefix(root).map(|p| p.to_string_lossy().into_owned()).unwrap_or_else(|_| path.to_string_lossy().into_owned());
                this.open_file_tab(relative.clone(), false, None, true, window, cx);
                if let Some(index) = this.editor_tabs.position(&format!("file:{relative}"))
                    && let EditorItem::File(editor) = &this.editor_tabs.tabs[index].item
                {
                    let (line, character) = (*line, *character);
                    editor.clone().update(cx, |e, cx| e.go_to(line, character, window, cx));
                }
            }
            FileEditorEvent::OpenFile(path) => {
                let path = std::path::Path::new(path);
                let relative = path.strip_prefix(this.backend.root()).unwrap_or(path).to_string_lossy().into_owned();
                if this.backend.is_file(&relative) {
                    this.open_file_tab(relative, false, None, true, window, cx);
                } else {
                    this.show_message(format!("Can't open {relative}"), true, cx);
                }
            }
            // Editing keeps a preview tab.
            FileEditorEvent::Edited => {
                if let Some(index) = this.tab_of(&editor).filter(|&i| this.editor_tabs.tabs[i].preview) {
                    this.editor_tabs.pin(index);
                    cx.notify();
                }
            }
        })
        .detach();
    }

    fn tab_of(&self, editor: &Entity<FileEditor>) -> Option<usize> {
        self.editor_tabs.tabs.iter().position(|t| matches!(&t.item, EditorItem::File(e) if e == editor))
    }

    /// Moves a file or folder into the folder `into` (a cut's Paste, or a drag and drop in the
    /// Explorer, spec 7.2), then follows it everywhere.
    fn move_entry(&mut self, from: String, into: String, cx: &mut Context<Self>) {
        let task = self.backend.move_path(from.clone(), into);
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
        let task = self.backend.copy_external(paths, into);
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

    /// A file or folder was renamed or moved on disk: follow it in the open tabs, the diff
    /// selection, the recent files and the Explorer (commit diffs stay pinned to their commit).
    fn apply_move(&mut self, from: &str, to: &str, cx: &mut Context<Self>) {
        if from == to {
            return;
        }
        let moved = |path: &str| -> Option<String> {
            if path == from {
                Some(to.to_string())
            } else {
                path.strip_prefix(from).filter(|rest| rest.starts_with('/')).map(|rest| format!("{to}{rest}"))
            }
        };
        for path in &mut self.recent_files {
            if let Some(new) = moved(path) {
                *path = new;
            }
        }
        if let Some(change) = &mut self.selected
            && let Some(path) = moved(&change.path)
        {
            change.path = path;
        }
        for tab in &mut self.editor_tabs.tabs {
            match &mut tab.item {
                EditorItem::File(editor) => {
                    let path = editor.read(cx).path.clone();
                    if let Some(new) = moved(&path) {
                        editor.update(cx, |editor, cx| editor.renamed(new.clone(), cx));
                        tab.key = format!("file:{new}");
                    }
                }
                EditorItem::Diff(change) => {
                    if let Some(new) = moved(&change.path) {
                        change.path = new.clone();
                        tab.key = format!("diff:{:?}:{new}", change.group);
                    }
                }
                EditorItem::Commit { .. } => {}
            }
        }
        self.explorer.update(cx, |explorer, cx| explorer.note_moved(from, to, cx));
        self.explorer.update(cx, |explorer, cx| explorer.reveal(to, cx));
        self.refresh(cx);
        cx.notify();
    }

    /// The active tab changed: load a diff tab's change, or reveal a file tab's file.
    fn after_tab_change(&mut self, cx: &mut Context<Self>) {
        let path = match self.editor_tabs.active_tab().map(|t| &t.item) {
            Some(EditorItem::Diff(change)) => {
                let change = change.clone();
                let path = change.path.clone();
                if self.selected.as_ref() != Some(&change) {
                    self.select(Some(change), cx);
                }
                Some(path)
            }
            Some(EditorItem::File(editor)) => {
                self.selected = None;
                self._diff_task = None;
                let path = editor.read(cx).path.clone();
                self.recent_files.retain(|p| *p != path);
                self.recent_files.insert(0, path.clone());
                self.recent_files.truncate(crate::quick_open::MAX_RECENT);
                Some(path)
            }
            // A commit's diff never changes: loaded once, not followed by refreshes.
            Some(EditorItem::Commit { commit, change }) => {
                let (commit, change) = (commit.clone(), change.clone());
                self.selected = None;
                self.diff_view.update(cx, |view, cx| view.set_content(DiffContent::Loading, cx));
                let path = change.path.clone();
                let contents = self.backend.commit_contents(commit, change.clone());
                self.load_diff_from(change, false, contents, cx);
                Some(path)
            }
            None => {
                self.select(None, cx);
                None
            }
        };
        if let Some(path) = path {
            self.explorer.update(cx, |explorer, cx| explorer.reveal(&path, cx));
        }
        cx.notify();
    }

    fn activate_editor_tab(&mut self, index: usize, window: &mut Window, cx: &mut Context<Self>) {
        if index < self.editor_tabs.tabs.len() {
            self.editor_tabs.active = Some(index);
            self.after_tab_change(cx);
            self.focus_editor_area(window, cx);
        }
    }

    /// ⌃Tab / ⌃⇧Tab.
    pub fn cycle_editor_tabs(&mut self, forward: bool, window: &mut Window, cx: &mut Context<Self>) {
        if self.editor_tabs.cycle(forward).is_some() {
            self.after_tab_change(cx);
            self.focus_editor_area(window, cx);
        }
    }

    /// Closes a tab; an unsaved file asks Save / Don't Save / Cancel first.
    pub fn close_editor_tab(&mut self, index: usize, window: &mut Window, cx: &mut Context<Self>) {
        let Some(tab) = self.editor_tabs.tabs.get(index) else { return };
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
                    if answer <= 1 && let Some(index) = this.tab_of(&editor) {
                        this.finish_close(index, window, cx);
                    }
                })
                .ok();
            })
            .detach();
            return;
        }
        self.finish_close(index, window, cx);
    }

    fn finish_close(&mut self, index: usize, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(EditorItem::File(editor)) = self.editor_tabs.tabs.get(index).map(|t| &t.item) {
            editor.update(cx, |e, _| e.discard_unsaved());
            let abs = editor.read(cx).abs_path().to_path_buf();
            self.lsp.update(cx, |m, _| m.close(&abs));
        }
        self.editor_tabs.close(index);
        self.after_tab_change(cx);
        self.focus_editor_area(window, cx);
    }

    /// ⌘W: closes the active editor tab. `false` when there's none (the project tab closes).
    pub fn close_active_editor(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        match self.editor_tabs.active {
            Some(index) => {
                self.close_editor_tab(index, window, cx);
                true
            }
            None => false,
        }
    }

    /// ⌘S on the active file tab.
    pub fn save_active(&mut self, cx: &mut Context<Self>) {
        if let Some(EditorItem::File(editor)) = self.editor_tabs.active_tab().map(|t| &t.item) {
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

    /// Focuses the active tab's content (Tab from the lists).
    pub fn focus_editor_area(&self, window: &mut Window, cx: &mut Context<Self>) {
        match self.editor_tabs.active_tab().map(|t| &t.item) {
            Some(EditorItem::File(editor)) => editor.update(cx, |e, cx| e.focus(window, cx)),
            _ => self.diff_view.update(cx, |v, cx| v.focus(window, cx)),
        }
    }

    /// After a refresh: open files reload when changed on disk; unsaved ones ask first (their
    /// `DiskConflict`).
    fn check_open_files(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let editors: Vec<Entity<FileEditor>> = self
            .editor_tabs
            .tabs
            .iter()
            .filter_map(|t| match &t.item {
                EditorItem::File(e) => Some(e.clone()),
                EditorItem::Diff(_) | EditorItem::Commit { .. } => None,
            })
            .collect();
        for editor in editors {
            editor.update(cx, |e, cx| e.check_disk(window, cx));
        }
    }

    // MARK: Source control actions (spec 6.4, 6.6)

    /// Waits for a stage / unstage / discard running off the UI thread, then refreshes the list
    /// straight away (the watcher would notice too, a little later). Failures show git's message.
    fn run_git_action(&mut self, task: Task<Result<(), String>>, cx: &mut Context<Self>) {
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
        self.file_list.update(cx, |list, cx| list.set_committing(true, cx));
        let backend = self.backend.clone();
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

    pub fn refresh(&mut self, cx: &mut Context<Self>) {
        if self.refreshing {
            self.refresh_again = true;
            return;
        }
        self.refreshing = true;
        let backend = self.backend.clone();
        // The file tree is only listed while the Explorer is on screen.
        let want_files = self.left_view == LeftView::Explorer;
        cx.spawn(async move |this, cx| {
            let files = if want_files { Some(backend.files().await) } else { None };
            let graph = backend.log().await.unwrap_or_default();
            let head = backend.head().await.ok();
            let status = backend.status().await;
            this.update(cx, |this, cx| {
                this.head = head;
                this.file_list.update(cx, |list, cx| list.set_graph(graph, cx));
                if let Some(files) = files {
                    this.explorer.update(cx, |explorer, cx| explorer.set_files(files, cx));
                }
                match status {
                    Ok(status) => {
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
                        this.explorer.update(cx, |explorer, cx| explorer.set_status(&status, cx));
                        this.status = Some(status);
                        this.status_error = None;
                    }
                    Err(error) => {
                        let message = error;
                        this.file_list.update(cx, |list, cx| list.set_error(message.clone(), cx));
                        this.status_error = Some(message);
                    }
                }
                // The selected file may have changed on disk even if its status didn't.
                if let Some(change) = this.selected.clone() {
                    this.load_diff(change, true, cx);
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

    /// A file row was selected: load both sides and diff them in the background.
    fn select(&mut self, change: Option<Change>, cx: &mut Context<Self>) {
        self.selected = change.clone();
        match change {
            Some(change) => {
                self.diff_view.update(cx, |view, cx| view.set_content(DiffContent::Loading, cx));
                self.load_diff(change, false, cx);
            }
            None => {
                self._diff_task = None;
                self.diff_view.update(cx, |view, cx| view.set_content(DiffContent::Empty, cx));
            }
        }
        cx.notify();
    }

    /// Diffs `change` in the background. A live `update` keeps the diff view's scroll position.
    fn load_diff(&mut self, change: Change, update: bool, cx: &mut Context<Self>) {
        let contents = self.backend.contents(change.clone());
        self.load_diff_from(change, update, contents, cx);
    }

    /// Diffs `change` with the two sides `contents` reads (the working tree and index, or a commit).
    fn load_diff_from(
        &mut self,
        change: Change,
        update: bool,
        contents: Task<scry_core::Contents>,
        cx: &mut Context<Self>,
    ) {
        self._diff_task = Some(cx.spawn(async move |this, cx| {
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
                this.diff_view.update(cx, |view, cx| {
                    if update {
                        view.update_content(content, cx)
                    } else {
                        view.set_content(content, cx)
                    }
                });
            })
            .ok();
        }));
    }

    /// ⌘E (Enter / o in the diff): the selected change's file in a kept file tab at the diff's
    /// current line, focused (spec 9.1).
    pub fn open_selected(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(change) = self.selected.clone() else {
            if !matches!(self.editor_tabs.active_tab().map(|t| &t.item), Some(EditorItem::File(_))) {
                self.show_message("Select a file to open it".into(), true, cx);
            }
            return;
        };
        if change.status == FileStatus::Deleted {
            self.show_message(format!("{} was deleted; nothing to open", change.path), true, cx);
            return;
        }
        let line = self.diff_view.read(cx).current_line();
        self.open_file_tab(change.path, false, line, true, window, cx);
    }

    /// Adds a terminal session to the agent panel and makes it the visible one.
    fn add_terminal(&mut self, terminal: Entity<TerminalView>, cx: &mut Context<Self>) {
        self.watch_terminal(terminal.clone(), cx);
        self.terminals.push(terminal);
        self.active_terminal = self.terminals.len() - 1;
        cx.notify();
    }

    /// Redraws the tab bar when a title changes (terminal output redraws just the terminal view).
    fn watch_terminal(&mut self, terminal: Entity<TerminalView>, cx: &mut Context<Self>) {
        cx.subscribe(&terminal, |_, _, event, cx| match event {
            TerminalEvent::TitleChanged => cx.notify(),
        })
        .detach();
    }

    /// Opens a new plain login shell in the panel (spec 12.2).
    pub fn new_terminal(&mut self, cx: &mut Context<Self>) {
        let terminal = cx.new(|cx| TerminalView::new_shell(self.backend.clone(), cx));
        self.add_terminal(terminal, cx);
    }

    /// Closes a terminal tab, killing its process. The last tab is replaced by a fresh agent shell
    /// rather than leaving the pane empty.
    pub fn close_terminal(&mut self, index: usize, cx: &mut Context<Self>) {
        if index >= self.terminals.len() {
            return;
        }
        self.terminals[index].update(cx, |t, _| t.kill());
        if self.terminals.len() == 1 {
            let agent_command = cx.global::<Settings>().config.agent_command.clone();
            let terminal = cx.new(|cx| TerminalView::new(self.backend.clone(), agent_command, cx));
            self.terminals[0] = terminal.clone();
            self.active_terminal = 0;
            terminal.update(cx, |t, cx| t.focus_next_render(cx));
            self.watch_terminal(terminal, cx);
            cx.notify();
            return;
        }
        let was_active = index == self.active_terminal;
        self.terminals.remove(index);
        self.active_terminal = active_after_removal(self.active_terminal, index);
        if was_active {
            // The focused terminal is gone: keep typing in the one that takes its place.
            self.active_terminal_view().clone().update(cx, |t, cx| t.focus_next_render(cx));
        }
        cx.notify();
    }

    /// What closing would end: the shells running on a server, and the unsaved files (5.2).
    pub fn work_in_progress(&self, cx: &gpui::App) -> (usize, usize) {
        let terminals = self.terminals.iter().filter(|t| t.read(cx).running_server_id().is_some()).count();
        let unsaved = self.file_editors().filter(|e| e.read(cx).is_dirty()).count();
        (terminals, unsaved)
    }

    fn file_editors(&self) -> impl Iterator<Item = &Entity<FileEditor>> {
        self.editor_tabs.tabs.iter().filter_map(|t| match &t.item {
            EditorItem::File(editor) => Some(editor),
            EditorItem::Diff(_) | EditorItem::Commit { .. } => None,
        })
    }

    /// The project tab is closing but its work goes on (5.2): the shells keep running and the
    /// unsaved text stays on the server, both picked up when the folder is opened again.
    pub fn detach(&mut self, cx: &mut Context<Self>) {
        let terminals = self.terminals.iter().filter_map(|t| t.read(cx).running_server_id()).collect();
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
        for terminal in &self.terminals {
            terminal.update(cx, |t, _| t.kill());
        }
        for tab in &self.editor_tabs.tabs {
            if let EditorItem::File(editor) = &tab.item {
                editor.update(cx, |e, _| e.discard_unsaved());
            }
        }
    }

    /// Selects the tab showing `terminal` (if it's still open) and focuses it.
    fn select_terminal(&mut self, terminal: &Entity<TerminalView>, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(index) = self.terminals.iter().position(|t| t == terminal) {
            self.active_terminal = index;
            terminal.update(cx, |v, cx| v.focus(window, cx));
            cx.notify();
        }
    }

    fn active_terminal_view(&self) -> &Entity<TerminalView> {
        &self.terminals[self.active_terminal.min(self.terminals.len() - 1)]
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
        let root = self.backend.root().to_path_buf();
        let previous = self.editor_tabs.active_tab().map(|t| t.key.clone());
        let mut changed = 0;
        for (uri, edits) in &files {
            let Some(path) = scry_core::lsp::uri_path(uri) else { continue };
            if !self.backend.is_file(&path) {
                continue;
            }
            let relative = path.strip_prefix(&root).map(|p| p.to_string_lossy().into_owned()).unwrap_or_else(|_| path.to_string_lossy().into_owned());
            self.open_file_tab(relative.clone(), false, None, false, window, cx);
            if let Some(index) = self.editor_tabs.position(&format!("file:{relative}"))
                && let EditorItem::File(editor) = &self.editor_tabs.tabs[index].item
                && editor.clone().update(cx, |e, cx| e.apply_edits(edits, encoding, window, cx))
            {
                changed += 1;
            }
        }
        // Back to the tab the change started from.
        if let Some(index) = previous.and_then(|key| self.editor_tabs.position(&key)) {
            self.activate_editor_tab(index, window, cx);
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
        for tab in &self.editor_tabs.tabs {
            if let EditorItem::File(editor) = &tab.item
                && scry_core::lsp::file_uri(editor.read(cx).abs_path()) == uri
            {
                editor.update(cx, |e, cx| e.set_diagnostics(&diagnostics, cx));
            }
        }
        cx.notify();
    }

    pub fn settings_changed(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        // Server settings may have changed: restart them (open files reconnect).
        self.lsp.update(cx, |m, cx| m.restart_all(cx));
        for tab in &self.editor_tabs.tabs {
            if let EditorItem::File(editor) = &tab.item {
                editor.update(cx, |e, cx| e.settings_changed(window, cx));
            }
        }
        self.file_list.update(cx, |_, cx| cx.notify());
        self.diff_view.update(cx, |_, cx| cx.notify());
        for terminal in self.terminals.clone() {
            terminal.update(cx, |_, cx| cx.notify());
        }
        cx.notify();
    }

    pub fn tab_state(&self, cx: &gpui::App) -> TabState {
        TabState {
            host: self.backend.host().map(str::to_string),
            path: self.backend.root().to_path_buf(),
            inline: self.diff_mode == DiffMode::Inline,
            show_files: self.show_files,
            show_agent: self.show_agent,
            files_width: self.files_width,
            agent_width: self.agent_width,
            tree: self.file_list.read(cx).is_tree(),
            explorer: self.left_view == LeftView::Explorer,
            files: self.open_file_paths(cx),
            recent: self.recent_files.clone(),
            active_file: self.editor_tabs.active_tab().and_then(|t| match &t.item {
                EditorItem::File(editor) => self.open_file_paths(cx).iter().position(|p| *p == editor.read(cx).path),
                EditorItem::Diff(_) | EditorItem::Commit { .. } => None,
            }),
        }
    }

    /// Kept file tabs (not previews), for the session.
    fn open_file_paths(&self, cx: &gpui::App) -> Vec<String> {
        self.editor_tabs
            .tabs
            .iter()
            .filter(|t| !t.preview)
            .filter_map(|t| match &t.item {
                EditorItem::File(editor) => Some(editor.read(cx).path.clone()),
                EditorItem::Diff(_) | EditorItem::Commit { .. } => None,
            })
            .collect()
    }

    /// Restores a saved layout.
    pub fn apply_tab_state(&mut self, state: &TabState, window: &mut Window, cx: &mut Context<Self>) {
        self.show_files = state.show_files;
        self.show_agent = state.show_agent;
        self.files_width = state.files_width.clamp(MIN_FILES, MAX_FILES);
        self.agent_width = state.agent_width.clamp(MIN_AGENT, MAX_AGENT);
        self.set_diff_mode(if state.inline { DiffMode::Inline } else { DiffMode::SideBySide }, cx);
        self.file_list.update(cx, |list, cx| list.set_tree(state.tree, cx));
        self.set_left_view(if state.explorer { LeftView::Explorer } else { LeftView::SourceControl }, cx);
        // Saved file tabs that still exist.
        let backend = self.backend.clone();
        for path in state.files.iter().filter(|p| backend.is_file(p)) {
            self.open_file_tab(path.clone(), false, None, false, window, cx);
        }
        if let Some(path) = state.active_file.and_then(|i| state.files.get(i))
            && let Some(index) = self.editor_tabs.position(&format!("file:{path}"))
        {
            self.editor_tabs.active = Some(index);
            self.after_tab_change(cx);
        }
        // Opening the tabs above reordered the list; the saved order wins (the active file first).
        let mut recent: Vec<String> = state.recent.iter().filter(|p| backend.is_file(p)).cloned().collect();
        if let Some(active) = self.active_file_path(cx) {
            recent.retain(|p| *p != active);
            recent.insert(0, active);
        }
        if !recent.is_empty() {
            self.recent_files = recent;
        }
    }

    // MARK: Quick Open

    /// The active tab's file, if it's a file tab.
    fn active_file_path(&self, cx: &gpui::App) -> Option<String> {
        match self.editor_tabs.active_tab().map(|t| &t.item) {
            Some(EditorItem::File(editor)) => Some(editor.read(cx).path.clone()),
            _ => None,
        }
    }

    fn active_file_editor(&self) -> Option<Entity<FileEditor>> {
        match self.editor_tabs.active_tab().map(|t| &t.item) {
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
        // Re-list the work tree's files (gitignored ones left out) in the background.
        let task = self.backend.files();
        let weak_view = view.downgrade();
        self._quick_open_tasks = vec![cx.spawn(async move |this, cx| {
            let files = task.await.map(|entries| entries.into_iter().filter(|e| !e.ignored && !e.is_dir).map(|e| e.path).collect::<Vec<_>>());
            let Ok(files) = files else { return };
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

    /// ⌘`: into the agent terminal, or back to the file list if it's already there.
    pub fn toggle_terminal_focus(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.active_terminal_view().read(cx).is_focused(window) {
            self.focus_file_list(window, cx);
        } else {
            if !self.show_agent {
                self.show_agent = true;
                cx.notify();
            }
            self.active_terminal_view().update(cx, |v, cx| v.focus(window, cx));
        }
    }

    /// Tab: file list ⇄ diff.
    /// Tab: between the left list and the editor area.
    pub fn focus_other_pane(&self, window: &mut Window, cx: &mut Context<Self>) {
        if self.diff_view.read(cx).is_focused(window) {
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
        }
    }

    /// Switches the left pane (tabs, ⇧⌘E / ⌃⇧G), showing it if hidden, and focuses its list.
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
        self.diff_view.update(cx, |view, cx| view.set_mode(mode, cx));
        cx.notify();
    }

    /// ⌘B: shows or hides the left pane. Hiding it while it has focus moves focus to the editor.
    pub fn toggle_files(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let had_focus = self.show_files
            && (self.file_list.read(cx).contains_focus(window, cx) || self.explorer.read(cx).is_focused(window));
        self.show_files = !self.show_files;
        if had_focus {
            self.focus_editor_area(window, cx);
        }
        cx.notify();
    }

    /// ⌥⌘B: shows or hides the agent pane, like [`Self::toggle_files`].
    pub fn toggle_agent(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let had_focus = self.show_agent && self.terminals.iter().any(|t| t.read(cx).is_focused(window));
        self.show_agent = !self.show_agent;
        if had_focus {
            self.focus_editor_area(window, cx);
        }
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
                .child(self.render_files(&theme, cx))
                .child(gap_handle("files-gap", cx.listener(|this, _: &MouseDownEvent, _, _| {
                    this.dragging = Some(Divider::Files)
                })));
        }
        cards = cards.child(self.render_diff(&theme, cx));
        if show_agent {
            cards = cards
                .child(gap_handle("agent-gap", cx.listener(|this, _: &MouseDownEvent, _, _| {
                    this.dragging = Some(Divider::Agent)
                })))
                .child(self.render_agent(&theme, cx));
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
            .on_mouse_up(MouseButton::Left, cx.listener(|this, _: &MouseUpEvent, _, _| this.dragging = None))
            .child(cards)
            .child(self.render_status_bar(&theme, cx))
    }
}

impl Project {
    fn render_files(&self, theme: &Theme, cx: &mut Context<Self>) -> impl IntoElement {
        // Left pane tabs: a card tab bar (spec 4.6), the active tab in the pane's colour.
        let share = ((self.files_width - card_tabs::END_PADDING) / 2.).max(60.);
        let tab = |index: usize, glyph: &'static str, title: &'static str, view: LeftView, cx: &mut Context<Self>| {
            let active = self.left_view == view;
            let after_active = index > 0 && self.left_view != view;
            let fg: gpui::Hsla = if active { theme.tab_active_fg.into() } else { theme.tab_inactive_fg.into() };
            card_tabs::tab(("left-tab", index), card_tabs::Place { index, active, after_active }, theme.card_bg, theme)
                .pr(px(10.))
                .max_w(px(share))
                .min_w_0()
                .text_size(px(12.))
                .text_color(fg)
                .when(!active, |d| d.hover(|s| s.text_color(theme.tab_active_fg)))
                .child(icon(glyph, 16.).text_color(fg))
                .child(card_tabs::title(title).flex_initial())
                .on_click(cx.listener(move |this, _, window, cx| this.show_left_view(view, window, cx)))
                .into_any_element()
        };
        let tab_bar = card_tabs::bar(theme)
            .overflow_hidden()
            .child(tab(0, icons::FILES, "Explorer", LeftView::Explorer, cx))
            .child(tab(1, icons::SOURCE_CONTROL, "Source Control", LeftView::SourceControl, cx));
        // The left pane's text is 1 px smaller than the rest of the UI (spec 4.6).
        let card = card(theme).w(px(self.files_width)).flex_none().text_size(px(12.)).child(tab_bar);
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
        }
    }

    /// The middle card: editor tabs, the active tab's breadcrumb, then its content.
    fn render_diff(&self, theme: &Theme, cx: &mut Context<Self>) -> impl IntoElement {
        let card = card(theme).bg(theme.editor).flex_1().min_w_0();
        if self.editor_tabs.is_empty() {
            return card.child(cached(self.diff_view.clone())); // "No file selected"
        }
        let tab_bar = self.render_editor_tab_bar(theme, cx);
        let is_diff = matches!(self.editor_tabs.active_tab().map(|t| &t.item), Some(EditorItem::Diff(_) | EditorItem::Commit { .. }));
        let position = if is_diff { self.diff_view.read(cx).change_position() } else { None };
        let breadcrumb = div()
            .flex()
            .flex_none()
            .items_center()
            .h(px(26.))
            .px_3()
            .gap_1()
            .text_size(px(12.))
            .text_color(theme.description)
            .child(self.name())
            .children(self.breadcrumb_parts(theme, cx))
            .child(div().flex_1())
            .when_some(position, |d, (current, total)| d.child(div().pr_1().child(format!("{current} of {total}"))))
            .when(is_diff, |d| {
                d.child(
                    div()
                        .id("previous-change")
                        .child(icon_button(theme, icons::CHEVRON_LEFT, position.is_some()))
                        .on_click(cx.listener(|this, _, _, cx| this.diff_view.update(cx, |v, cx| v.previous_change(cx)))),
                )
                .child(
                    div()
                        .id("next-change")
                        .child(icon_button(theme, icons::CHEVRON_RIGHT, position.is_some()))
                        .on_click(cx.listener(|this, _, _, cx| this.diff_view.update(cx, |v, cx| v.next_change(cx)))),
                )
            });
        let content = match self.editor_tabs.active_tab().map(|t| &t.item) {
            // Not cached: the editor's popups (completion, hover, code actions) are placed from the
            // caret's position in the current frame, which a cached view would reuse stale.
            Some(EditorItem::File(editor)) => div().flex().flex_col().flex_1().min_h_0().min_w_0().child(editor.clone()).into_any_element(),
            _ => cached(self.diff_view.clone()).into_any_element(),
        };
        card.child(tab_bar).child(breadcrumb).child(content)
    }

    /// The editor tab bar (a card tab bar, spec 4.6).
    fn render_editor_tab_bar(&self, theme: &Theme, cx: &mut Context<Self>) -> AnyElement {
        let mut tabs = div()
            .id("editor-tabs")
            .flex()
            .flex_row()
            .items_start()
            .h_full()
            .min_w_0()
            .flex_shrink_1()
            .pr(px(card_tabs::END_PADDING))
            .overflow_x_scroll();
        for (index, tab) in self.editor_tabs.tabs.iter().enumerate() {
            let active = self.editor_tabs.active == Some(index);
            let place = card_tabs::Place { index, active, after_active: index > 0 && self.editor_tabs.active == Some(index - 1) };
            let look = match &tab.item {
                EditorItem::File(editor) => {
                    let editor = editor.read(cx);
                    TabLook {
                        title: editor.name().to_string(),
                        glyph: icons::for_file(&editor.path),
                        glyph_color: None,
                        title_color: None,
                        preview: tab.preview,
                        dirty: editor.is_dirty(),
                        deleted: editor.deleted,
                    }
                }
                EditorItem::Diff(change) => TabLook {
                    title: format!("{} ({})", change.path.rsplit('/').next().unwrap_or(&change.path), match change.group {
                        scry_core::Group::Staged => "Index",
                        _ => "Working Tree",
                    }),
                    glyph: icons::DIFF_SINGLE,
                    glyph_color: None,
                    title_color: Some(status_color(theme, change.status).into()),
                    preview: tab.preview,
                    dirty: false,
                    deleted: false,
                },
                EditorItem::Commit { commit, change } => TabLook {
                    title: format!("{} ({})", change.path.rsplit('/').next().unwrap_or(&change.path), &commit[..commit.len().min(7)]),
                    glyph: icons::GIT_COMMIT,
                    glyph_color: None,
                    title_color: Some(status_color(theme, change.status).into()),
                    preview: tab.preview,
                    dirty: false,
                    deleted: false,
                },
            };
            let key = tab.key.clone();
            let this = cx.entity().downgrade();
            let close_this = this.clone();
            let close_key = key.clone();
            tabs = tabs.child(render_tab(
                place,
                look,
                theme,
                move |event, window, cx| {
                    // Look the tab up by key: tabs may have moved since this frame was drawn.
                    this.update(cx, |this, cx| {
                        if let Some(index) = this.editor_tabs.position(&key) {
                            if event.click_count() == 2 {
                                this.editor_tabs.pin(index);
                            }
                            this.activate_editor_tab(index, window, cx);
                        }
                    })
                    .ok();
                },
                move |window, cx| {
                    close_this
                        .update(cx, |this, cx| {
                            if let Some(index) = this.editor_tabs.position(&close_key) {
                                this.close_editor_tab(index, window, cx);
                            }
                        })
                        .ok();
                },
            ));
        }
        card_tabs::bar(theme)
            .child(tabs)
            .child(div().flex_1())
            .children(self.editor_tab_actions(theme, cx))
            .into_any_element()
    }

    /// Buttons at the right end of the editor tab bar for the active tab's file type (like VS
    /// Code's editor actions): Markdown gets "Open Preview to the Side" (⌘K V).
    fn editor_tab_actions(&self, theme: &Theme, cx: &mut Context<Self>) -> Option<AnyElement> {
        let Some(EditorItem::File(editor)) = self.editor_tabs.active_tab().map(|t| &t.item) else { return None };
        if !editor.read(cx).is_markdown() {
            return None;
        }
        use crate::file_editor::Preview;
        let preview = editor.read(cx).preview();
        // "Open Preview" (in place; while showing, "go to file" goes back) and "Open Preview to
        // the Side". Each toggles its mode and is highlighted while showing.
        let button = |id: &'static str, glyph: &'static str, mode: Preview| {
            let editor = editor.clone();
            div()
                .id(id)
                .rounded_md()
                .when(preview == mode, |d| d.bg(theme.button_hover_bg))
                .child(icon_button(theme, glyph, true))
                .on_click(move |_, window, cx| editor.update(cx, |e, cx| e.toggle_preview(mode, window, cx)))
        };
        let in_place = button("open-preview", if preview == Preview::Only { icons::GO_TO_FILE } else { icons::PREVIEW }, Preview::Only);
        let side = button("open-preview-to-side", icons::OPEN_PREVIEW, Preview::Side);
        Some(div().flex().flex_none().items_center().gap_0p5().h(px(card_tabs::BAR_HEIGHT - 1.)).px_1().child(in_place).child(side).into_any_element())
    }

    /// `› folder › file` after the repo name.
    fn breadcrumb_parts(&self, theme: &Theme, cx: &gpui::App) -> Vec<AnyElement> {
        let chevron = || icon(icons::CHEVRON_RIGHT, 12.).text_color(theme.description).into_any_element();
        if let Some(EditorItem::File(editor)) = self.editor_tabs.active_tab().map(|t| &t.item) {
            return editor.read(cx).path.split('/').flat_map(|segment| [chevron(), div().child(segment.to_string()).into_any_element()]).collect();
        }
        if let Some(EditorItem::Commit { commit, change }) = self.editor_tabs.active_tab().map(|t| &t.item) {
            let mut parts: Vec<AnyElement> = change.path.split('/').flat_map(|segment| [chevron(), div().child(segment.to_string()).into_any_element()]).collect();
            parts.push(div().pl_1().text_color(theme.description).child(format!("@ {}", &commit[..commit.len().min(7)])).into_any_element());
            return parts;
        }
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

    fn render_agent(&self, theme: &Theme, cx: &mut Context<Self>) -> impl IntoElement {
        let terminal = self.active_terminal_view().clone();
        let restart = div()
            .id("restart-terminal")
            .child(icon_button(theme, icons::REFRESH, true))
            .on_click(cx.listener(|this, _, _, cx| {
                let terminal = this.active_terminal_view().clone();
                terminal.update(cx, |t, cx| t.restart(cx));
            }));
        let clear = div()
            .id("clear-terminal")
            .child(icon_button(theme, icons::CLEAR_ALL, true))
            .on_click(cx.listener(|this, _, _, cx| {
                let terminal = this.active_terminal_view().clone();
                terminal.update(cx, |t, cx| t.clear(cx));
            }));
        let add = div()
            .id("new-terminal")
            .child(icon_button(theme, icons::ADD, true))
            .on_click(cx.listener(|this, _, _, cx| this.new_terminal(cx)));

        // A card tab bar (spec 4.6): the active tab in the terminal's (editor) colour flows into
        // the terminal below.
        let mut tabs = div()
            .id("terminal-tabs")
            .flex()
            .flex_row()
            .items_start()
            .h_full()
            .min_w_0()
            .flex_shrink_1()
            .pr(px(card_tabs::END_PADDING))
            .overflow_x_scroll();
        // Each tab gets at most an equal share of the bar (titles truncate), so short titles
        // keep their natural width and all tabs stay visible; past 80 px each, the bar scrolls.
        let actions_width = 80. + card_tabs::END_PADDING;
        let share = (self.agent_width - actions_width) / self.terminals.len().max(1) as f32;
        let max_width = share.clamp(80., 220.);
        for (index, view) in self.terminals.iter().enumerate() {
            tabs = tabs.child(self.render_terminal_tab(index, view, theme, max_width, cx));
        }
        let actions = div()
            .flex()
            .flex_none()
            .items_center()
            .h(px(card_tabs::BAR_HEIGHT - 1.))
            .pl_1()
            .pr_1()
            .gap_0p5()
            .child(add)
            .child(restart)
            .child(clear);

        let tab_bar = card_tabs::bar(theme).child(tabs).child(div().flex_1()).child(actions);

        card(theme)
            .w(px(self.agent_width))
            .flex_none()
            .child(tab_bar)
            .child(cached(terminal))
    }

    /// One terminal tab, VS Code style: icon, title, and a close button (shown on the active tab,
    /// and on hover for the others; its space is always kept so titles don't shift).
    fn render_terminal_tab(
        &self,
        index: usize,
        view: &Entity<TerminalView>,
        theme: &Theme,
        max_width: f32,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let active = index == self.active_terminal;
        let title = view.read(cx).display_title();
        let group = format!("terminal-tab-{index}");
        let fg = if active { theme.tab_active_fg } else { theme.tab_inactive_fg };

        let close = div()
            .id(("close-terminal", index))
            .flex()
            .flex_none()
            .items_center()
            .justify_center()
            .size(px(18.))
            .rounded_sm()
            .hover(|s| s.bg(theme.button_hover_bg))
            .child(icon(icons::CLOSE, 16.).text_color(fg))
            .when(!active, |d| d.invisible().group_hover(group.clone(), |s| s.visible()))
            .on_click({
                // Look the tab up when clicked: tabs may have shifted since this frame was drawn.
                let view = view.clone();
                cx.listener(move |this, _, _, cx| {
                    cx.stop_propagation();
                    if let Some(index) = this.terminals.iter().position(|t| *t == view) {
                        this.close_terminal(index, cx);
                    }
                })
            });

        let place = card_tabs::Place { index, active, after_active: index > 0 && index - 1 == self.active_terminal };
        card_tabs::tab(("terminal-tab", index), place, theme.tab_active_bg, theme)
            .group(group)
            .min_w(px(80.))
            .max_w(px(max_width))
            .text_size(px(13.))
            .text_color(fg)
            .when(!active, |d| d.hover(|s| s.text_color(theme.tab_active_fg)))
            .child(icon(icons::TERMINAL, 16.).text_color(fg))
            .child(card_tabs::title(title))
            .child(close)
            .on_click({
                let view = view.clone();
                cx.listener(move |this, _, window, cx| this.select_terminal(&view, window, cx))
            })
            .into_any_element()
    }

    fn render_status_bar(&self, theme: &Theme, cx: &mut Context<Self>) -> impl IntoElement {
        // Vim's mode badge and command line come from the active tab.
        let vim = match self.editor_tabs.active_tab().map(|t| &t.item) {
            Some(EditorItem::File(editor)) => editor.read(cx).vim_status(cx),
            _ => self.diff_view.read(cx).vim_status(cx),
        };
        let command_line = vim.as_ref().and_then(|(_, line)| line.clone());
        let code_font = Fonts::get(cx).code.clone();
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
            .when_some(vim.clone(), |d, (label, _)| {
                let color = match label {
                    "VISUAL" | "VISUAL LINE" | "VISUAL BLOCK" => theme.mode_visual,
                    "SEARCH" => theme.mode_search,
                    "COMMAND" => theme.mode_command,
                    _ => theme.mode_normal,
                };
                d.child(
                    div()
                        .px_1p5()
                        .rounded_sm()
                        .bg(color)
                        .text_color(gpui::white())
                        .font_weight(FontWeight::BOLD)
                        .text_size(px(11.))
                        .child(label),
                )
            })
            // While typing `:` or `/`, the status bar becomes vim's command line (in the code font).
            .when_some(command_line.clone(), |d, line| {
                d.child(
                    div()
                        .flex()
                        .items_center()
                        .font_family(code_font.clone())
                        .text_color(theme.foreground)
                        .child(line)
                        .child(div().w(px(7.)).h(px(14.)).bg(theme.cursor)),
                )
            })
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
            .when_some(self.message.clone(), |d, (text, error)| {
                d.child(div().truncate().text_color(if error { theme.git_deleted } else { theme.foreground }).child(text))
            })
            .map(|d| match self.editor_tabs.active_tab().map(|t| &t.item) {
                // A file tab: its path and the cursor, VS Code's `Ln, Col`.
                Some(EditorItem::File(editor)) => {
                    let editor = editor.read(cx);
                    let cursor = editor.cursor(cx).map(|(line, column)| format!("Ln {line}, Col {column}")).unwrap_or_default();
                    let lsp = self.lsp.read(cx);
                    let server = editor.language.and_then(|language| lsp.status(language));
                    let (errors, warnings) = lsp.counts();
                    d.when(errors + warnings > 0, |d| {
                        d.child(
                            div()
                                .flex()
                                .gap_1()
                                .child(div().text_color(if errors > 0 { theme.git_deleted } else { theme.description }).child(format!("⊗ {errors}")))
                                .child(div().text_color(if warnings > 0 { theme.git_modified } else { theme.description }).child(format!("⚠ {warnings}"))),
                        )
                    })
                    .child(editor.path.clone())
                    .child(cursor)
                    .when_some(server, |d, server| d.child(div().text_color(theme.description).child(server)))
                }
                _ => d.child(self.selected.as_ref().map(|c| c.path.clone()).unwrap_or_else(|| "No file".into())),
            })
            .when(!matches!(self.editor_tabs.active_tab().map(|t| &t.item), Some(EditorItem::File(_))), |d| d.child(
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
                        (WatchState::Live, _) => d
                            .child(icon(icons::CIRCLE_FILLED, 8.).text_color(theme.live))
                            .child("Live"),
                        (WatchState::Starting, _) => d
                            .child(icon(icons::CIRCLE_FILLED, 8.).text_color(theme.disabled))
                            .child("Starting…"),
                        (WatchState::Error(message), _) => d
                            .text_color(theme.git_deleted)
                            .child(icon(icons::CIRCLE_FILLED, 8.).text_color(theme.git_deleted))
                            .child(format!("Not watching: {message}")),
                    }),
            )
    }
}

/// A rounded pane card (spec 4.3).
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
        let backend = Backend::new(scry_core::Repository::new(&dir), cx.executor());
        let window = cx.add_window(|window, cx| Project::new(backend, window, cx));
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

        // Same for the agent pane's terminal.
        vcx.update(|window, cx| {
            let terminal = project.read(cx).terminals[0].clone();
            terminal.update(cx, |t, cx| t.focus(window, cx));
        });
        vcx.update(|window, cx| project.update(cx, |p, cx| p.toggle_agent(window, cx)));
        let (shown, terminal_focused) = vcx.update(|window, cx| {
            let p = project.read(cx);
            (p.show_agent, p.terminals[0].read(cx).is_focused(window))
        });
        assert!(!shown);
        assert!(!terminal_focused, "focus left the hidden terminal");

        // Showing a pane again doesn't take focus.
        vcx.update(|window, cx| project.update(cx, |p, cx| p.toggle_files(window, cx)));
        assert!(vcx.update(|_, cx| project.read(cx).show_files));

        // The session keeps which panes are shown.
        let state = vcx.update(|_, cx| project.read(cx).tab_state(cx));
        assert_eq!((state.show_files, state.show_agent), (true, false));
        let file = dir.join("session-test.toml");
        scry_core::session::Session { tabs: vec![state], ..Default::default() }.save_to(&file).unwrap();
        let restored = scry_core::session::Session::load_from(&file).tabs.remove(0);
        vcx.update(|window, cx| project.update(cx, |p, cx| {
            p.show_agent = true;
            p.apply_tab_state(&restored, window, cx);
        }));
        assert!(!vcx.update(|_, cx| project.read(cx).show_agent), "hidden again after the restart");
        drop(vcx);
        let _ = std::fs::remove_dir_all(&dir);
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
            let keys = p.editor_tabs.tabs.iter().map(|tab| tab.key.clone()).collect::<Vec<_>>();
            let paths = p
                .editor_tabs
                .tabs
                .iter()
                .filter_map(|tab| match &tab.item {
                    EditorItem::File(editor) => Some(editor.read(cx).path.clone()),
                    _ => None,
                })
                .collect::<Vec<_>>();
            (keys, paths, p.recent_files.clone())
        });
        assert_eq!(keys, ["file:b.rs"], "the tab key follows the file");
        assert_eq!(paths, ["b.rs"], "the editor follows the file");
        assert_eq!(recent, ["b.rs"], "Quick Open's recent list follows the file");
        drop(vcx);
        let _ = std::fs::remove_dir_all(&dir);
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
