//! VS Code's Source Control file list (spec 6.2): collapsible groups with counts, rows with
//! icon / name / dimmed folder / colored status letter, keyboard selection (arrows + vim keys),
//! and the filter field at the bottom.

use std::collections::{HashMap, HashSet};
use std::time::Duration;

use gpui::{
    AnyElement, Context, Entity, EventEmitter, FocusHandle, FontWeight, IntoElement, Render, Rgba,
    ScrollStrategy, UniformListScrollHandle, Window, div, prelude::*, px, uniform_list,
};
use scry_core::{Change, FileStatus, Group, Status, filter};

use crate::actions::*;
use gpui::AnimationExt as _;
use crate::icons::{self, icon};
use crate::text_input::{self, TextInput};
use crate::theme::Theme;

const ROW_HEIGHT: f32 = 22.0;
const FLASH_DURATION: Duration = Duration::from_millis(1200);
const GROUPS: [Group; 3] = [Group::Merge, Group::Staged, Group::Changes];

/// The Commit button's menu (spec 6.4).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CommitMode {
    Commit,
    /// Rewrite the last commit (an empty message keeps the old one).
    Amend,
    CommitAndPush,
}

/// What the project needs to know about.
pub enum FileListEvent {
    /// A file row was selected (`None`: a group header, or nothing).
    SelectionChanged(Option<Change>),
    /// The first file, picked automatically when the project opens (not by the user).
    AutoSelected,
    /// Enter / `o` / double-click on a file, or its "open file" action: open it in the editor.
    Open(Change),
    /// The row's "open file" button: open the file itself in a tab.
    OpenFile(Change),
    /// Source control actions (spec 6.6). Discards are already confirmed.
    Stage(Vec<Change>),
    Unstage(Vec<Change>),
    Discard(Vec<Change>),
    /// Commit the index (or everything, when `stage_all`) with this message.
    Commit { message: String, stage_all: bool, mode: CommitMode },
    /// A hint for the status bar (e.g. "Enter a commit message").
    Notice(String),
    /// The ✨ button: write a commit message for the changes.
    GenerateMessage,
    /// The Graph: a commit was expanded (load its files), a commit's file was clicked (open its
    /// diff at that commit), or the refresh button was clicked.
    LoadCommitFiles(String),
    OpenCommitFile { commit: String, change: Change },
    RefreshGraph,
}

/// A row of the Graph: a commit, or one of an expanded commit's files.
enum GraphItem {
    Commit(usize),
    File(usize, Change),
    Loading(usize),
}

#[derive(Clone)]
enum Row {
    Header { group: Group, count: usize },
    /// Tree view only: a folder (single-child chains compacted into one row, like VS Code).
    Folder { group: Group, path: String, key: String, name: String, depth: usize, count: usize },
    /// A file, indented by `depth` levels in the tree view (0 in the list view).
    File(Change, usize),
}

impl Row {
    /// Identity that survives refreshes, so the selection sticks to the same row.
    /// Folders are keyed by their path plus a trailing `/`, so they never collide with files.
    fn key(&self) -> (Group, Option<&str>) {
        match self {
            Row::Header { group, .. } => (*group, None),
            Row::Folder { group, key, .. } => (*group, Some(key.as_str())),
            Row::File(change, _) => (change.group, Some(change.path.as_str())),
        }
    }
}

const INDENT: f32 = 12.0;

/// Builds the tree view's rows for one group's (already filtered, sorted) files.
fn tree_rows(group: Group, files: &[&Change], collapsed: &HashSet<(Group, String)>) -> Vec<Row> {
    #[derive(Default)]
    struct Node<'a> {
        dirs: std::collections::BTreeMap<String, Node<'a>>,
        files: Vec<&'a Change>,
    }
    fn count(node: &Node) -> usize {
        node.files.len() + node.dirs.values().map(count).sum::<usize>()
    }
    fn emit(node: &Node, prefix: &str, depth: usize, group: Group, collapsed: &HashSet<(Group, String)>, rows: &mut Vec<Row>) {
        for (name, child) in &node.dirs {
            let join = |a: &str, b: &str| if a.is_empty() { b.to_string() } else { format!("{a}/{b}") };
            let mut name = name.clone();
            let mut path = join(prefix, &name);
            let mut child = child;
            // Compact folders: `src/ui` when `src` only contains `ui`.
            while child.files.is_empty() && child.dirs.len() == 1 {
                let (next_name, next) = child.dirs.iter().next().unwrap();
                name = format!("{name}/{next_name}");
                path = join(&path, next_name);
                child = next;
            }
            rows.push(Row::Folder { group, key: format!("{path}/"), path: path.clone(), name, depth, count: count(child) });
            if !collapsed.contains(&(group, path.clone())) {
                emit(child, &path, depth + 1, group, collapsed, rows);
            }
        }
        // Files after folders, like VS Code.
        rows.extend(node.files.iter().map(|f| Row::File((*f).clone(), depth)));
    }

    let mut root = Node::default();
    for file in files {
        let mut node = &mut root;
        let mut parts: Vec<&str> = file.path.split('/').collect();
        parts.pop(); // the file name
        for part in parts {
            node = node.dirs.entry(part.to_string()).or_default();
        }
        node.files.push(file);
    }
    let mut rows = Vec::new();
    emit(&root, "", 0, group, collapsed, &mut rows);
    rows
}

pub struct FileList {
    status: Option<Status>,
    error: Option<String>,
    filter: String,
    collapsed: HashSet<Group>,
    /// Tree view: files grouped into folders.
    tree: bool,
    collapsed_folders: HashSet<(Group, String)>,
    rows: Vec<Row>,
    selected: Option<usize>,
    selected_key: Option<(Group, Option<String>)>,
    list_focus: FocusHandle,
    filter_input: Entity<TextInput>,
    commit_input: Entity<TextInput>,
    /// A commit is running (the button is disabled until it finishes).
    committing: bool,
    /// The Commit button's menu is open.
    commit_menu: bool,
    /// The current selection change is the automatic first pick.
    auto_selecting: bool,
    scroll: UniformListScrollHandle,
    /// Paths flashing because they just changed, with a generation number (restarts the fade).
    flashing: HashMap<String, u64>,
    flash_generation: u64,
    /// The Graph (spec 6.7): the history, its lanes, whether the section is open, expanded
    /// commits' files (`None` while loading).
    graph: Vec<scry_core::graph::Commit>,
    graph_rows: Vec<scry_core::graph::Row>,
    graph_open: bool,
    commit_files: HashMap<String, Option<Vec<Change>>>,
    graph_scroll: UniformListScrollHandle,
    /// The ✨ command is running.
    generating: bool,
}

impl EventEmitter<FileListEvent> for FileList {}

impl FileList {
    pub fn new(cx: &mut Context<Self>) -> Self {
        let filter_input = cx.new(|cx| TextInput::new("Filter (e.g. text, *.rs)", cx));
        cx.subscribe(&filter_input, |this, input, _: &text_input::Changed, cx| {
            let text = input.read(cx).text().to_string();
            this.set_filter(text, cx);
        })
        .detach();
        let commit_input = cx.new(|cx| TextInput::new("Message (⌘Enter to commit)", cx));
        Self {
            status: None,
            error: None,
            filter: String::new(),
            collapsed: HashSet::new(),
            tree: false,
            collapsed_folders: HashSet::new(),
            rows: Vec::new(),
            selected: None,
            selected_key: None,
            list_focus: cx.focus_handle(),
            filter_input,
            commit_input,
            committing: false,
            commit_menu: false,
            auto_selecting: false,
            scroll: UniformListScrollHandle::new(),
            flashing: HashMap::new(),
            flash_generation: 0,
            graph: Vec::new(),
            graph_rows: Vec::new(),
            graph_open: true,
            commit_files: HashMap::new(),
            graph_scroll: UniformListScrollHandle::new(),
            generating: false,
        }
    }

    // MARK: Graph and Generate Commit Message

    /// New history from a refresh (kept as is when unchanged).
    pub fn set_graph(&mut self, commits: Vec<scry_core::graph::Commit>, cx: &mut Context<Self>) {
        if commits == self.graph {
            return;
        }
        self.graph_rows = scry_core::graph::layout(&commits);
        let ids: HashSet<&str> = commits.iter().map(|c| c.id.as_str()).collect();
        self.commit_files.retain(|id, _| ids.contains(id.as_str()));
        self.graph = commits;
        cx.notify();
    }

    pub fn set_commit_files(&mut self, id: String, files: Vec<Change>, cx: &mut Context<Self>) {
        if let Some(entry) = self.commit_files.get_mut(&id) {
            *entry = Some(files);
            cx.notify();
        }
    }

    fn toggle_commit(&mut self, id: String, cx: &mut Context<Self>) {
        if self.commit_files.remove(&id).is_none() {
            self.commit_files.insert(id.clone(), None);
            cx.emit(FileListEvent::LoadCommitFiles(id));
        }
        cx.notify();
    }

    pub fn set_generating(&mut self, generating: bool, cx: &mut Context<Self>) {
        self.generating = generating;
        cx.notify();
    }

    pub fn set_commit_message(&mut self, message: String, cx: &mut Context<Self>) {
        self.commit_input.update(cx, |input, cx| input.set_text(message, cx));
    }

    fn graph_items(&self) -> Vec<GraphItem> {
        let mut items = Vec::with_capacity(self.graph.len());
        for (ix, commit) in self.graph.iter().enumerate() {
            items.push(GraphItem::Commit(ix));
            match self.commit_files.get(&commit.id) {
                Some(Some(files)) => items.extend(files.iter().cloned().map(|f| GraphItem::File(ix, f))),
                Some(None) => items.push(GraphItem::Loading(ix)),
                None => {}
            }
        }
        items
    }

    /// "Graph" header (click to collapse) with a refresh button, then the history.
    fn render_graph(&self, theme: &Theme, cx: &mut Context<Self>) -> AnyElement {
        let header = div()
            .id("graph-header")
            .flex()
            .flex_none()
            .items_center()
            .gap_1()
            .h(px(22.))
            .pl_1()
            .pr_1p5()
            .border_t_1()
            .border_color(theme.card_border)
            .cursor_pointer()
            .text_size(px(10.))
            .font_weight(FontWeight::BOLD)
            .text_color(theme.side_bar_title)
            .child(icon(if self.graph_open { icons::CHEVRON_DOWN } else { icons::CHEVRON_RIGHT }, 16.).text_color(theme.foreground))
            .child(div().flex_1().child("GRAPH"))
            .child(
                div()
                    .id("graph-refresh")
                    .flex()
                    .items_center()
                    .justify_center()
                    .size(px(20.))
                    .rounded_md()
                    .hover(|s| s.bg(theme.button_hover_bg))
                    .child(icon(icons::REFRESH, 16.).text_color(theme.description))
                    .on_click(cx.listener(|_, _, _, cx| {
                        cx.stop_propagation();
                        cx.emit(FileListEvent::RefreshGraph);
                    })),
            )
            .on_click(cx.listener(|this, _, _, cx| {
                this.graph_open = !this.graph_open;
                cx.notify();
            }));
        let mut section = div().flex().flex_col().min_h_0().child(header);
        if !self.graph_open {
            return section.flex_none().into_any_element();
        }
        section = section.flex_1();
        if self.graph.is_empty() {
            return section.child(placeholder(theme, "No commits yet".into())).into_any_element();
        }
        let items = self.graph_items();
        let width = crate::graph_view::graph_width(self.graph_rows.iter().map(|r| r.width).max().unwrap_or(1));
        let list = uniform_list(
            "graph-rows",
            items.len(),
            cx.processor(move |this, range: std::ops::Range<usize>, _window, cx| {
                let theme = Theme::get(cx).clone();
                let items = this.graph_items();
                range.filter_map(|i| items.get(i).map(|item| this.render_graph_item(item, width, &theme, cx))).collect::<Vec<_>>()
            }),
        )
        .track_scroll(&self.graph_scroll)
        .flex_1();
        section.child(list).into_any_element()
    }

    fn render_graph_item(&self, item: &GraphItem, width: f32, theme: &Theme, cx: &mut Context<Self>) -> AnyElement {
        let row = |id: gpui::ElementId| {
            div()
                .id(id)
                .flex()
                .items_center()
                .gap_1p5()
                .h(px(crate::graph_view::ROW_HEIGHT))
                .pl_2()
                .pr_2()
                .text_size(px(12.))
                .cursor_pointer()
                .hover(|s| s.bg(theme.list_hover_bg))
        };
        match item {
            GraphItem::Commit(ix) => {
                let commit = &self.graph[*ix];
                let id = commit.id.clone();
                let expanded = self.commit_files.contains_key(&commit.id);
                row(("graph-commit", *ix).into())
                    .child(crate::graph_view::lanes(&self.graph_rows[*ix], commit.is_head(), width, theme))
                    .child(div().flex_1().min_w_0().truncate().text_color(theme.foreground).when(expanded, |d| d.font_weight(FontWeight::MEDIUM)).child(commit.subject.clone()))
                    .children(crate::graph_view::badges(commit, theme))
                    .on_click(cx.listener(move |this, _, _, cx| this.toggle_commit(id.clone(), cx)))
                    .into_any_element()
            }
            GraphItem::File(ix, change) => {
                let commit = self.graph[*ix].id.clone();
                let (dir, name) = match change.path.rsplit_once('/') {
                    Some((dir, name)) => (dir.to_string(), name.to_string()),
                    None => (String::new(), change.path.clone()),
                };
                let open = change.clone();
                let key = gpui::ElementId::Name(format!("graph-file-{ix}-{}", change.path).into());
                row(key)
                    .pl(px(8. + width + 6.))
                    .child(icon(icons::for_file(&change.path), 16.).text_color(theme.foreground))
                    .child(div().flex_none().text_color(theme.foreground).when(change.status == FileStatus::Deleted, |d| d.line_through()).child(name))
                    .child(div().flex_1().min_w_0().truncate().text_size(px(11.)).text_color(theme.description).child(dir))
                    .child(div().flex_none().w(px(14.)).text_size(px(11.)).font_weight(FontWeight::MEDIUM).text_color(status_color(theme, change.status)).child(change.status.letter().to_string()))
                    .on_click(cx.listener(move |_, _, _, cx| cx.emit(FileListEvent::OpenCommitFile { commit: commit.clone(), change: open.clone() })))
                    .into_any_element()
            }
            GraphItem::Loading(ix) => row(("graph-loading", *ix).into())
                .pl(px(8. + width + 6.))
                .text_color(theme.description)
                .child("Loading…")
                .into_any_element(),
        }
    }

    pub fn set_status(&mut self, status: Status, cx: &mut Context<Self>) {
        let placeholder = match &status.branch.head {
            Some(branch) => format!("Message (⌘Enter to commit on \"{branch}\")"),
            None => "Message (⌘Enter to commit)".to_string(),
        };
        self.commit_input.update(cx, |input, cx| input.set_placeholder(placeholder, cx));
        let first_load = self.status.is_none();
        self.status = Some(status);
        self.error = None;
        self.rebuild(cx);
        // Show a diff straight away: select the first changed file when the project opens.
        if first_load && self.selected.is_none() {
            if let Some(first_file) = self.rows.iter().position(|r| matches!(r, Row::File(..))) {
                self.auto_selecting = true;
                self.select(first_file, cx);
                self.auto_selecting = false;
            }
        }
    }

    // MARK: Source control actions

    /// The files a row stands for: the file itself, every (filtered) file of a group header, or
    /// the files under a folder.
    fn files_for(&self, row: &Row) -> Vec<Change> {
        let in_group = |group: Group| -> Vec<Change> {
            self.status
                .as_ref()
                .map(|s| s.group(group).filter(|c| filter::matches(&c.path, &self.filter)).cloned().collect())
                .unwrap_or_default()
        };
        match row {
            Row::File(change, _) => vec![change.clone()],
            Row::Header { group, .. } => in_group(*group),
            Row::Folder { group, key, .. } => in_group(*group).into_iter().filter(|c| c.path.starts_with(key.as_str())).collect(),
        }
    }

    /// Asks before discarding (spec 6.6), then emits `Discard`.
    fn request_discard(&mut self, changes: Vec<Change>, window: &mut Window, cx: &mut Context<Self>) {
        if changes.is_empty() {
            return;
        }
        let untracked = changes.iter().filter(|c| c.status == FileStatus::Untracked).count();
        let (title, detail, button) = match changes.as_slice() {
            [one] => {
                let name = one.path.rsplit('/').next().unwrap_or(&one.path).to_string();
                if untracked == 1 {
                    (format!("Discard “{name}”?"), "The file isn’t tracked by git. It will be moved to the Trash.".to_string(), "Move to Trash")
                } else {
                    (format!("Discard changes in “{name}”?"), "The file goes back to its staged version. This can’t be undone.".to_string(), "Discard Changes")
                }
            }
            many => {
                let tracked = many.len() - untracked;
                let mut detail = Vec::new();
                if tracked > 0 {
                    detail.push(format!("{tracked} tracked file{} will go back to the staged version; this can’t be undone.", if tracked == 1 { "" } else { "s" }));
                }
                if untracked > 0 {
                    detail.push(format!("{untracked} untracked file{} will be moved to the Trash.", if untracked == 1 { "" } else { "s" }));
                }
                (format!("Discard changes in {} files?", many.len()), detail.join(" "), "Discard All")
            }
        };
        let answer = window.prompt(gpui::PromptLevel::Warning, &title, Some(&detail), &[button, "Cancel"], cx);
        cx.spawn(async move |this, cx| {
            if answer.await == Ok(0) {
                this.update(cx, |_, cx| cx.emit(FileListEvent::Discard(changes))).ok();
            }
        })
        .detach();
    }

    /// The Commit button / ⌘Enter: checks the message and what's staged, then emits `Commit`.
    fn request_commit(&mut self, mode: CommitMode, window: &mut Window, cx: &mut Context<Self>) {
        self.commit_menu = false;
        if self.committing {
            return;
        }
        let message = self.commit_input.read(cx).text().trim().to_string();
        if mode == CommitMode::Amend {
            self.request_amend(message, window, cx);
            return;
        }
        if message.is_empty() {
            cx.emit(FileListEvent::Notice("Enter a commit message first".into()));
            self.commit_input.update(cx, |v, cx| v.focus(window, cx));
            return;
        }
        let Some(status) = &self.status else { return };
        let staged = status.group(Group::Staged).count();
        let conflicts = status.group(Group::Merge).count();
        let changes = status.group(Group::Changes).count();
        if staged > 0 {
            cx.emit(FileListEvent::Commit { message, stage_all: false, mode });
        } else if conflicts > 0 {
            cx.emit(FileListEvent::Notice("Resolve and stage the merge conflicts first".into()));
        } else if changes == 0 {
            cx.emit(FileListEvent::Notice("There are no changes to commit".into()));
        } else {
            // VS Code's "smart commit": offer to commit everything.
            let answer = window.prompt(
                gpui::PromptLevel::Info,
                "There are no staged changes to commit.",
                Some("Stage all your changes and commit them directly?"),
                &["Stage All & Commit", "Cancel"],
                cx,
            );
            cx.spawn(async move |this, cx| {
                if answer.await == Ok(0) {
                    this.update(cx, |_, cx| cx.emit(FileListEvent::Commit { message, stage_all: true, mode })).ok();
                }
            })
            .detach();
        }
    }

    /// Amend: needs a commit to amend; asks first if it's already pushed (rewriting it means the
    /// next push needs `--force`).
    fn request_amend(&mut self, message: String, window: &mut Window, cx: &mut Context<Self>) {
        let Some(branch) = self.status.as_ref().map(|s| s.branch.clone()) else { return };
        if branch.oid.is_none() {
            cx.emit(FileListEvent::Notice("There's no commit to amend yet".into()));
            return;
        }
        let event = FileListEvent::Commit { message, stage_all: false, mode: CommitMode::Amend };
        // With an upstream and nothing ahead of it, HEAD is already on the remote.
        let pushed = branch.upstream.is_some() && branch.ahead == 0;
        if !pushed {
            cx.emit(event);
            return;
        }
        let answer = window.prompt(
            gpui::PromptLevel::Warning,
            "The last commit has already been pushed.",
            Some("Amending rewrites it, so the next push will need --force. Amend anyway?"),
            &["Amend", "Cancel"],
            cx,
        );
        cx.spawn(async move |this, cx| {
            if answer.await == Ok(0) {
                this.update(cx, |_, cx| cx.emit(event)).ok();
            }
        })
        .detach();
    }

    fn on_commit_changes(&mut self, _: &CommitChanges, window: &mut Window, cx: &mut Context<Self>) {
        // From the list with no message yet: go type one.
        if self.commit_input.read(cx).text().trim().is_empty() && !self.commit_input.read(cx).is_focused(window) {
            self.commit_input.update(cx, |v, cx| v.focus(window, cx));
            cx.emit(FileListEvent::Notice("Type a commit message, then ⌘Enter".into()));
            cx.notify();
            return;
        }
        self.request_commit(CommitMode::Commit, window, cx);
    }

    /// `d` / ⌘⌫: discard the selected file, group or folder (asks first). Staged files can't be
    /// discarded directly (unstage them first, like VS Code).
    fn on_discard_selected(&mut self, _: &DiscardSelected, window: &mut Window, cx: &mut Context<Self>) {
        let Some(row) = self.selected.and_then(|i| self.rows.get(i)).cloned() else { return };
        let group = match &row {
            Row::Header { group, .. } | Row::Folder { group, .. } => *group,
            Row::File(change, _) => change.group,
        };
        if group != Group::Changes {
            cx.emit(FileListEvent::Notice("Only unstaged changes can be discarded (unstage first)".into()));
            return;
        }
        let files = self.files_for(&row);
        self.request_discard(files, window, cx);
    }

    fn on_leave_commit_box(&mut self, _: &LeaveCommitBox, window: &mut Window, cx: &mut Context<Self>) {
        self.commit_menu = false;
        self.focus_list(window, cx);
        cx.notify();
    }

    /// While a commit runs the button is disabled; the project calls this before and after.
    pub fn set_committing(&mut self, committing: bool, cx: &mut Context<Self>) {
        self.committing = committing;
        cx.notify();
    }

    /// The commit went through: clear the message.
    pub fn commit_succeeded(&mut self, cx: &mut Context<Self>) {
        self.commit_input.update(cx, |input, cx| input.set_text("", cx));
    }

    pub fn is_tree(&self) -> bool {
        self.tree
    }

    /// Switches between the flat list and the folder tree (spec 6.2).
    pub fn set_tree(&mut self, tree: bool, cx: &mut Context<Self>) {
        if tree != self.tree {
            self.tree = tree;
            self.rebuild(cx);
        }
    }

    fn set_folder_collapsed(&mut self, group: Group, path: String, collapsed: bool, cx: &mut Context<Self>) {
        if collapsed {
            self.collapsed_folders.insert((group, path.clone()));
            self.selected_key = Some((group, Some(format!("{path}/"))));
        } else {
            self.collapsed_folders.remove(&(group, path));
        }
        self.rebuild(cx);
    }

    /// The folder row containing the file at `index` (tree view).
    fn parent_folder(&self, index: usize) -> Option<usize> {
        let Row::File(_, depth) = self.rows.get(index)? else { return None };
        if *depth == 0 {
            return None;
        }
        (0..index).rev().find(|&i| matches!(&self.rows[i], Row::Folder { depth: d, .. } if *d + 1 == *depth))
    }

    /// Briefly highlights the rows of files that just changed (spec 6.3), so agent
    /// activity is easy to follow.
    pub fn flash(&mut self, paths: Vec<String>, cx: &mut Context<Self>) {
        if paths.is_empty() {
            return;
        }
        self.flash_generation += 1;
        let generation = self.flash_generation;
        for path in paths {
            self.flashing.insert(path, generation);
        }
        cx.spawn(async move |this, cx| {
            cx.background_executor().timer(FLASH_DURATION).await;
            this.update(cx, |this, cx| {
                this.flashing.retain(|_, g| *g != generation);
                cx.notify();
            })
            .ok();
        })
        .detach();
        cx.notify();
    }

    pub fn set_error(&mut self, error: String, cx: &mut Context<Self>) {
        self.error = Some(error);
        cx.notify();
    }

    pub fn focus_list(&self, window: &mut Window, cx: &mut gpui::App) {
        window.focus(&self.list_focus, cx);
    }

    /// Keyboard focus is in the list, its filter or the commit message.
    pub fn contains_focus(&self, window: &Window, cx: &gpui::App) -> bool {
        self.list_focus.is_focused(window) || self.filter_input.read(cx).is_focused(window) || self.commit_input.read(cx).is_focused(window)
    }

    pub fn focus_filter(&self, window: &mut Window, cx: &mut gpui::App) {
        self.filter_input.update(cx, |v, cx| v.focus(window, cx));
    }

    /// Recomputes the visible rows from status + filter + collapsed groups, keeping the selection
    /// on the same file when it's still there.
    fn rebuild(&mut self, cx: &mut Context<Self>) {
        let mut rows = Vec::new();
        if let Some(status) = &self.status {
            for group in GROUPS {
                let files: Vec<&Change> =
                    status.group(group).filter(|c| filter::matches(&c.path, &self.filter)).collect();
                if files.is_empty() {
                    continue;
                }
                rows.push(Row::Header { group, count: files.len() });
                if !self.collapsed.contains(&group) {
                    if self.tree {
                        rows.extend(tree_rows(group, &files, &self.collapsed_folders));
                    } else {
                        rows.extend(files.into_iter().map(|f| Row::File(f.clone(), 0)));
                    }
                }
            }
        }
        self.rows = rows;

        let previous = self.selected;
        self.selected = match &self.selected_key {
            Some((group, path)) => self
                .rows
                .iter()
                .position(|r| r.key() == (*group, path.as_deref()))
                // The file went away: stay at the same position, clamped.
                .or_else(|| previous.map(|i| i.min(self.rows.len().saturating_sub(1))))
                .filter(|_| !self.rows.is_empty()),
            None => None,
        };
        self.after_selection_change(cx);
        cx.notify();
    }

    fn select(&mut self, index: usize, cx: &mut Context<Self>) {
        if index >= self.rows.len() {
            return;
        }
        self.selected = Some(index);
        self.scroll.scroll_to_item(index, ScrollStrategy::Top);
        self.after_selection_change(cx);
        cx.notify();
    }

    /// Records the selection's identity and tells the project when the selected file changed.
    fn after_selection_change(&mut self, cx: &mut Context<Self>) {
        let row = self.selected.and_then(|i| self.rows.get(i));
        let key = row.map(|r| {
            let (group, path) = r.key();
            (group, path.map(str::to_string))
        });
        if key != self.selected_key {
            self.selected_key = key;
            let change = match row {
                Some(Row::File(change, _)) => Some(change.clone()),
                _ => None,
            };
            cx.emit(match change {
                Some(_) if self.auto_selecting => FileListEvent::AutoSelected,
                change => FileListEvent::SelectionChanged(change),
            });
        }
    }

    fn selected_group(&self) -> Option<Group> {
        self.selected.and_then(|i| self.rows.get(i)).map(|r| r.key().0)
    }

    fn set_collapsed(&mut self, group: Group, collapsed: bool, cx: &mut Context<Self>) {
        if collapsed {
            self.collapsed.insert(group);
            // Keep the selection on the group's header rather than a hidden file.
            self.selected_key = Some((group, None));
        } else {
            self.collapsed.remove(&group);
        }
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
        let Some(index) = self.selected else { return };
        match self.rows.get(index).cloned() {
            Some(Row::Folder { group, path, .. }) => {
                if self.collapsed_folders.contains(&(group, path.clone())) {
                    // Already closed: move up to the enclosing folder or the group.
                    if let Some(up) = (0..index).rev().find(|&i| matches!(&self.rows[i], Row::Folder { .. } | Row::Header { .. })) {
                        self.select(up, cx);
                    }
                } else {
                    self.set_folder_collapsed(group, path, true, cx);
                }
            }
            Some(Row::File(..)) if self.tree => match self.parent_folder(index) {
                Some(parent) => self.select(parent, cx),
                None => {
                    if let Some(group) = self.selected_group() {
                        self.set_collapsed(group, true, cx);
                    }
                }
            },
            _ => {
                if let Some(group) = self.selected_group() {
                    self.set_collapsed(group, true, cx);
                }
            }
        }
    }
    fn expand(&mut self, _: &Expand, _: &mut Window, cx: &mut Context<Self>) {
        match self.selected.and_then(|i| self.rows.get(i)).cloned() {
            Some(Row::Folder { group, path, .. }) => self.set_folder_collapsed(group, path, false, cx),
            _ => {
                if let Some(group) = self.selected_group() {
                    self.set_collapsed(group, false, cx);
                }
            }
        }
    }
    fn toggle_group(&mut self, _: &ToggleGroup, _: &mut Window, cx: &mut Context<Self>) {
        match self.selected.and_then(|i| self.rows.get(i)).cloned() {
            Some(Row::Header { group, .. }) => {
                let collapsed = self.collapsed.contains(&group);
                self.set_collapsed(group, !collapsed, cx);
            }
            Some(Row::Folder { group, path, .. }) => {
                let collapsed = self.collapsed_folders.contains(&(group, path.clone()));
                self.set_folder_collapsed(group, path, !collapsed, cx);
            }
            // Space on a file: stage it, or unstage it in Staged Changes.
            Some(Row::File(change, _)) => {
                let group = change.group;
                cx.emit(if group == Group::Staged { FileListEvent::Unstage(vec![change]) } else { FileListEvent::Stage(vec![change]) });
            }
            None => {}
        }
    }
    fn open_selected(&mut self, _: &OpenSelected, _: &mut Window, cx: &mut Context<Self>) {
        match self.selected.and_then(|i| self.rows.get(i)).cloned() {
            Some(Row::File(change, _)) => cx.emit(FileListEvent::Open(change)),
            Some(Row::Header { group, .. }) => {
                let collapsed = self.collapsed.contains(&group);
                self.set_collapsed(group, !collapsed, cx);
            }
            Some(Row::Folder { group, path, .. }) => {
                let collapsed = self.collapsed_folders.contains(&(group, path.clone()));
                self.set_folder_collapsed(group, path, !collapsed, cx);
            }
            None => {}
        }
    }
    fn on_focus_filter(&mut self, _: &FocusFilter, window: &mut Window, cx: &mut Context<Self>) {
        self.focus_filter(window, cx);
    }

    // MARK: Filter field (a TextInput; Enter / ↓ / Esc come through the "FileFilter" context)

    fn set_filter(&mut self, filter: String, cx: &mut Context<Self>) {
        if filter != self.filter {
            self.filter = filter;
            self.rebuild(cx);
        }
    }

    fn clear_filter(&mut self, _: &ClearFilter, window: &mut Window, cx: &mut Context<Self>) {
        self.filter_input.update(cx, |input, cx| input.set_text("", cx));
        self.focus_list(window, cx);
    }

    fn accept_filter(&mut self, _: &AcceptFilter, window: &mut Window, cx: &mut Context<Self>) {
        // Jump into the list on the first matching file.
        if let Some(first_file) = self.rows.iter().position(|r| matches!(r, Row::File(..))) {
            self.select(first_file, cx);
        }
        self.focus_list(window, cx);
    }
}

impl Render for FileList {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        crate::frame_counter::rendered("FileList");
        let theme = Theme::get(cx).clone();
        let list_focused = self.list_focus.is_focused(window);
        let filter_focused = self.filter_input.read(cx).is_focused(window);
        let commit_focused = self.commit_input.read(cx).is_focused(window);

        let body: AnyElement = if let Some(error) = &self.error {
            placeholder(&theme, error.clone())
        } else if self.status.is_none() {
            placeholder(&theme, "Loading…".into())
        } else if self.rows.is_empty() {
            placeholder(&theme, if self.filter.is_empty() { "No changes".into() } else { "No files match the filter".into() })
        } else {
            uniform_list(
                "file-rows",
                self.rows.len(),
                cx.processor(move |this, range: std::ops::Range<usize>, _window, cx| {
                    let theme = Theme::get(cx).clone();
                    range
                        .map(|index| this.render_row(index, list_focused, &theme, cx))
                        .collect::<Vec<_>>()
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
            .child(self.render_commit_box(&theme, commit_focused, cx))
            .child(
                div()
                    .id("file-list")
                    .key_context(if cx.global::<crate::settings::Settings>().config.vim_mode { "FileList vim" } else { "FileList" })
                    .track_focus(&self.list_focus)
                    .on_action(cx.listener(Self::select_next))
                    .on_action(cx.listener(Self::select_previous))
                    .on_action(cx.listener(Self::select_first))
                    .on_action(cx.listener(Self::select_last))
                    .on_action(cx.listener(Self::collapse))
                    .on_action(cx.listener(Self::expand))
                    .on_action(cx.listener(Self::toggle_group))
                    .on_action(cx.listener(Self::open_selected))
                    .on_action(cx.listener(Self::on_focus_filter))
                    .on_action(cx.listener(Self::on_commit_changes))
                    .on_action(cx.listener(Self::on_discard_selected))
                    .flex()
                    .flex_col()
                    .flex_1()
                    .min_h_0()
                    .child(body),
            )
            .child(self.render_graph(&theme, cx))
            .child(self.render_filter(&theme, filter_focused, cx))
    }
}

impl FileList {
    fn render_row(&self, index: usize, list_focused: bool, theme: &Theme, cx: &mut Context<Self>) -> AnyElement {
        let is_selected = self.selected == Some(index);
        let row = div()
            .id(("file-row", index))
            .group(row_group(index))
            .flex()
            .items_center()
            .h(px(ROW_HEIGHT))
            .w_full()
            .pr_3()
            .gap_1p5()
            .cursor_pointer()
            .when(is_selected && list_focused, |d| {
                d.bg(theme.list_active_bg).border_1().border_color(theme.list_focus_outline)
            })
            .when(is_selected && !list_focused, |d| d.bg(theme.list_inactive_bg))
            .when(!is_selected, |d| d.hover(|s| s.bg(theme.list_hover_bg)));

        match &self.rows[index] {
            Row::Header { group, count } => {
                let group = *group;
                let collapsed = self.collapsed.contains(&group);
                row.pl_1()
                    .child(icon(if collapsed { icons::CHEVRON_RIGHT } else { icons::CHEVRON_DOWN }, 16.).text_color(theme.foreground))
                    .child(
                        div()
                            .flex_1()
                            .truncate()
                            .text_size(px(11.))
                            .font_weight(FontWeight::SEMIBOLD)
                            .child(group_title(group)),
                    )
                    .child(self.row_actions(index, None, is_selected, theme, cx))
                    .child(
                        div()
                            .px_1p5()
                            .rounded_full()
                            .text_size(px(10.))
                            .bg(theme.badge_bg)
                            .text_color(theme.badge_fg)
                            .child(count.to_string()),
                    )
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.focus_list(window, cx);
                        this.select(index, cx);
                        let collapsed = this.collapsed.contains(&group);
                        this.set_collapsed(group, !collapsed, cx);
                    }))
                    .into_any_element()
            }
            Row::Folder { group, path, name, depth, count, .. } => {
                let (group, path, depth) = (*group, path.clone(), *depth);
                let collapsed = self.collapsed_folders.contains(&(group, path.clone()));
                row.pl(px(6. + depth as f32 * INDENT))
                    .child(icon(if collapsed { icons::CHEVRON_RIGHT } else { icons::CHEVRON_DOWN }, 16.).text_color(theme.description))
                    .child(icon(icons::for_folder(!collapsed), 16.).text_color(theme.description))
                    .child(div().flex_1().min_w_0().truncate().child(name.clone()))
                    .child(self.row_actions(index, None, is_selected, theme, cx))
                    .child(div().text_size(px(10.)).text_color(theme.description).child(count.to_string()))
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.focus_list(window, cx);
                        this.select(index, cx);
                        let collapsed = this.collapsed_folders.contains(&(group, path.clone()));
                        this.set_folder_collapsed(group, path.clone(), !collapsed, cx);
                    }))
                    .into_any_element()
            }
            Row::File(change, depth) => {
                let depth = *depth;
                let color = status_color(theme, change.status);
                let (dir, name) = match change.path.rsplit_once('/') {
                    Some((dir, name)) => (dir.to_string(), name.to_string()),
                    None => (String::new(), change.path.clone()),
                };
                let deleted = change.status == FileStatus::Deleted;
                let change_for_open = change.clone();
                let flash = self.flashing.get(&change.path).copied().filter(|_| !is_selected);
                let flash_color: gpui::Hsla = theme.focus_border.into();
                let row = row.pl(px(22. + depth as f32 * INDENT))
                    // Like VS Code's Source Control view: icon and name in the normal text color,
                    // only the status letter colored.
                    .child(icon(icons::for_file(&change.path), 16.).text_color(theme.foreground))
                    .child(div().flex_none().text_color(theme.foreground).when(deleted, |d| d.line_through()).child(name))
                    // The tree already shows the folder.
                    .child(div().flex_1().min_w_0().truncate().text_size(px(11.)).text_color(theme.description).child(if self.tree { String::new() } else { dir }))
                    .child(self.row_actions(index, Some(change.clone()), is_selected, theme, cx))
                    .child(
                        div()
                            .flex_none()
                            .w(px(14.))
                            .text_size(px(11.))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(color)
                            .child(change.status.letter().to_string()),
                    )
                    .on_click(cx.listener(move |this, event: &gpui::ClickEvent, window, cx| {
                        this.focus_list(window, cx);
                        this.select(index, cx);
                        if event.click_count() == 2 {
                            cx.emit(FileListEvent::Open(change_for_open.clone()));
                        }
                    }));
                match flash {
                    // Fade an accent highlight out over the flash duration.
                    Some(generation) => row
                        .with_animation(
                            gpui::ElementId::Name(format!("flash-{generation}-{}", change.path).into()),
                            gpui::Animation::new(FLASH_DURATION).with_easing(gpui::ease_in_out),
                            move |row, delta| row.bg(flash_color.opacity(0.35 * (1.0 - delta))),
                        )
                        .into_any_element(),
                    None => row.into_any_element(),
                }
            }
        }
    }

    /// The hover actions of a row (spec 6.6): open file (file rows), then discard and
    /// stage for Changes, unstage for Staged Changes, stage for Merge Changes. Always shown on the
    /// selected row; on the others when hovered.
    fn row_actions(&self, index: usize, open: Option<Change>, selected: bool, theme: &Theme, cx: &mut Context<Self>) -> impl IntoElement {
        let row = self.rows[index].clone();
        let group = match &row {
            Row::Header { group, .. } | Row::Folder { group, .. } => *group,
            Row::File(change, _) => change.group,
        };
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
                .child(icon(glyph, 16.).text_color(theme.foreground))
        };
        let mut actions = div().flex().flex_none().items_center().gap_0p5();
        if let Some(change) = open {
            actions = actions.child(button("open-file", icons::GO_TO_FILE).on_click(cx.listener(move |_, _, _, cx| {
                cx.stop_propagation();
                cx.emit(FileListEvent::OpenFile(change.clone()));
            })));
        }
        if group == Group::Changes {
            let row = row.clone();
            actions = actions.child(button("discard", icons::DISCARD).on_click(cx.listener(move |this, _, window, cx| {
                cx.stop_propagation();
                let files = this.files_for(&row);
                this.request_discard(files, window, cx);
            })));
        }
        let (id, glyph) = if group == Group::Staged { ("unstage", icons::REMOVE) } else { ("stage", icons::ADD) };
        actions = actions.child(button(id, glyph).on_click(cx.listener(move |this, _, _, cx| {
            cx.stop_propagation();
            let files = this.files_for(&row);
            if !files.is_empty() {
                cx.emit(if group == Group::Staged { FileListEvent::Unstage(files) } else { FileListEvent::Stage(files) });
            }
        })));
        actions.when(!selected, |d| d.invisible().group_hover(row_group(index), |s| s.visible()))
    }

    /// The commit message field and the Commit button (spec 6.4).
    fn render_commit_box(&self, theme: &Theme, focused: bool, cx: &mut Context<Self>) -> impl IntoElement {
        let can_commit = !self.committing;
        div()
            .flex()
            .flex_col()
            .flex_none()
            .gap_1p5()
            .px_2()
            .pt_1()
            .pb_2()
            .child(
                div()
                    .id("commit-message")
                    .key_context("CommitBox")
                    .on_action(cx.listener(Self::on_commit_changes))
                    .on_action(cx.listener(Self::on_leave_commit_box))
                    .on_click(cx.listener(|this, _, window, cx| {
                        this.commit_input.update(cx, |v, cx| v.focus(window, cx));
                        cx.notify();
                    }))
                    .flex()
                    .items_center()
                    .h(px(26.))
                    .px_2()
                    .rounded_md()
                    .bg(theme.input_bg)
                    .border_1()
                    .border_color(if focused { theme.focus_border } else { theme.input_border })
                    .cursor_text()
                    .child(div().flex_1().min_w_0().child(self.commit_input.clone()))
                    // VS Code's ✨ Generate Commit Message.
                    .child(
                        div()
                            .id("generate-commit-message")
                            .flex()
                            .flex_none()
                            .items_center()
                            .justify_center()
                            .size(px(20.))
                            .rounded_sm()
                            .when(!self.generating, |d| d.cursor_pointer().hover(|s| s.bg(theme.button_hover_bg)))
                            .child(if self.generating {
                                icon(icons::LOADING, 16.)
                                    .text_color(theme.description)
                                    .with_animation(
                                        "generating",
                                        gpui::Animation::new(Duration::from_secs(1)).repeat(),
                                        |svg, t| svg.with_transformation(gpui::Transformation::rotate(gpui::percentage(t))),
                                    )
                                    .into_any_element()
                            } else {
                                icon(icons::SPARKLE, 16.).text_color(theme.description).into_any_element()
                            })
                            .on_click(cx.listener(|this, _, _, cx| {
                                cx.stop_propagation();
                                if !this.generating {
                                    cx.emit(FileListEvent::GenerateMessage);
                                }
                            })),
                    ),
            )
            .child(
                // Split button: Commit, plus a chevron opening the commit menu.
                div()
                    .flex()
                    .h(px(26.))
                    .rounded_md()
                    .bg(theme.button_bg)
                    .text_color(theme.button_fg)
                    .text_size(px(12.))
                    .when(!can_commit, |d| d.opacity(0.6))
                    .child(
                        div()
                            .id("commit-button")
                            .flex()
                            .flex_1()
                            .items_center()
                            .justify_center()
                            .gap_1()
                            .rounded_l_md()
                            .when(can_commit, |d| d.cursor_pointer().hover(|s| s.bg(theme.button_hover)))
                            .child(icon(icons::CHECK, 16.).text_color(theme.button_fg))
                            .child(if self.committing { "Committing…" } else { "Commit" })
                            .on_click(cx.listener(|this, _, window, cx| this.request_commit(CommitMode::Commit, window, cx))),
                    )
                    .child(div().w(px(1.)).my_1().bg(gpui::Hsla::from(theme.button_fg).opacity(0.4)))
                    .child(
                        div()
                            .id("commit-menu-button")
                            .relative()
                            .flex()
                            .flex_none()
                            .items_center()
                            .justify_center()
                            .w(px(26.))
                            .rounded_r_md()
                            .when(can_commit, |d| d.cursor_pointer().hover(|s| s.bg(theme.button_hover)))
                            .child(icon(icons::CHEVRON_DOWN, 16.).text_color(theme.button_fg))
                            .on_click(cx.listener(|this, _, _, cx| {
                                if !this.committing {
                                    this.commit_menu = !this.commit_menu;
                                    cx.notify();
                                }
                            }))
                            .when(self.commit_menu, |d| d.child(self.render_commit_menu(theme, cx))),
                    ),
            )
    }

    /// The commit menu, dropped down under the chevron (right-aligned with it).
    fn render_commit_menu(&self, theme: &Theme, cx: &mut Context<Self>) -> impl IntoElement {
        let item = |id: &'static str, label: &'static str, mode: CommitMode| {
            div()
                .id(id)
                .px_3()
                .py_1()
                .rounded_sm()
                .cursor_pointer()
                .whitespace_nowrap()
                .hover(|s| s.bg(theme.list_hover_bg))
                .child(label)
                .on_click(cx.listener(move |this, _, window, cx| {
                    cx.stop_propagation();
                    this.request_commit(mode, window, cx);
                }))
        };
        let menu = div()
            .id("commit-menu")
            .occlude()
            .mt_1()
            .p_1()
            .min_w(px(180.))
            .rounded_md()
            .border_1()
            .border_color(theme.border)
            .bg(theme.side_bar)
            .text_color(theme.foreground)
            .text_size(px(12.))
            .shadow_md()
            .child(item("commit-plain", "Commit", CommitMode::Commit))
            .child(item("commit-amend", "Commit (Amend)", CommitMode::Amend))
            .child(item("commit-push", "Commit & Push", CommitMode::CommitAndPush))
            // A click anywhere else closes it.
            .on_mouse_down_out(cx.listener(|this, _, _, cx| {
                this.commit_menu = false;
                cx.notify();
            }));
        div().absolute().top_full().right_0().child(gpui::deferred(
            gpui::anchored().anchor(gpui::Anchor::TopRight).snap_to_window_with_margin(px(8.)).child(menu),
        ))
    }

    fn render_filter(&self, theme: &Theme, focused: bool, cx: &mut Context<Self>) -> impl IntoElement {
        div().p_2().child(
            div()
                .id("file-filter")
                .key_context("FileFilter")
            .on_action(cx.listener(Self::clear_filter))
                .on_action(cx.listener(Self::accept_filter))
                .on_click(cx.listener(|this, _, window, cx| this.focus_filter(window, cx)))
                .flex()
                .items_center()
                .gap_1p5()
                .h(px(26.))
                .px_2()
                .rounded_md()
                .bg(theme.input_bg)
                .border_1()
                .border_color(if focused { theme.focus_border } else { theme.input_border })
                .cursor_text()
                .child(icon(icons::SEARCH, 14.).text_color(theme.input_placeholder))
                .child(self.filter_input.clone())
                .when(!self.filter.is_empty(), |d| {
                    d.child(
                        div()
                            .id("clear-filter")
                            .rounded_sm()
                            .cursor_pointer()
                            .hover(|s| s.bg(theme.button_hover_bg))
                            .child(icon(icons::CLOSE, 14.).text_color(theme.description))
                            .on_click(cx.listener(|this, _, window, cx| {
                                cx.stop_propagation();
                                this.filter_input.update(cx, |input, cx| input.set_text("", cx));
                                this.focus_filter(window, cx);
                            })),
                    )
                }),
        )
    }
}

/// Hover group name of a row, so its actions show while the row is hovered.
fn row_group(index: usize) -> gpui::SharedString {
    format!("file-row-{index}").into()
}

fn group_title(group: Group) -> &'static str {
    match group {
        Group::Merge => "Merge Changes",
        Group::Staged => "Staged Changes",
        Group::Changes => "Changes",
    }
}

/// VS Code's git decoration colors.
pub fn status_color(theme: &Theme, status: FileStatus) -> Rgba {
    match status {
        FileStatus::Modified | FileStatus::TypeChanged => theme.git_modified,
        FileStatus::Added | FileStatus::Untracked | FileStatus::Renamed | FileStatus::Copied => theme.git_added,
        FileStatus::Deleted => theme.git_deleted,
        FileStatus::Conflicted => theme.git_conflict,
    }
}


fn placeholder(theme: &Theme, text: String) -> AnyElement {
    div()
        .flex()
        .flex_1()
        .items_center()
        .justify_center()
        .px_4()
        .text_color(theme.description)
        .child(text)
        .into_any_element()
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui::{TestAppContext};
    use scry_core::status::parse_porcelain_v2;

    const OID: &str = "1111111111111111111111111111111111111111";

    fn status(entries: &[(&str, &str)]) -> Status {
        let out: String = entries
            .iter()
            .map(|(xy, path)| match *xy {
                "??" => format!("? {path}\0"),
                _ => format!("1 {xy} N... 100644 100644 100644 {OID} {OID} {path}\0"),
            })
            .collect();
        parse_porcelain_v2(&out)
    }

    fn sample() -> Status {
        status(&[("A.", "lib.rs"), (".M", "src/main.rs"), (".D", "gone.txt"), ("??", "notes.md")])
    }

    /// Visible rows as strings: "# Group (n)" for headers, paths for files.
    fn rows(list: &FileList) -> Vec<String> {
        list.rows
            .iter()
            .map(|r| match r {
                Row::Header { group, count } => format!("# {} ({count})", group_title(*group)),
                Row::Folder { name, depth, .. } => format!("{}{name}/", "  ".repeat(*depth)),
                Row::File(c, depth) => format!("{}{}", "  ".repeat(*depth), if list.tree { c.path.rsplit('/').next().unwrap().to_string() } else { c.path.clone() }),
            })
            .collect()
    }

    fn setup(cx: &mut TestAppContext) -> (gpui::Entity<FileList>, std::rc::Rc<std::cell::RefCell<Vec<Option<String>>>>) {
        let list = cx.new(FileList::new);
        let events = std::rc::Rc::new(std::cell::RefCell::new(Vec::new()));
        let sink = events.clone();
        cx.update(|cx| {
            cx.subscribe(&list, move |_, event: &FileListEvent, _| {
                if let FileListEvent::SelectionChanged(change) = event {
                    sink.borrow_mut().push(change.as_ref().map(|c| c.path.clone()));
                }
            })
            .detach();
        });
        list.update(cx, |l, cx| l.set_status(sample(), cx));
        events.borrow_mut().clear(); // drop the automatic first-file selection
        (list, events)
    }

    /// The Graph: a click expands a commit (asking for its files), files appear under it, a
    /// second click collapses it.
    #[gpui::test]
    fn graph_commits_expand_to_their_files(cx: &mut TestAppContext) {
        use scry_core::graph::Commit;
        let (list, _) = setup(cx);
        let loads = std::rc::Rc::new(std::cell::RefCell::new(Vec::new()));
        let seen = loads.clone();
        cx.update(|cx| {
            cx.subscribe(&list, move |_, event: &FileListEvent, _| {
                if let FileListEvent::LoadCommitFiles(id) = event {
                    seen.borrow_mut().push(id.clone());
                }
            })
            .detach()
        });
        let commit = |id: &str, parents: &[&str]| Commit { id: id.into(), parents: parents.iter().map(|p| p.to_string()).collect(), refs: vec![], author: String::new(), time: 0, subject: format!("commit {id}") };
        list.update(cx, |l, cx| l.set_graph(vec![commit("b", &["a"]), commit("a", &[])], cx));
        let kinds = |l: &FileList| l.graph_items().iter().map(|i| match i {
            GraphItem::Commit(ix) => l.graph[*ix].id.clone(),
            GraphItem::File(_, change) => format!("  {}", change.path),
            GraphItem::Loading(_) => "  …".to_string(),
        }).collect::<Vec<_>>();
        list.read_with(cx, |l, _| assert_eq!(kinds(l), ["b", "a"]));
        list.update(cx, |l, cx| l.toggle_commit("b".into(), cx));
        assert_eq!(*loads.borrow(), ["b"]);
        list.read_with(cx, |l, _| assert_eq!(kinds(l), ["b", "  …", "a"]));
        let file = Change { path: "src/x.rs".into(), orig_path: None, status: FileStatus::Modified, group: Group::Staged };
        list.update(cx, |l, cx| l.set_commit_files("b".into(), vec![file], cx));
        list.read_with(cx, |l, _| assert_eq!(kinds(l), ["b", "  src/x.rs", "a"]));
        list.update(cx, |l, cx| l.toggle_commit("b".into(), cx));
        list.read_with(cx, |l, _| assert_eq!(kinds(l), ["b", "a"]));
    }

    #[gpui::test]
    fn first_load_selects_the_first_file(cx: &mut TestAppContext) {
        let (list, _) = setup(cx);
        list.read_with(cx, |l, _| assert_eq!(rows(l)[l.selected.unwrap()], "lib.rs"));
    }

    #[gpui::test]
    fn groups_files_with_counts(cx: &mut TestAppContext) {
        let (list, _) = setup(cx);
        list.read_with(cx, |l, _| {
            assert_eq!(
                rows(l),
                ["# Staged Changes (1)", "lib.rs", "# Changes (3)", "gone.txt", "notes.md", "src/main.rs"]
            );
        });
    }

    #[gpui::test]
    fn selecting_a_file_emits_it_and_headers_emit_none(cx: &mut TestAppContext) {
        let (list, events) = setup(cx);
        list.update(cx, |l, cx| l.select(3, cx));
        list.update(cx, |l, cx| l.select(2, cx));
        assert_eq!(*events.borrow(), [Some("gone.txt".to_string()), None]);
    }

    #[gpui::test]
    fn selection_follows_the_file_across_refreshes(cx: &mut TestAppContext) {
        let (list, events) = setup(cx);
        list.update(cx, |l, cx| l.select(5, cx)); // src/main.rs
        // A new file appears above it: the selection stays on src/main.rs, no new event.
        let refreshed = status(&[("A.", "lib.rs"), ("??", "a-new.rs"), (".M", "src/main.rs"), (".D", "gone.txt"), ("??", "notes.md")]);
        list.update(cx, |l, cx| l.set_status(refreshed, cx));
        list.read_with(cx, |l, _| assert_eq!(rows(l)[l.selected.unwrap()], "src/main.rs"));
        assert_eq!(events.borrow().len(), 1);
    }

    #[gpui::test]
    fn selection_moves_to_a_neighbour_when_the_file_goes_away(cx: &mut TestAppContext) {
        let (list, events) = setup(cx);
        list.update(cx, |l, cx| l.select(4, cx)); // notes.md
        list.update(cx, |l, cx| l.set_status(status(&[("A.", "lib.rs"), (".M", "src/main.rs"), (".D", "gone.txt")]), cx));
        list.read_with(cx, |l, _| assert_eq!(rows(l)[l.selected.unwrap()], "src/main.rs"));
        assert_eq!(events.borrow().last().unwrap().as_deref(), Some("src/main.rs"));
    }

    #[gpui::test]
    fn tree_view_groups_files_into_compacted_folders(cx: &mut TestAppContext) {
        let (list, _) = setup(cx);
        let nested = status(&[
            (".M", "README.md"),
            (".M", "crates/app/src/main.rs"),
            (".M", "crates/app/src/ui/tab.rs"),
            ("??", "crates/core/lib.rs"),
        ]);
        list.update(cx, |l, cx| {
            l.set_status(nested, cx);
            l.set_tree(true, cx);
        });
        list.read_with(cx, |l, _| {
            assert_eq!(
                rows(l),
                [
                    "# Changes (4)",
                    "crates/",
                    "  app/src/", // `app` only contains `src`: compacted
                    "    ui/",
                    "      tab.rs",
                    "    main.rs",
                    "  core/",
                    "    lib.rs",
                    "README.md", // files after folders
                ]
            );
        });
        // Collapsing a folder hides what's inside and keeps it selected.
        list.update(cx, |l, cx| {
            l.select(2, cx);
            l.set_folder_collapsed(Group::Changes, "crates/app/src".into(), true, cx);
        });
        list.read_with(cx, |l, _| {
            assert_eq!(rows(l), ["# Changes (4)", "crates/", "  app/src/", "  core/", "    lib.rs", "README.md"]);
            assert_eq!(l.selected, Some(2));
        });
        // Back to the flat list.
        list.update(cx, |l, cx| l.set_tree(false, cx));
        list.read_with(cx, |l, _| assert_eq!(rows(l).len(), 5));
    }

    #[gpui::test]
    fn actions_apply_to_the_file_the_group_or_the_folder(cx: &mut TestAppContext) {
        let (list, _) = setup(cx);
        let paths = |changes: Vec<Change>| changes.into_iter().map(|c| c.path).collect::<Vec<_>>();
        list.update(cx, |l, cx| {
            // Rows: # Staged (1), lib.rs, # Changes (3), gone.txt, notes.md, src/main.rs
            assert_eq!(paths(l.files_for(&l.rows[1].clone())), ["lib.rs"]);
            assert_eq!(paths(l.files_for(&l.rows[2].clone())), ["gone.txt", "notes.md", "src/main.rs"]);
            // A filter narrows what a group action touches to what's shown.
            l.set_filter("*.md".into(), cx);
            let header = l.rows.iter().position(|r| matches!(r, Row::Header { group: Group::Changes, .. })).unwrap();
            assert_eq!(paths(l.files_for(&l.rows[header].clone())), ["notes.md"]);
            l.set_filter(String::new(), cx);
            // In the tree, a folder stands for the files under it (`src/` must not match `srcx/`).
            l.set_status(status(&[(".M", "src/main.rs"), (".M", "src/ui/tab.rs"), ("??", "srcx/other.rs")]), cx);
            l.set_tree(true, cx);
            let folder = l.rows.iter().position(|r| matches!(r, Row::Folder { name, .. } if name == "src")).unwrap();
            assert_eq!(paths(l.files_for(&l.rows[folder].clone())), ["src/main.rs", "src/ui/tab.rs"]);
        });
    }

    #[gpui::test]
    fn collapsing_hides_files_and_selects_the_header(cx: &mut TestAppContext) {
        let (list, _) = setup(cx);
        list.update(cx, |l, cx| {
            l.select(3, cx); // gone.txt in Changes
            l.set_collapsed(Group::Changes, true, cx);
        });
        list.read_with(cx, |l, _| {
            assert_eq!(rows(l), ["# Staged Changes (1)", "lib.rs", "# Changes (3)"]);
            assert_eq!(l.selected, Some(2));
        });
        list.update(cx, |l, cx| l.set_collapsed(Group::Changes, false, cx));
        list.read_with(cx, |l, _| assert_eq!(rows(l).len(), 6));
    }

    #[gpui::test]
    fn typing_in_the_filter_field_filters_the_list(cx: &mut TestAppContext) {
        cx.update(|cx| {
            cx.set_global(crate::theme::Theme::dark_2026());
            cx.set_global(crate::settings::Settings::defaults());
            crate::actions::bind_keys(cx);
            crate::text_input::bind_keys(cx);
        });
        let window = cx.add_window(|_, cx| {
            let mut list = FileList::new(cx);
            list.set_status(sample(), cx);
            list
        });
        let list = window.root(cx).unwrap();
        let mut vcx = gpui::VisualTestContext::from_window(window.into(), cx);
        list.update_in(&mut vcx, |l, window, cx| l.focus_filter(window, cx));
        vcx.run_until_parked();

        vcx.simulate_input("*.md");
        list.read_with(&vcx, |l, _| assert_eq!(rows(l), ["# Changes (1)", "notes.md"]));

        // Backspace edits; ⌥⌫ deletes a word; the list follows.
        vcx.simulate_keystrokes("backspace backspace backspace");
        list.read_with(&vcx, |l, _| assert_eq!(l.filter, "*"));
        vcx.simulate_keystrokes("cmd-backspace");
        list.read_with(&vcx, |l, _| assert_eq!(rows(l).len(), 6));
    }

    #[gpui::test]
    fn changed_files_flash_briefly(cx: &mut TestAppContext) {
        let (list, _) = setup(cx);
        list.update(cx, |l, cx| l.flash(vec!["notes.md".into(), "src/main.rs".into()], cx));
        list.read_with(cx, |l, _| {
            assert!(l.flashing.contains_key("notes.md") && l.flashing.contains_key("src/main.rs"));
        });
        cx.executor().advance_clock(FLASH_DURATION + Duration::from_millis(50));
        cx.run_until_parked();
        list.read_with(cx, |l, _| assert!(l.flashing.is_empty(), "the highlight clears after the fade"));
    }

    #[gpui::test]
    fn filter_narrows_groups_and_hides_empty_ones(cx: &mut TestAppContext) {
        let (list, _) = setup(cx);
        list.update(cx, |l, cx| l.set_filter("*.md".into(), cx));
        list.read_with(cx, |l, _| assert_eq!(rows(l), ["# Changes (1)", "notes.md"]));
        list.update(cx, |l, cx| l.set_filter("nothing-matches".into(), cx));
        list.read_with(cx, |l, _| assert!(l.rows.is_empty()));
        list.update(cx, |l, cx| l.set_filter(String::new(), cx));
        list.read_with(cx, |l, _| assert_eq!(rows(l).len(), 6));
    }
}
