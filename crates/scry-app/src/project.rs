//! One project tab: three pane cards (files | diff | agent) and the status bar (spec: UI mockup).
//! Stays alive while its tab is in the background.

use gpui::{
    AnyElement, Context, Div, Entity, FontWeight, IntoElement, MouseButton, MouseDownEvent, MouseMoveEvent,
    MouseUpEvent, Render, Task, Window, div, prelude::*, px,
};
use std::sync::Arc;

use futures::StreamExt as _;
use scry_core::{Change, Editor, FileDiff, FileStatus, Head, RepoWatcher, Repository, Side, Status, TabState, WatchEvent};

use crate::diff_view::{DiffContent, DiffData, DiffView, DiffViewEvent};
use crate::settings::Settings;
use crate::terminal::{TerminalEvent, TerminalView};
use crate::file_list::{CommitMode, FileList, FileListEvent, status_color};
use crate::icons::{self, icon};
use crate::settings::Fonts;
use crate::tab_strip;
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
const ICON_STRIP_HEIGHT: f32 = 32.0;
/// Height of the terminal panel's tab bar.
const TERMINAL_TAB_HEIGHT: f32 = 30.0;
const TITLE_ROW_HEIGHT: f32 = 30.0;

/// The file watcher's state, shown in the status bar.
#[derive(Clone, Debug, PartialEq)]
pub enum WatchState {
    Starting,
    Live,
    Error(String),
}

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
    /// The selected file row, if any.
    pub selected: Option<Change>,
    pub diff_view: Entity<DiffView>,
    _diff_task: Option<Task<()>>,
    /// A refresh is running; another one was requested meanwhile.
    refreshing: bool,
    refresh_again: bool,
    /// Files the watcher saw change since the last refresh, flashed in the list after it.
    pending_flash: Vec<String>,
    _watcher: Option<RepoWatcher>,
    _watch_task: Option<Task<()>>,
    /// Terminal tabs in the agent panel: the agent's shell first, then + shells and editors.
    pub terminals: Vec<Entity<TerminalView>>,
    pub active_terminal: usize,
    /// Next number for a `+`-created shell's default title ("Terminal 1", "Terminal 2", …).
    next_terminal: usize,
    /// A short message in the status bar (e.g. "Opened in code"), and whether it's an error.
    message: Option<(String, bool)>,
    _message_task: Option<Task<()>>,
}

impl Project {
    pub fn new(repository: Repository, cx: &mut Context<Self>) -> Self {
        let terminal_root = repository.root().to_path_buf();
        let mut project = Self {
            repository,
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
            terminals: Vec::new(),
            active_terminal: 0,
            next_terminal: 1,
        };
        let agent_command = cx.global::<Settings>().config.agent_command.clone();
        let agent = cx.new(|cx| TerminalView::new(terminal_root, agent_command, cx));
        project.add_terminal(agent, cx);
        cx.subscribe(&project.file_list, |this, _, event, cx| match event {
            FileListEvent::SelectionChanged(change) => this.select(change.clone(), cx),
            FileListEvent::Open(change) => {
                // At the current change when it's the file on screen, else the top.
                let line = (this.selected.as_ref() == Some(change))
                    .then(|| this.diff_view.read(cx).current_line())
                    .flatten()
                    .unwrap_or(1);
                this.open_in_editor(change.clone(), line, cx);
            }
            FileListEvent::Stage(changes) => this.run_git_action(changes.clone(), |repo, changes| repo.stage(changes), cx),
            FileListEvent::Unstage(changes) => this.run_git_action(changes.clone(), |repo, changes| repo.unstage(changes), cx),
            FileListEvent::Discard(changes) => this.run_git_action(changes.clone(), |repo, changes| repo.discard(changes, move_to_trash), cx),
            FileListEvent::Commit { message, stage_all, mode } => this.commit(message.clone(), *stage_all, *mode, cx),
            FileListEvent::Notice(text) => this.show_message(text.clone(), false, cx),
        })
        .detach();
        cx.subscribe(&project.diff_view, |this, _, event, cx| match event {
            DiffViewEvent::OpenAt(line) => {
                if let Some(change) = this.selected.clone() {
                    this.open_in_editor(change, *line, cx);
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

    pub fn name(&self) -> String {
        self.repository.name()
    }

    pub fn branch(&self) -> String {
        self.head.as_ref().map(|h| h.display_name().to_string()).unwrap_or_default()
    }

    /// Starts the file watcher; each relevant change triggers a refresh (spec: update live).
    fn start_watching(&mut self, cx: &mut Context<Self>) {
        let (tx, mut rx) = futures::channel::mpsc::unbounded::<WatchEvent>();
        match RepoWatcher::start(&self.repository, move |event| {
            let _ = tx.unbounded_send(event);
        }) {
            Ok(watcher) => {
                self._watcher = Some(watcher);
                self.watch_state = WatchState::Live;
            }
            Err(error) => {
                self.watch_state = WatchState::Error(error.to_string());
                return;
            }
        }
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
    // MARK: Source control actions (spec: Source control actions)

    /// Runs a stage / unstage / discard off the UI thread, then refreshes the list straight away
    /// (the watcher would notice too, a little later). Failures show git's message.
    fn run_git_action(
        &mut self,
        changes: Vec<Change>,
        action: fn(&Repository, &[Change]) -> Result<(), scry_core::git::GitError>,
        cx: &mut Context<Self>,
    ) {
        let repository = self.repository.clone();
        cx.spawn(async move |this, cx| {
            let result = cx.background_executor().spawn(async move { action(&repository, &changes) }).await;
            this.update(cx, |this, cx| {
                if let Err(error) = result {
                    this.show_message(error.to_string(), true, cx);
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
        let repository = self.repository.clone();
        cx.spawn(async move |this, cx| {
            let options = scry_core::CommitOptions { stage_all, amend: mode == CommitMode::Amend };
            // (commit id, push result when asked to push)
            let result = cx
                .background_executor()
                .spawn(async move {
                    let id = repository.commit(&message, options)?;
                    let pushed = (mode == CommitMode::CommitAndPush).then(|| repository.push());
                    Ok::<_, scry_core::GitError>((id, pushed))
                })
                .await;
            let failure: Option<(&str, String)> = match &result {
                Err(error) => Some((if mode == CommitMode::Amend { "Amend failed" } else { "Commit failed" }, error.0.clone())),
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
                        this.status = Some(status);
                        this.status_error = None;
                    }
                    Err(error) => {
                        let message = error.to_string();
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
        let repository = self.repository.clone();
        self._diff_task = Some(cx.spawn(async move |this, cx| {
            let content = cx
                .background_executor()
                .spawn(async move {
                    let contents = repository.contents(&change);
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

    /// Opens the selected file in the editor at the current change (⌘E, Enter / o in the diff).
    pub fn open_selected(&mut self, cx: &mut Context<Self>) {
        match self.selected.clone() {
            Some(change) => {
                let line = self.diff_view.read(cx).current_line().unwrap_or(1);
                self.open_in_editor(change, line, cx);
            }
            None => self.show_message("Select a file to open it".into(), true, cx),
        }
    }

    /// Launches the configured editor on a background thread (spec: open in editor at the line).
    pub fn open_in_editor(&mut self, change: Change, line: usize, cx: &mut Context<Self>) {
        if change.status == FileStatus::Deleted {
            self.show_message(format!("{} was deleted; nothing to open", change.path), true, cx);
            return;
        }
        let setting = cx.global::<Settings>().config.editor.clone();
        let editor = Editor::resolve(setting.as_deref(), |var| std::env::var(var).ok());
        let root = self.repository.root().to_path_buf();
        let file = root.join(&change.path);
        let name = change.path.rsplit('/').next().unwrap_or(&change.path).to_string();
        // Terminal editors (nvim, vim, hx…) open in a new session in the agent panel.
        if editor.terminal {
            match editor.invocation(&file, line, 1) {
                Ok(invocation) => self.open_terminal_editor(invocation, format!("{name}:{line}"), cx),
                Err(error) => self.show_message(format!("Couldn't open the editor: {error}"), true, cx),
            }
            return;
        }
        cx.spawn(async move |this, cx| {
            let result = cx
                .background_executor()
                .spawn(async move {
                    let invocation = editor.invocation(&file, line, 1)?;
                    invocation.spawn(&root)?;
                    Ok::<_, String>(invocation.program)
                })
                .await;
            this.update(cx, |this, cx| match result {
                Ok(program) => {
                    let program = program.rsplit('/').next().unwrap_or(&program).to_string();
                    this.show_message(format!("Opened {name}:{line} in {program}"), false, cx)
                }
                Err(error) => this.show_message(format!("Couldn't open the editor: {error}"), true, cx),
            })
            .ok();
        })
        .detach();
    }

    /// Adds a terminal session to the agent panel and makes it the visible one.
    fn add_terminal(&mut self, terminal: Entity<TerminalView>, cx: &mut Context<Self>) {
        self.watch_terminal(terminal.clone(), cx);
        self.terminals.push(terminal);
        self.active_terminal = self.terminals.len() - 1;
        cx.notify();
    }

    /// Redraws the tab bar when the title changes, and drops terminal-editor tabs when they exit.
    /// Only the title matters to the project; terminal output redraws just the terminal view.
    fn watch_terminal(&mut self, terminal: Entity<TerminalView>, cx: &mut Context<Self>) {
        cx.subscribe(&terminal, |this, terminal, event, cx| match event {
            TerminalEvent::TitleChanged => cx.notify(),
            // An editor session ended: close its tab, wherever it is (tab 0 isn't always the agent).
            TerminalEvent::Exited => {
                if let Some(index) = this.terminals.iter().position(|t| *t == terminal) {
                    this.close_terminal(index, cx);
                }
            }
        })
        .detach();
    }

    /// Opens a new plain login shell in the panel (spec: + button).
    pub fn new_terminal(&mut self, cx: &mut Context<Self>) {
        let title = format!("Terminal {}", self.next_terminal);
        self.next_terminal += 1;
        let terminal = cx.new(|cx| TerminalView::new_shell(self.repository.root().to_path_buf(), title, cx));
        self.add_terminal(terminal, cx);
    }

    /// Closes a terminal tab, killing its process. The last tab is replaced by a fresh agent shell
    /// rather than leaving the pane empty.
    pub fn close_terminal(&mut self, index: usize, cx: &mut Context<Self>) {
        if index >= self.terminals.len() {
            return;
        }
        if self.terminals.len() == 1 {
            let agent_command = cx.global::<Settings>().config.agent_command.clone();
            let terminal = cx.new(|cx| TerminalView::new(self.repository.root().to_path_buf(), agent_command, cx));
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

    fn open_terminal_editor(&mut self, invocation: scry_core::Invocation, label: String, cx: &mut Context<Self>) {
        let path_var = std::env::var("PATH").ok();
        let Some(program) = scry_core::editor::find_program(&invocation.program, path_var.as_deref()) else {
            self.show_message(format!("Couldn't open the editor: `{}` not found", invocation.program), true, cx);
            return;
        };
        let program = program.to_string_lossy().into_owned();
        let words = std::iter::once(program.as_str()).chain(invocation.args.iter().map(String::as_str));
        let Ok(command) = shlex::try_join(words) else {
            self.show_message("Couldn't open the editor: the command can't be quoted".into(), true, cx);
            return;
        };
        let root = self.repository.root().to_path_buf();
        let editor_name = invocation.program.rsplit('/').next().unwrap_or(&invocation.program).to_string();
        let terminal = cx.new(|cx| TerminalView::new_command(root, command, label.clone(), cx));
        self.show_agent = true;
        self.add_terminal(terminal, cx);
        self.show_message(format!("Opened {label} in {editor_name}"), false, cx);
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
    pub fn settings_changed(&mut self, cx: &mut Context<Self>) {
        self.file_list.update(cx, |_, cx| cx.notify());
        self.diff_view.update(cx, |_, cx| cx.notify());
        for terminal in self.terminals.clone() {
            terminal.update(cx, |_, cx| cx.notify());
        }
        cx.notify();
    }

    pub fn tab_state(&self, cx: &gpui::App) -> TabState {
        TabState {
            path: self.repository.root().to_path_buf(),
            inline: self.diff_mode == DiffMode::Inline,
            show_files: self.show_files,
            show_agent: self.show_agent,
            files_width: self.files_width,
            agent_width: self.agent_width,
            tree: self.file_list.read(cx).is_tree(),
        }
    }

    /// Restores a saved layout.
    pub fn apply_tab_state(&mut self, state: &TabState, cx: &mut Context<Self>) {
        self.show_files = state.show_files;
        self.show_agent = state.show_agent;
        self.files_width = state.files_width.clamp(MIN_FILES, MAX_FILES);
        self.agent_width = state.agent_width.clamp(MIN_AGENT, MAX_AGENT);
        self.set_diff_mode(if state.inline { DiffMode::Inline } else { DiffMode::SideBySide }, cx);
        self.file_list.update(cx, |list, cx| list.set_tree(state.tree, cx));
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
    pub fn focus_other_pane(&self, window: &mut Window, cx: &mut Context<Self>) {
        if self.diff_view.read(cx).is_focused(window) {
            self.focus_file_list(window, cx);
        } else {
            self.diff_view.update(cx, |v, cx| v.focus(window, cx));
        }
    }

    pub fn focus_file_list(&self, window: &mut Window, cx: &mut Context<Self>) {
        self.file_list.update(cx, |v, cx| v.focus_list(window, cx));
    }

    pub fn focus_filter(&self, window: &mut Window, cx: &mut Context<Self>) {
        self.file_list.update(cx, |list, cx| list.focus_filter(window, cx));
    }

    pub fn set_diff_mode(&mut self, mode: DiffMode, cx: &mut Context<Self>) {
        self.diff_mode = mode;
        self.diff_view.update(cx, |view, cx| view.set_mode(mode, cx));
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
    fn render_files(&self, theme: &Theme, cx: &mut Context<Self>) -> impl IntoElement {
        // List / tree toggle: shows the view you'd switch to, like VS Code.
        let tree = self.file_list.read(cx).is_tree();
        let toggle = div()
            .id("toggle-tree")
            .child(icon_button(theme, if tree { icons::LIST_FLAT } else { icons::LIST_TREE }, true))
            .on_click(cx.listener(|this, _, _, cx| this.toggle_tree_view(cx)));
        card(theme)
            .w(px(self.files_width))
            .flex_none()
            .child(icon_strip(theme, vec![strip_icon(theme, icons::SOURCE_CONTROL, true)]))
            .child(title_row(theme, "Source Control", vec![toggle.into_any_element(), icon_button(theme, icons::ELLIPSIS, true)]))
            .child(cached(self.file_list.clone()))
    }

    fn render_diff(&self, theme: &Theme, cx: &mut Context<Self>) -> impl IntoElement {
        let position = self.diff_view.read(cx).change_position();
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
            .when_some(position, |d, (current, total)| {
                d.child(div().pr_1().child(format!("{current} of {total}")))
            })
            .child(
                div()
                    .id("open-in-editor")
                    .child(icon_button(theme, icons::GO_TO_FILE, self.selected.is_some()))
                    .on_click(cx.listener(|this, _, _, cx| this.open_selected(cx))),
            )
            .child(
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
            );

        // The diff card uses the editor colour (darker than the side panels in the 2026 themes).
        card(theme).bg(theme.editor).flex_1().min_w_0().child(breadcrumb).child(cached(self.diff_view.clone()))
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

        // Tabs shaped like the project tabs in the title bar: the active one in the terminal's
        // (editor) colour with rounded top corners and flares curving out at the bottom, so it
        // flows into the terminal below.
        let mut tabs = div()
            .id("terminal-tabs")
            .flex()
            .flex_row()
            .items_end()
            .h_full()
            .min_w_0()
            .flex_shrink_1()
            // Room for the outer tabs' flares.
            .px(px(tab_strip::RADIUS))
            .overflow_x_scroll();
        // Each tab gets at most an equal share of the bar (titles truncate), so short titles
        // keep their natural width and all tabs stay visible; past 80 px each, the bar scrolls.
        let actions_width = 80. + 2. * tab_strip::RADIUS;
        let share = (self.agent_width - actions_width) / self.terminals.len().max(1) as f32;
        let max_width = share.clamp(80., 220.);
        for (index, view) in self.terminals.iter().enumerate() {
            tabs = tabs.child(self.render_terminal_tab(index, view, theme, max_width, cx));
        }
        let actions = div()
            .flex()
            .flex_none()
            .items_center()
            .h_full()
            .pl_1()
            .pr_1()
            .gap_0p5()
            .child(add)
            .child(restart)
            .child(clear);

        let tab_bar = div()
            .relative()
            .flex()
            .flex_none()
            .h(px(TERMINAL_TAB_HEIGHT))
            .bg(theme.tab_bar_bg)
            .child(tabs)
            .child(div().flex_1())
            .child(actions);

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
        let (title, editor) = {
            let view = view.read(cx);
            (view.display_title(), view.label.is_some())
        };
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
            .child(icon(icons::CLOSE, 14.).text_color(fg))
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

        div()
            .id(("terminal-tab", index))
            .group(group)
            .flex()
            .flex_none()
            .items_center()
            .gap(px(6.))
            .h(px(TERMINAL_TAB_HEIGHT - 4.))
            .rounded_t(px(tab_strip::RADIUS))
            .min_w(px(80.))
            .max_w(px(max_width))
            .pl(px(10.))
            .pr(px(4.))
            .cursor_pointer()
            .text_size(px(13.))
            .text_color(fg)
            .relative()
            .when(active, |d| {
                d.bg(theme.tab_active_bg)
                    .child(tab_strip::flare(tab_strip::Side::Left, theme.tab_active_bg, theme.tab_bar_bg))
                    .child(tab_strip::flare(tab_strip::Side::Right, theme.tab_active_bg, theme.tab_bar_bg))
            })
            .when(!active, |d| d.hover(|s| s.bg(theme.button_hover_bg).text_color(theme.tab_active_fg)))
            .child(icon(if editor { icons::FILE } else { icons::TERMINAL }, 14.).text_color(fg))
            .child(div().flex_1().min_w_0().truncate().child(title))
            .child(close)
            .on_click({
                let view = view.clone();
                cx.listener(move |this, _, window, cx| this.select_terminal(&view, window, cx))
            })
            .into_any_element()
    }

    fn render_status_bar(&self, theme: &Theme, cx: &mut Context<Self>) -> impl IntoElement {
        let vim = self.diff_view.read(cx).vim_status(cx);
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
                    "VISUAL" | "VISUAL LINE" => theme.mode_visual,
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
                    .map(|d| match &self.watch_state {
                        WatchState::Live => d
                            .child(icon(icons::CIRCLE_FILLED, 8.).text_color(theme.live))
                            .child("Live"),
                        WatchState::Starting => d
                            .child(icon(icons::CIRCLE_FILLED, 8.).text_color(theme.disabled))
                            .child("Starting…"),
                        WatchState::Error(message) => d
                            .text_color(theme.git_deleted)
                            .child(icon(icons::CIRCLE_FILLED, 8.).text_color(theme.git_deleted))
                            .child(format!("Not watching: {message}")),
                    }),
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

/// "Source Control ⋯": bold title on the left, actions on the right.
fn title_row(theme: &Theme, title: impl Into<gpui::SharedString>, actions: Vec<AnyElement>) -> Div {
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

/// Which tab is active after removing tab `removed`: tabs after it shift left; removing the active
/// tab selects the one before it (or the new first tab).
fn active_after_removal(active: usize, removed: usize) -> usize {
    if active > removed { active - 1 } else if active == removed { removed.saturating_sub(1) } else { active }
}

#[cfg(test)]
mod terminal_tab_tests {
    use super::active_after_removal;

    #[test]
    fn active_tab_index_after_closing_a_tab() {
        assert_eq!(active_after_removal(3, 1), 2, "a tab before the active one: shift left");
        assert_eq!(active_after_removal(1, 3), 1, "a tab after it: unchanged");
        assert_eq!(active_after_removal(2, 2), 1, "the active middle tab: the one before it");
        assert_eq!(active_after_removal(0, 0), 0, "the active first tab: the new first tab");
        assert_eq!(active_after_removal(4, 4), 3, "the active last tab: the new last tab");
    }
}

/// Discarded untracked files go to the Trash (spec: never deleted outright). Uses the system's
/// file manager call rather than scripting Finder, which would ask for automation permission and
/// can leave `.DS_Store` files in the repo.
fn move_to_trash(path: &std::path::Path) -> std::io::Result<()> {
    use trash::macos::{DeleteMethod, TrashContextExtMacos};
    let mut context = trash::TrashContext::default();
    context.set_delete_method(DeleteMethod::NsFileManager);
    context.delete(path).map_err(|e| std::io::Error::other(e.to_string()))
}
