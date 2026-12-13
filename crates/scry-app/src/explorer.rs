//! VS Code's file explorer (spec Article 7): every file in the repo as a tree with a
//! root row, folders first, single-folder chains compacted (`src/ui`), gitignored entries dimmed,
//! git decorations (colored names, status letters, a dot on folders holding changes) and indent
//! guides. Ignored folders are read from disk only when opened.

use std::collections::{BTreeMap, HashMap, HashSet};

use gpui::{
    AnyElement, Context, EventEmitter, FocusHandle, FontWeight, IntoElement, MouseButton, MouseDownEvent, Pixels,
    Point, Render, Rgba, ScrollStrategy, Subscription, UniformListScrollHandle, Window, div, prelude::*, px,
    uniform_list,
};
use scry_core::{FileEntry, FileStatus, Status};

use crate::actions::*;
use crate::backend::Backend;
use crate::file_list::status_color;
use crate::icons::{self, icon};
use crate::native_menu::MenuEntry;
use crate::text_input::TextInput;
use crate::theme::Theme;

const ROW_HEIGHT: f32 = 22.0;
const INDENT: f32 = 12.0;

pub enum ExplorerEvent {
    /// A file was selected (single click / keyboard).
    Selected(String),
    /// Enter / `o` / double-click on a file.
    Open(String),
    /// Open to the side (a kept tab until split editors arrive, spec 9.8).
    OpenToSide(String),
    /// Show a row in the system's file manager (empty: the repository root).
    Reveal(String),
    /// Create a file or folder in `parent` (a name row was confirmed).
    Create { parent: String, name: String, folder: bool },
    /// Rename an entry inside its folder.
    Rename { path: String, name: String },
    /// Move an entry to the Trash (already confirmed).
    Delete(String),
    /// Paste the file clipboard into `into`: move when `cut`, otherwise copy.
    Paste { from: String, into: String, cut: bool },
    /// Move an entry into the folder `into` (a drag and drop, already confirmed).
    Move { from: String, into: String },
    /// Copy files and folders from outside (a Finder drop) into the folder `into`.
    CopyIn { paths: Vec<std::path::PathBuf>, into: String },
}

/// What's dragged when a row is dragged (spec 7.2).
#[derive(Clone, Debug)]
pub struct DraggedEntry {
    path: String,
    name: String,
    is_dir: bool,
}

/// The pill under the cursor while a row is dragged.
struct DragPreview {
    name: String,
    glyph: &'static str,
}

impl Render for DragPreview {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = Theme::get(cx);
        div()
            .flex()
            .items_center()
            .gap_1p5()
            .h(px(ROW_HEIGHT))
            .px_2()
            .rounded_md()
            .bg(theme.list_drop_bg)
            .border_1()
            .border_color(theme.list_focus_outline)
            .text_size(px(12.))
            .text_color(theme.foreground)
            .child(icon(self.glyph, 16.).text_color(theme.description))
            .child(self.name.clone())
    }
}

/// The folder a drop on `row` lands in: the folder itself, a file's folder, or the root.
fn drop_folder(row: &Row) -> Option<String> {
    match row {
        Row::Root => Some(String::new()),
        Row::Folder { path, .. } => Some(path.clone()),
        Row::File { path, .. } => Some(path.rsplit_once('/').map_or("", |(parent, _)| parent).to_string()),
        Row::Input { .. } => None,
    }
}

/// Whether `from` can move into the folder `into`: not into itself or below it, and not into the
/// folder it's already in.
fn can_move(from: &str, into: &str) -> bool {
    let parent = from.rsplit_once('/').map_or("", |(parent, _)| parent);
    !scry_core::file_ops::is_within(into, from) && parent != into
}

#[derive(Clone, Debug, PartialEq)]
enum Row {
    /// The repository folder itself.
    Root,
    /// `path` is the folder that opens (the last of a compacted chain); `name` what's shown.
    Folder { path: String, name: String, depth: usize, ignored: bool },
    File { path: String, name: String, depth: usize, ignored: bool },
    /// The inline name row for New File / New Folder / Rename (spec 7.2).
    Input { depth: usize, rename: bool },
}

impl Row {
    fn path(&self) -> &str {
        match self {
            Row::Root | Row::Input { .. } => "",
            Row::Folder { path, .. } | Row::File { path, .. } => path,
        }
    }
    fn depth(&self) -> Option<usize> {
        match self {
            Row::Root | Row::Input { .. } => None,
            Row::Folder { depth, .. } | Row::File { depth, .. } => Some(*depth),
        }
    }
    fn is_input(&self) -> bool {
        matches!(self, Row::Input { .. })
    }
}

/// A folder while building the tree.
#[derive(Default)]
struct Node {
    dirs: BTreeMap<String, Node>,
    files: Vec<(String, bool)>,
    ignored: bool,
    /// Listed as a single entry; its contents come from disk when opened.
    lazy: bool,
}

impl Node {
    fn folder(&mut self, parts: &[&str]) -> &mut Node {
        parts.iter().fold(self, |node, part| node.dirs.entry(part.to_string()).or_default())
    }

    fn insert(&mut self, entry: &FileEntry) {
        let parts: Vec<&str> = entry.path.split('/').collect();
        let (name, parents) = parts.split_last().expect("non-empty path");
        if entry.is_dir {
            let node = self.folder(&parts);
            node.lazy = true;
            node.ignored = entry.ignored;
        } else {
            self.folder(parents).files.push((name.to_string(), entry.ignored));
        }
    }
}

/// VS Code's order: case-insensitive by name.
fn sort_key(name: &str) -> (String, String) {
    (name.to_lowercase(), name.to_string())
}

fn join(dir: &str, name: &str) -> String {
    if dir.is_empty() { name.to_string() } else { format!("{dir}/{name}") }
}

/// How strongly a status colors a folder (conflicts win, then modifications, then additions).
fn rank(status: FileStatus) -> u8 {
    match status {
        FileStatus::Conflicted => 4,
        FileStatus::Modified | FileStatus::TypeChanged => 3,
        FileStatus::Added | FileStatus::Untracked | FileStatus::Renamed | FileStatus::Copied => 2,
        FileStatus::Deleted => 1,
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum NameKind {
    File,
    Folder,
    Rename,
}

/// The inline name row for New File / New Folder / Rename (spec 7.2).
struct NameInput {
    kind: NameKind,
    /// The folder the new entry goes in (New File / New Folder).
    parent: String,
    /// The entry being renamed.
    target: String,
    /// Whether the entry is a folder (for its icon).
    is_dir: bool,
    depth: usize,
    input: gpui::Entity<TextInput>,
}

/// The Explorer's Cut / Copy clipboard.
#[derive(Clone, Debug)]
struct FileClipboard {
    path: String,
    cut: bool,
}

pub struct Explorer {
    backend: Backend,
    root_name: String,
    entries: Vec<FileEntry>,
    /// Contents of lazily listed folders that have been opened, by folder path.
    loaded: HashMap<String, Vec<FileEntry>>,
    /// Folders created this session that git can't list yet (it never lists empty folders).
    local_dirs: HashSet<String>,
    statuses: HashMap<String, FileStatus>,
    folder_statuses: HashMap<String, FileStatus>,
    /// Open folders by path ("" is the root).
    expanded: HashSet<String>,
    rows: Vec<Row>,
    selected: Option<usize>,
    selected_path: Option<String>,
    /// The open name row, if any.
    input: Option<NameInput>,
    /// The Cut / Copy clipboard (paths are repo-relative).
    clipboard: Option<FileClipboard>,
    /// Where the last right-click was (window coordinates): the context menu opens there.
    right_click_at: Point<Pixels>,
    /// The right-click menu while it's open (non-macOS, where Scry draws it).
    context_menu: Option<(gpui::Entity<gpui_kit::component::menu::PopupMenu>, Point<Pixels>, Subscription)>,
    /// While a row is dragged: the folder it would move into ("" is the root).
    drop_target: Option<String>,
    /// Opens a closed folder the drag rests on.
    _expand_timer: Option<(String, gpui::Task<()>)>,
    focus: FocusHandle,
    scroll: UniformListScrollHandle,
    error: Option<String>,
}

impl EventEmitter<ExplorerEvent> for Explorer {}

impl Explorer {
    pub fn new(backend: Backend, cx: &mut Context<Self>) -> Self {
        let mut this = Self {
            root_name: backend.name(),
            backend,
            entries: Vec::new(),
            loaded: HashMap::new(),
            local_dirs: HashSet::new(),
            statuses: HashMap::new(),
            folder_statuses: HashMap::new(),
            expanded: HashSet::from([String::new()]),
            rows: Vec::new(),
            selected: None,
            selected_path: None,
            input: None,
            clipboard: None,
            right_click_at: Default::default(),
            context_menu: None,
            drop_target: None,
            _expand_timer: None,
            focus: cx.focus_handle(),
            scroll: UniformListScrollHandle::new(),
            error: None,
        };
        this.rebuild();
        this
    }

    /// New file list from `Repository::files` (after a refresh).
    pub fn set_files(&mut self, files: Result<Vec<FileEntry>, String>, cx: &mut Context<Self>) {
        match files {
            Ok(entries) => {
                self.entries = entries;
                self.merge_local_dirs();
                self.error = None;
                // Re-read opened lazy folders: their contents may have changed too.
                let open: Vec<(String, bool)> = self.loaded.keys().map(|p| (p.clone(), self.lazy_is_ignored(p))).collect();
                for (path, ignored) in open {
                    let contents = self.backend.list_dir(&path, ignored);
                    self.loaded.insert(path, contents);
                }
            }
            Err(error) => self.error = Some(error),
        }
        self.rebuild();
        cx.notify();
    }

    /// The folder the tree shows, on the project's machine.
    pub fn root(&self) -> &std::path::Path {
        self.backend.root()
    }

    /// The backend at the tree's folder: paths in its events are relative to it.
    pub fn backend(&self) -> &Backend {
        &self.backend
    }

    /// Shows another folder (spec 12.6): the tree starts over, collapsed, until the next
    /// `set_files`.
    pub fn set_root(&mut self, backend: Backend, cx: &mut Context<Self>) {
        if backend.root() == self.backend.root() {
            return;
        }
        self.root_name = backend.root().file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_else(|| backend.root().display().to_string());
        self.backend = backend;
        self.entries.clear();
        self.loaded.clear();
        self.local_dirs.clear();
        self.statuses.clear();
        self.folder_statuses.clear();
        self.expanded = HashSet::from([String::new()]);
        self.selected = None;
        self.selected_path = None;
        self.input = None;
        self.clipboard = None;
        self.drop_target = None;
        self.error = None;
        self.scroll = UniformListScrollHandle::new();
        self.rebuild();
        cx.notify();
    }

    /// Git decorations from the latest status. `prefix` is the tree's folder inside the
    /// repository (`""` at its top, `None` outside any): status paths are relative to the
    /// repository, the tree's to its folder.
    pub fn set_status(&mut self, status: Option<&Status>, prefix: Option<&str>, cx: &mut Context<Self>) {
        self.statuses.clear();
        self.folder_statuses.clear();
        let (Some(status), Some(prefix)) = (status, prefix) else {
            cx.notify();
            return;
        };
        for change in &status.changes {
            let path = if prefix.is_empty() {
                change.path.as_str()
            } else {
                match change.path.strip_prefix(prefix).and_then(|rest| rest.strip_prefix('/')) {
                    Some(rest) => rest,
                    None => continue,
                }
            };
            let entry = self.statuses.entry(path.to_string()).or_insert(change.status);
            if rank(change.status) > rank(*entry) {
                *entry = change.status;
            }
            let mut dir = path;
            while let Some((parent, _)) = dir.rsplit_once('/') {
                let folder = self.folder_statuses.entry(parent.to_string()).or_insert(change.status);
                if rank(change.status) > rank(*folder) {
                    *folder = change.status;
                }
                dir = parent;
            }
        }
        cx.notify();
    }

    pub fn focus(&self, window: &mut Window, cx: &mut gpui::App) {
        window.focus(&self.focus, cx);
    }

    pub fn is_focused(&self, window: &Window) -> bool {
        self.focus.is_focused(window)
    }

    fn lazy_is_ignored(&self, path: &str) -> bool {
        self.entries.iter().chain(self.loaded.values().flatten()).find(|e| e.path == path).is_some_and(|e| e.ignored)
    }

    /// `git ls-files` never lists an empty folder, so folders created this session are kept
    /// until git lists them (or something inside them), and dropped once it does.
    fn merge_local_dirs(&mut self) {
        let mut entries = std::mem::take(&mut self.entries);
        let listed = |path: &str, entries: &[FileEntry]| {
            entries.iter().any(|e| e.path == path || e.path.strip_prefix(path).is_some_and(|rest| rest.starts_with('/')))
        };
        let mut extras = Vec::new();
        self.local_dirs.retain(|dir| {
            if listed(dir, &entries) {
                return false;
            }
            extras.push(FileEntry { path: dir.clone(), ignored: false, is_dir: true });
            true
        });
        entries.extend(extras);
        self.entries = entries;
    }

    // MARK: Tree

    fn rebuild(&mut self) {
        let mut root = Node::default();
        for entry in &self.entries {
            root.insert(entry);
        }
        // Opened lazy folders: add what's inside (which may itself be lazy and opened).
        let mut loaded: Vec<&String> = self.loaded.keys().filter(|p| self.expanded.contains(*p)).collect();
        loaded.sort(); // parents before children
        for dir in loaded {
            for entry in &self.loaded[dir] {
                root.insert(entry);
            }
        }

        let mut rows = vec![Row::Root];
        if self.expanded.contains("") {
            self.emit(&root, "", 0, false, &mut rows);
        }
        self.rows = rows;
        self.place_input();

        // Keep the selection on the same path; an open name row takes it while it's there.
        self.selected = match &self.selected_path {
            Some(path) => self.rows.iter().position(|r| r.path() == path).or(self.selected.map(|i| i.min(self.rows.len() - 1))),
            None => None,
        };
        if let Some(index) = self.rows.iter().position(Row::is_input) {
            self.selected = Some(index);
        }
    }

    /// Puts the name row in the tree: under the target folder, or in place of the renamed row.
    fn place_input(&mut self) {
        let Some(input) = &self.input else { return };
        let (kind, parent, target, depth) = (input.kind, input.parent.clone(), input.target.clone(), input.depth);
        match kind {
            NameKind::Rename => {
                if let Some(index) = self.rows.iter().position(|row| !row.is_input() && row.path() == target) {
                    self.rows[index] = Row::Input { depth, rename: true };
                } else {
                    self.input = None;
                }
            }
            NameKind::File | NameKind::Folder => {
                if let Some(index) = self.rows.iter().position(|row| !row.is_input() && row.path() == parent) {
                    self.rows.insert(index + 1, Row::Input { depth, rename: false });
                } else {
                    self.input = None;
                }
            }
        }
    }

    fn emit(&self, node: &Node, prefix: &str, depth: usize, ignored_above: bool, rows: &mut Vec<Row>) {
        let mut dirs: Vec<(&String, &Node)> = node.dirs.iter().collect();
        dirs.sort_by_key(|(name, _)| sort_key(name));
        for (name, child) in dirs {
            let mut name = name.clone();
            let mut path = join(prefix, &name);
            let mut child = child;
            // Compact `a/b` when `a` holds nothing but `b` (not through unlisted folders).
            while !child.lazy && child.files.is_empty() && child.dirs.len() == 1 {
                let (next_name, next) = child.dirs.iter().next().unwrap();
                name = format!("{name}/{next_name}");
                path = join(&path, next_name);
                child = next;
            }
            let ignored = ignored_above || child.ignored;
            rows.push(Row::Folder { path: path.clone(), name, depth, ignored });
            if self.expanded.contains(&path) {
                self.emit(child, &path, depth + 1, ignored, rows);
            }
        }
        let mut files: Vec<&(String, bool)> = node.files.iter().collect();
        files.sort_by_key(|(name, _)| sort_key(name));
        files.dedup_by(|a, b| a.0 == b.0);
        for (name, ignored) in files {
            rows.push(Row::File { path: join(prefix, name), name: name.clone(), depth, ignored: ignored_above || *ignored });
        }
    }

    fn is_lazy(&self, path: &str) -> bool {
        self.entries.iter().chain(self.loaded.values().flatten()).any(|e| e.is_dir && e.path == path)
    }

    fn set_expanded(&mut self, path: String, expanded: bool, cx: &mut Context<Self>) {
        if expanded {
            if self.is_lazy(&path) && !self.loaded.contains_key(&path) {
                let ignored = self.lazy_is_ignored(&path);
                let contents = self.backend.list_dir(&path, ignored);
                self.loaded.insert(path.clone(), contents);
            }
            self.expanded.insert(path);
        } else {
            self.expanded.remove(&path);
        }
        self.rebuild();
        cx.notify();
    }

    fn toggle(&mut self, index: usize, cx: &mut Context<Self>) {
        match self.rows.get(index) {
            Some(Row::Root) => self.set_expanded(String::new(), !self.expanded.contains(""), cx),
            Some(Row::Folder { path, .. }) => {
                let path = path.clone();
                let open = self.expanded.contains(&path);
                self.set_expanded(path, !open, cx);
            }
            _ => {}
        }
    }

    /// Shows `path` (the active tab's file): opens its folders and selects its row, without
    /// emitting `Selected` (it's already open).
    pub fn reveal(&mut self, path: &str, cx: &mut Context<Self>) {
        if self.selected_path.as_deref() == Some(path) {
            return;
        }
        self.expanded.insert(String::new());
        let mut dir = String::new();
        let parts: Vec<&str> = path.split('/').collect();
        for part in &parts[..parts.len().saturating_sub(1)] {
            dir = join(&dir, part);
            if self.is_lazy(&dir) && !self.loaded.contains_key(&dir) {
                let ignored = self.lazy_is_ignored(&dir);
                let contents = self.backend.list_dir(&dir, ignored);
                self.loaded.insert(dir.clone(), contents);
            }
            self.expanded.insert(dir.clone());
        }
        self.selected_path = Some(path.to_string());
        self.rebuild();
        if let Some(index) = self.selected {
            self.scroll.scroll_to_item(index, ScrollStrategy::Center);
        }
        cx.notify();
    }

    // MARK: Selection

    fn select(&mut self, index: usize, cx: &mut Context<Self>) {
        let Some(row) = self.rows.get(index) else { return };
        if row.is_input() {
            self.selected = Some(index);
            cx.notify();
            return;
        }
        let changed = self.selected != Some(index);
        let path = row.path().to_string();
        let file = matches!(row, Row::File { .. });
        self.selected = Some(index);
        self.selected_path = Some(path.clone());
        self.scroll.scroll_to_item(index, ScrollStrategy::Center);
        if changed && file {
            cx.emit(ExplorerEvent::Selected(path));
        }
        cx.notify();
    }

    /// Selects a row without opening it (a right-click).
    fn highlight(&mut self, index: usize, cx: &mut Context<Self>) {
        let Some(row) = self.rows.get(index) else { return };
        self.selected = Some(index);
        if !row.is_input() {
            self.selected_path = Some(row.path().to_string());
            self.scroll.scroll_to_item(index, ScrollStrategy::Center);
        }
        cx.notify();
    }

    fn parent_of(&self, index: usize) -> Option<usize> {
        let depth = self.rows.get(index)?.depth()?;
        if depth == 0 {
            return Some(0); // the root row
        }
        (0..index).rev().find(|&i| matches!(&self.rows[i], Row::Folder { depth: d, .. } if *d + 1 == depth))
    }

    fn select_next(&mut self, _: &SelectNext, _: &mut Window, cx: &mut Context<Self>) {
        let next = self.selected.map_or(0, |i| (i + 1).min(self.rows.len() - 1));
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
        self.select(self.rows.len() - 1, cx);
    }
    /// ← / `h`: close an open folder, else go to the parent folder.
    fn collapse(&mut self, _: &Collapse, _: &mut Window, cx: &mut Context<Self>) {
        let Some(index) = self.selected else { return };
        let open = match &self.rows[index] {
            Row::Root => self.expanded.contains(""),
            Row::Folder { path, .. } => self.expanded.contains(path),
            Row::File { .. } | Row::Input { .. } => false,
        };
        if open {
            self.toggle(index, cx);
        } else if let Some(parent) = self.parent_of(index) {
            self.select(parent, cx);
        }
    }
    /// → / `l`: open a closed folder, else step into it.
    fn expand(&mut self, _: &Expand, _: &mut Window, cx: &mut Context<Self>) {
        let Some(index) = self.selected else { return };
        let open = match &self.rows[index] {
            Row::Root => self.expanded.contains(""),
            Row::Folder { path, .. } => self.expanded.contains(path),
            Row::File { .. } | Row::Input { .. } => return,
        };
        if open {
            if index + 1 < self.rows.len() {
                self.select(index + 1, cx);
            }
        } else {
            self.toggle(index, cx);
        }
    }
    fn toggle_selected(&mut self, _: &ToggleGroup, _: &mut Window, cx: &mut Context<Self>) {
        if let Some(index) = self.selected {
            self.toggle(index, cx);
        }
    }
    fn open_selected(&mut self, _: &OpenSelected, _: &mut Window, cx: &mut Context<Self>) {
        match self.selected.and_then(|i| self.rows.get(i)).cloned() {
            Some(Row::File { path, .. }) => cx.emit(ExplorerEvent::Open(path)),
            Some(_) => {
                let index = self.selected.unwrap();
                self.toggle(index, cx);
            }
            None => {}
        }
    }

    // MARK: File operations (spec 7.2)

    /// The selected row as (path, is a folder, is the root row); `None` for the name row.
    fn selected_info(&self) -> Option<(String, bool, bool)> {
        let row = self.selected.and_then(|i| self.rows.get(i))?;
        match row {
            Row::Root => Some((String::new(), true, true)),
            Row::Folder { path, .. } => Some((path.clone(), true, false)),
            Row::File { path, .. } => Some((path.clone(), false, false)),
            Row::Input { .. } => None,
        }
    }

    /// Where New File / Paste go: the selected folder, the selected file's folder, or the root.
    fn target_folder(&self) -> String {
        match self.selected.and_then(|i| self.rows.get(i)) {
            Some(Row::Folder { path, .. }) => path.clone(),
            Some(Row::File { path, .. }) => path.rsplit_once('/').map_or("", |(parent, _)| parent).to_string(),
            _ => String::new(),
        }
    }

    /// Opens the inline name row for a new entry or a rename.
    fn start_name(&mut self, kind: NameKind, window: &mut Window, cx: &mut Context<Self>) {
        let row = self.selected.and_then(|i| self.rows.get(i)).cloned();
        let (parent, target, depth, initial, placeholder, is_dir) = match kind {
            NameKind::File | NameKind::Folder => {
                let parent = match &row {
                    Some(Row::Folder { path, .. }) => path.clone(),
                    Some(Row::File { path, .. }) => path.rsplit_once('/').map_or("", |(p, _)| p).to_string(),
                    Some(Row::Input { .. }) => return,
                    _ => String::new(),
                };
                let depth = self.rows.iter().find(|r| !r.is_input() && r.path() == parent).and_then(Row::depth).map_or(0, |d| d + 1);
                let folder = kind == NameKind::Folder;
                let placeholder = if folder { "New folder name" } else { "New file name" };
                (parent, String::new(), depth, String::new(), placeholder, folder)
            }
            NameKind::Rename => {
                let Some(Row::Folder { path, .. } | Row::File { path, .. }) = row.as_ref() else { return };
                let folder = matches!(row.as_ref(), Some(Row::Folder { .. }));
                let name = path.rsplit('/').next().unwrap_or(path).to_string();
                let depth = row.as_ref().and_then(Row::depth).unwrap_or(0);
                (String::new(), path.clone(), depth, name, "New name", folder)
            }
        };
        if !self.expanded.contains(&parent) {
            self.set_expanded(parent.clone(), true, cx);
        }
        let input = cx.new(|cx| TextInput::new(placeholder, cx));
        input.update(cx, |input, cx| {
            if !initial.is_empty() {
                input.set_text(initial, cx);
                input.select_all_text(cx);
            }
        });
        self.input = Some(NameInput { kind, parent, target, is_dir, depth, input: input.clone() });
        self.rebuild();
        self.selected = self.rows.iter().position(Row::is_input);
        if let Some(index) = self.selected {
            self.scroll.scroll_to_item(index, ScrollStrategy::Center);
        }
        input.update(cx, |input, cx| input.focus(window, cx));
        cx.notify();
    }

    fn on_new_file(&mut self, _: &NewFile, window: &mut Window, cx: &mut Context<Self>) {
        self.start_name(NameKind::File, window, cx);
    }

    fn on_new_folder(&mut self, _: &NewFolder, window: &mut Window, cx: &mut Context<Self>) {
        self.start_name(NameKind::Folder, window, cx);
    }

    fn on_rename(&mut self, _: &RenameFile, window: &mut Window, cx: &mut Context<Self>) {
        self.start_name(NameKind::Rename, window, cx);
    }

    fn on_confirm_name(&mut self, _: &ConfirmName, window: &mut Window, cx: &mut Context<Self>) {
        let Some(input) = self.input.take() else { return };
        let name = input.input.read(cx).text().trim().to_string();
        self.rebuild();
        self.focus(window, cx);
        cx.notify();
        // An empty name, or a rename that keeps the name, changes nothing.
        let unchanged = input.kind == NameKind::Rename && input.target.rsplit('/').next() == Some(name.as_str());
        if name.is_empty() || unchanged {
            return;
        }
        match input.kind {
            NameKind::Rename => cx.emit(ExplorerEvent::Rename { path: input.target, name }),
            kind => cx.emit(ExplorerEvent::Create { parent: input.parent, name, folder: kind == NameKind::Folder }),
        }
    }

    fn on_cancel_name(&mut self, _: &CancelName, window: &mut Window, cx: &mut Context<Self>) {
        self.cancel_name(true, window, cx);
    }

    /// Closes the name row; back to the tree unless the user clicked somewhere else.
    fn cancel_name(&mut self, refocus: bool, window: &mut Window, cx: &mut Context<Self>) {
        if self.input.take().is_none() {
            return;
        }
        self.rebuild();
        if refocus {
            self.focus(window, cx);
        }
        cx.notify();
    }

    fn on_open_to_side(&mut self, _: &OpenToSide, _: &mut Window, cx: &mut Context<Self>) {
        if let Some(Row::File { path, .. }) = self.selected.and_then(|i| self.rows.get(i)) {
            cx.emit(ExplorerEvent::OpenToSide(path.clone()));
        }
    }

    fn on_reveal(&mut self, _: &RevealInFinder, _: &mut Window, cx: &mut Context<Self>) {
        if self.backend.is_remote() {
            return;
        }
        if let Some((path, _, _)) = self.selected_info() {
            cx.emit(ExplorerEvent::Reveal(path));
        }
    }

    fn on_cut(&mut self, _: &CutFile, _: &mut Window, cx: &mut Context<Self>) {
        if let Some((path, _, _)) = self.selected_info().filter(|(_, _, root)| !*root) {
            self.clipboard = Some(FileClipboard { path, cut: true });
            cx.notify();
        }
    }

    fn on_copy(&mut self, _: &CopyFile, _: &mut Window, cx: &mut Context<Self>) {
        if let Some((path, _, _)) = self.selected_info().filter(|(_, _, root)| !*root) {
            self.clipboard = Some(FileClipboard { path, cut: false });
            cx.notify();
        }
    }

    fn on_paste(&mut self, _: &PasteFile, _: &mut Window, cx: &mut Context<Self>) {
        let Some(clipboard) = self.clipboard.clone() else { return };
        let into = self.target_folder();
        if clipboard.cut && clipboard.path.rsplit_once('/').map_or("", |(parent, _)| parent) == into {
            return;
        }
        cx.emit(ExplorerEvent::Paste { from: clipboard.path, into, cut: clipboard.cut });
    }

    fn on_copy_path(&mut self, _: &CopyFilePath, _: &mut Window, cx: &mut Context<Self>) {
        if let Some((path, _, _)) = self.selected_info() {
            let abs = if path.is_empty() { self.backend.root().to_path_buf() } else { self.backend.root().join(&path) };
            cx.write_to_clipboard(gpui::ClipboardItem::new_string(abs.display().to_string()));
        }
    }

    fn on_copy_relative_path(&mut self, _: &CopyRelativePath, _: &mut Window, cx: &mut Context<Self>) {
        if let Some((path, _, false)) = self.selected_info() {
            cx.write_to_clipboard(gpui::ClipboardItem::new_string(path));
        }
    }

    fn on_delete(&mut self, _: &DeleteFile, window: &mut Window, cx: &mut Context<Self>) {
        let Some((path, is_dir, _)) = self.selected_info().filter(|(_, _, root)| !*root) else { return };
        let name = path.rsplit('/').next().unwrap_or(&path).to_string();
        let title = format!("Delete “{name}”?");
        let detail = if is_dir {
            "The folder and its contents will be moved to the Trash.".to_string()
        } else {
            "The file will be moved to the Trash.".to_string()
        };
        let answer = window.prompt(gpui::PromptLevel::Warning, &title, Some(&detail), &["Move to Trash", "Cancel"], cx);
        cx.spawn(async move |this, cx| {
            if answer.await == Ok(0) {
                this.update(cx, |_, cx| cx.emit(ExplorerEvent::Delete(path))).ok();
            }
        })
        .detach();
    }

    /// The right-click menu's rows and the tree's focus handle (its bindings give the shortcuts).
    fn context_menu_entries(&self) -> Option<(Vec<MenuEntry>, FocusHandle)> {
        if self.selected.is_some_and(|i| self.rows.get(i).is_some_and(Row::is_input)) {
            return None;
        }
        let (_, is_dir, root) = self.selected_info().unwrap_or((String::new(), true, true));
        #[cfg(target_os = "macos")]
        let reveal = "Reveal in Finder";
        #[cfg(target_os = "windows")]
        let reveal = "Show in File Explorer";
        #[cfg(all(unix, not(target_os = "macos")))]
        let reveal = "Show in File Manager";
        let entries: Vec<MenuEntry> = vec![
            Some(("New File", Box::new(NewFile), false)),
            Some(("New Folder", Box::new(NewFolder), false)),
            None,
            Some(("Open to Side", Box::new(OpenToSide), root || is_dir)),
            // A remote project's files aren't on this machine (client-server.md 3).
            Some((reveal, Box::new(RevealInFinder), self.backend.is_remote())),
            None,
            Some(("Cut", Box::new(CutFile), root)),
            Some(("Copy", Box::new(CopyFile), root)),
            Some(("Paste", Box::new(PasteFile), self.clipboard.is_none())),
            Some(("Copy Path", Box::new(CopyFilePath), false)),
            Some(("Copy Relative Path", Box::new(CopyRelativePath), root)),
            None,
            Some(("Rename", Box::new(RenameFile), root)),
            Some(("Delete", Box::new(DeleteFile), root)),
        ];
        Some((entries, self.focus.clone()))
    }

    fn open_context_menu(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some((entries, focus)) = self.context_menu_entries() else { return };
        #[cfg(target_os = "macos")]
        {
            let items = crate::native_menu::menu_items(entries, &focus, window);
            crate::native_menu::show(items, focus, self.right_click_at, window, cx);
        }
        #[cfg(not(target_os = "macos"))]
        {
            use gpui_kit::component::menu::PopupMenu;
            let menu = PopupMenu::build(window, cx, move |mut menu, _, _| {
                menu = menu.action_context(focus).min_w(px(220.));
                for entry in entries {
                    menu = match entry {
                        None => menu.separator(),
                        Some((label, action, disabled)) => menu.menu_with_disabled(label, action, disabled),
                    };
                }
                menu
            });
            let dismissed = cx.subscribe(&menu, |this, _, _: &gpui::DismissEvent, cx| {
                this.context_menu = None;
                cx.notify();
            });
            menu.read(cx).focus_handle(cx).focus(window, cx);
            self.context_menu = Some((menu, self.right_click_at, dismissed));
        }
        cx.notify();
    }

    /// A right-click on a row: select it (without opening a preview) and show its menu. The row is
    /// found by its path, since closing a name row shifts the indices rows were drawn with.
    fn on_row_right_click(&mut self, path: &str, root: bool, event: &MouseDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        cx.stop_propagation();
        self.cancel_name(false, window, cx);
        self.right_click_at = event.position;
        let index = if root { Some(0) } else { self.rows.iter().position(|row| !row.is_input() && row.path() == path) };
        if let Some(index) = index {
            self.highlight(index, cx);
            self.open_context_menu(window, cx);
        }
    }

    /// A right-click on the empty part of the tree acts on the root.
    fn on_empty_right_click(&mut self, event: &MouseDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        cx.stop_propagation();
        self.cancel_name(false, window, cx);
        self.right_click_at = event.position;
        self.highlight(0, cx);
        self.open_context_menu(window, cx);
    }

    // MARK: After file operations (called by the project)

    /// A new entry exists on disk: show it straight away (git will list it after the refresh).
    pub fn note_created(&mut self, path: &str, is_dir: bool, cx: &mut Context<Self>) {
        let parent = path.rsplit_once('/').map_or("", |(parent, _)| parent);
        self.expanded.insert(String::new());
        self.expanded.insert(parent.to_string());
        // Inside a folder read from disk (an ignored folder), its next listing shows it; git might
        // never list it when it's empty.
        let lazy = self.loaded.contains_key(parent) || self.is_lazy(parent);
        if is_dir && !lazy {
            self.local_dirs.insert(path.to_string());
        }
        let entry = FileEntry { path: path.to_string(), ignored: false, is_dir };
        match self.loaded.get_mut(parent) {
            Some(contents) if !contents.iter().any(|e| e.path == path) => {
                contents.push(entry);
                contents.sort_by(|a, b| a.path.cmp(&b.path));
            }
            Some(_) => {}
            None if !self.entries.iter().any(|e| e.path == path) => {
                self.entries.push(entry);
                self.entries.sort_by(|a, b| a.path.cmp(&b.path));
            }
            None => {}
        }
        self.selected_path = Some(path.to_string());
        self.rebuild();
        cx.notify();
    }

    /// An entry was renamed or moved: follow it in the tree, the clipboard and the open folders.
    pub fn note_moved(&mut self, from: &str, to: &str, cx: &mut Context<Self>) {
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
        for entry in &mut self.entries {
            if let Some(path) = moved(&entry.path) {
                entry.path = path;
            }
        }
        for contents in self.loaded.values_mut() {
            for entry in contents.iter_mut() {
                if let Some(path) = moved(&entry.path) {
                    entry.path = path;
                }
            }
        }
        let loaded = std::mem::take(&mut self.loaded);
        self.loaded = loaded.into_iter().map(|(dir, contents)| (moved(&dir).unwrap_or(dir), contents)).collect();
        self.entries.sort_by(|a, b| a.path.cmp(&b.path));
        self.local_dirs = self.local_dirs.drain().filter_map(|path| moved(&path)).collect();
        self.expanded = self.expanded.drain().filter_map(|path| moved(&path).or(Some(path))).collect();
        if let Some(path) = self.selected_path.as_deref().and_then(moved) {
            self.selected_path = Some(path);
        }
        if let Some(clipboard) = &mut self.clipboard
            && let Some(path) = moved(&clipboard.path)
        {
            clipboard.path = path;
        }
        self.rebuild();
        cx.notify();
    }

    /// A cut entry was pasted (moved): the clipboard is spent.
    pub fn note_pasted(&mut self, path: &str, cx: &mut Context<Self>) {
        if self.clipboard.as_ref().is_some_and(|clipboard| clipboard.cut && clipboard.path == path) {
            self.clipboard = None;
            cx.notify();
        }
    }

    /// An entry was moved to the Trash: drop it and select its neighbour.
    pub fn note_deleted(&mut self, path: &str, cx: &mut Context<Self>) {
        let under = |candidate: &str| candidate == path || candidate.strip_prefix(path).is_some_and(|rest| rest.starts_with('/'));
        // The nearest row outside the deleted entry keeps the keyboard going.
        let next = self
            .selected
            .and_then(|index| {
                self.rows
                    .iter()
                    .skip(index + 1)
                    .chain(self.rows[..index].iter().rev())
                    .find(|row| !row.is_input() && !under(row.path()))
                    .map(|row| row.path().to_string())
            })
            .filter(|path| !path.is_empty());
        self.entries.retain(|entry| !under(&entry.path));
        for contents in self.loaded.values_mut() {
            contents.retain(|entry| !under(&entry.path));
        }
        self.loaded.retain(|dir, _| !under(dir));
        self.local_dirs.retain(|dir| !under(dir));
        self.expanded.retain(|dir| !under(dir));
        if self.clipboard.as_ref().is_some_and(|clipboard| under(&clipboard.path)) {
            self.clipboard = None;
        }
        self.selected_path = next;
        self.rebuild();
        cx.notify();
    }

    // MARK: Drag and drop (spec 7.2)

    /// The drag moved: find the row under it (the list's rows are all one height) and the folder a
    /// drop there would land in. Outside the list there's no target.
    fn on_drag_hover(&mut self, event: &gpui::DragMoveEvent<DraggedEntry>, cx: &mut Context<Self>) {
        let from = event.drag(cx).path.clone();
        self.hover_drop(event.bounds, event.event.position, |into| can_move(&from, into), cx);
    }

    /// Files dragged in from Finder can go into any folder.
    fn on_external_hover(&mut self, event: &gpui::DragMoveEvent<gpui::ExternalPaths>, cx: &mut Context<Self>) {
        self.hover_drop(event.bounds, event.event.position, |_| true, cx);
    }

    /// Updates the drop target for a drag at `position` over the list (`bounds`).
    fn hover_drop(
        &mut self,
        bounds: gpui::Bounds<Pixels>,
        position: Point<Pixels>,
        allowed: impl Fn(&str) -> bool,
        cx: &mut Context<Self>,
    ) {
        let (target, hovered) = if bounds.contains(&position) {
            let offset = self.scroll.0.borrow().base_handle.offset();
            let y = f32::from(position.y - bounds.top() - offset.y);
            let index = (y / ROW_HEIGHT).floor().max(0.) as usize;
            // Below the last row: the root, like VS Code.
            let row = self.rows.get(index).cloned().unwrap_or(Row::Root);
            (drop_folder(&row).filter(|into| allowed(into)), Some(row))
        } else {
            (None, None)
        };
        // Resting on a closed folder opens it after a moment.
        match &hovered {
            Some(Row::Folder { path, .. }) if target.as_deref() == Some(path) && !self.expanded.contains(path) => {
                if self._expand_timer.as_ref().is_none_or(|(timer_path, _)| timer_path != path) {
                    let path = path.clone();
                    let task = cx.spawn({
                        let path = path.clone();
                        async move |this, cx| {
                            cx.background_executor().timer(std::time::Duration::from_millis(600)).await;
                            this.update(cx, |this, cx| {
                                if cx.has_active_drag() && this.drop_target.as_deref() == Some(path.as_str()) {
                                    this.set_expanded(path, true, cx);
                                }
                            })
                            .ok();
                        }
                    });
                    self._expand_timer = Some((path, task));
                }
            }
            _ => self._expand_timer = None,
        }
        if self.drop_target != target {
            self.drop_target = target;
            cx.notify();
        }
    }

    /// The drag was released over the list: after a Move / Cancel prompt, move the entry into
    /// the highlighted folder.
    fn on_drop_entry(&mut self, entry: &DraggedEntry, window: &mut Window, cx: &mut Context<Self>) {
        self._expand_timer = None;
        let Some(into) = self.drop_target.take() else { return };
        cx.notify();
        if !can_move(&entry.path, &into) {
            return;
        }
        let folder = if into.is_empty() { self.root_name.clone() } else { into.rsplit('/').next().unwrap_or(&into).to_string() };
        let title = format!("Move “{}” into “{folder}”?", entry.name);
        let answer = window.prompt(gpui::PromptLevel::Info, &title, None, &["Move", "Cancel"], cx);
        let from = entry.path.clone();
        cx.spawn(async move |this, cx| {
            if answer.await == Ok(0) {
                this.update(cx, |_, cx| cx.emit(ExplorerEvent::Move { from, into })).ok();
            }
        })
        .detach();
    }

    /// Files from Finder were dropped: copy them into the highlighted folder.
    fn on_drop_external(&mut self, paths: &gpui::ExternalPaths, cx: &mut Context<Self>) {
        self._expand_timer = None;
        let Some(into) = self.drop_target.take() else { return };
        cx.notify();
        if !paths.paths().is_empty() {
            cx.emit(ExplorerEvent::CopyIn { paths: paths.paths().to_vec(), into });
        }
    }

    /// Whether a row is in the folder a drag would drop into (it's highlighted).
    fn in_drop_zone(&self, row: &Row, cx: &gpui::App) -> bool {
        let Some(target) = self.drop_target.as_deref() else { return false };
        cx.has_active_drag()
            && match row {
                Row::Root => target.is_empty(),
                Row::Folder { path, .. } | Row::File { path, .. } => scry_core::file_ops::is_within(path, target),
                Row::Input { .. } => false,
            }
    }

    // MARK: Rendering

    fn render_row(&self, index: usize, focused: bool, theme: &Theme, cx: &mut Context<Self>) -> AnyElement {
        let row = &self.rows[index];
        if let Row::Input { depth, rename: _ } = row {
            let left = 4. + (*depth + 1) as f32 * INDENT;
            let Some(input) = &self.input else { return div().into_any_element() };
            let glyph = if input.is_dir { icons::for_folder(false) } else { icons::for_file(&input.target) };
            let field = input.input.clone();
            return div()
                .id(("explorer-input", index))
                .relative()
                .flex()
                .items_center()
                .gap_1p5()
                .h(px(ROW_HEIGHT))
                .w_full()
                .pl(px(left))
                .pr_3()
                // Enter / Esc reach the name row before the tree's own bindings; letters type.
                .key_context("ExplorerInput")
                .on_action(cx.listener(Self::on_confirm_name))
                .on_action(cx.listener(Self::on_cancel_name))
                .on_mouse_down(MouseButton::Right, cx.listener(|this, _: &MouseDownEvent, window, cx| {
                    cx.stop_propagation();
                    this.cancel_name(false, window, cx);
                }))
                // A click anywhere else cancels, leaving focus where the click put it.
                .on_mouse_down_out(cx.listener(|this, _, window, cx| this.cancel_name(false, window, cx)))
                .child(icon(glyph, 16.).text_color(theme.description))
                .child(
                    div()
                        .flex()
                        .flex_1()
                        .min_w_0()
                        .h(px(20.))
                        .rounded_sm()
                        .border_1()
                        .border_color(theme.focus_border)
                        .bg(theme.input_bg)
                        .px_1()
                        .child(field),
                )
                .into_any_element();
        }
        let is_selected = self.selected == Some(index);
        let depth = row.depth().map_or(0, |d| d + 1);
        let left = 4. + depth as f32 * INDENT;
        // A cut row waits for its Paste, dimmed like VS Code's.
        let cut = self.clipboard.as_ref().is_some_and(|clipboard| clipboard.cut && row.path() == clipboard.path);
        let row_path = row.path().to_string();
        let click_path = row_path.clone();
        let root = matches!(row, Row::Root);
        let in_drop_zone = self.in_drop_zone(row, cx);
        let dragged = match row {
            Row::Folder { path, name, .. } => Some(DraggedEntry { path: path.clone(), name: name.clone(), is_dir: true }),
            Row::File { path, name, .. } => Some(DraggedEntry { path: path.clone(), name: name.clone(), is_dir: false }),
            Row::Root | Row::Input { .. } => None,
        };

        let base = div()
            .id(("explorer-row", index))
            .relative()
            .flex()
            .items_center()
            .gap_1p5()
            .h(px(ROW_HEIGHT))
            .w_full()
            .pl(px(left))
            .pr_3()
            .cursor_pointer()
            .when(is_selected && focused, |d| d.bg(theme.list_active_bg).border_1().border_color(theme.list_focus_outline))
            .when(is_selected && !focused, |d| d.bg(theme.list_inactive_bg))
            .when(!is_selected, |d| d.hover(|s| s.bg(theme.list_hover_bg)))
            .when(cut, |d| d.opacity(0.55))
            .when(in_drop_zone, |d| d.bg(theme.list_drop_bg))
            // Rows drag to move (spec 7.2); a plain click still clicks.
            .when_some(dragged, |d, entry| {
                d.on_drag(entry, |entry, _, _, cx| {
                    let glyph = if entry.is_dir { icons::for_folder(false) } else { icons::for_file(&entry.path) };
                    cx.new(|_| DragPreview { name: entry.name.clone(), glyph })
                })
            })
            // Indent guides, one per level above this row.
            .children((1..depth).map(|level| {
                // VS Code's guides are a mid grey, visible on both themes.
                div()
                    .absolute()
                    .top_0()
                    .bottom_0()
                    .left(px(4. + level as f32 * INDENT + 7.))
                    .w(px(1.))
                    .bg(gpui::Hsla::from(theme.description).opacity(0.35))
            }))
            .on_mouse_down(MouseButton::Right, cx.listener(move |this, event: &MouseDownEvent, window, cx| {
                this.on_row_right_click(&row_path, root, event, window, cx);
            }))
            .on_click(cx.listener(move |this, event: &gpui::ClickEvent, window, cx| {
                window.focus(&this.focus, cx);
                // Closing a name row shifts the rows below it, so find the clicked row again.
                this.cancel_name(false, window, cx);
                let index = if root {
                    Some(0)
                } else {
                    this.rows.iter().position(|row| !row.is_input() && row.path() == click_path)
                };
                let Some(index) = index else { return };
                this.select(index, cx);
                match this.rows.get(index) {
                    Some(Row::File { path, .. }) if event.click_count() == 2 => cx.emit(ExplorerEvent::Open(path.clone())),
                    Some(Row::File { .. }) | Some(Row::Input { .. }) => {}
                    Some(_) => this.toggle(index, cx),
                    None => {}
                }
            }));

        let chevron = |open: bool| icon(if open { icons::CHEVRON_DOWN } else { icons::CHEVRON_RIGHT }, 16.);
        match row {
            Row::Root => base
                .child(chevron(self.expanded.contains("")).text_color(theme.foreground))
                .child(div().flex_1().truncate().font_weight(FontWeight::SEMIBOLD).child(self.root_name.clone()))
                .into_any_element(),
            Row::Folder { path, name, ignored, .. } => {
                let open = self.expanded.contains(path);
                let status = self.folder_statuses.get(path).copied();
                let color = self.name_color(theme, status, *ignored);
                base.child(chevron(open).text_color(theme.description))
                    .child(icon(icons::for_folder(open), 16.).text_color(color))
                    .child(div().flex_1().min_w_0().truncate().text_color(color).child(name.clone()))
                    .when_some(status, |d, status| d.child(icon(icons::CIRCLE_FILLED, 8.).text_color(status_color(theme, status))))
                    .into_any_element()
            }
            Row::File { path, name, ignored, .. } => {
                let status = self.statuses.get(path).copied();
                let color = self.name_color(theme, status, *ignored);
                // VS Code's Modern icons take the label's color (git status colors too).
                base.child(div().w(px(16.)).flex_none()) // aligns with folder chevrons
                    .child(icon(icons::for_file(path), 16.).text_color(color))
                    .child(div().flex_1().min_w_0().truncate().text_color(color).child(name.clone()))
                    .when_some(status, |d, status| {
                        d.child(
                            div()
                                .flex_none()
                                .text_size(px(11.))
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(status_color(theme, status))
                                .child(status.letter().to_string()),
                        )
                    })
                    .into_any_element()
            }
            Row::Input { .. } => div().into_any_element(),
        }
    }

    fn name_color(&self, theme: &Theme, status: Option<FileStatus>, ignored: bool) -> Rgba {
        match status {
            Some(status) => status_color(theme, status),
            None if ignored => theme.disabled,
            None => theme.foreground,
        }
    }
}

impl Render for Explorer {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        crate::frame_counter::rendered("Explorer");
        let theme = Theme::get(cx).clone();
        let focused = self.focus.is_focused(window);
        let vim = cx.global::<crate::settings::Settings>().config.vim_mode;
        let body: AnyElement = match &self.error {
            Some(error) => div().p_4().text_color(theme.description).child(error.clone()).into_any_element(),
            None => uniform_list(
                "explorer-rows",
                self.rows.len(),
                cx.processor(move |this, range: std::ops::Range<usize>, _, cx| {
                    let theme = Theme::get(cx).clone();
                    range.map(|i| this.render_row(i, focused, &theme, cx)).collect::<Vec<_>>()
                }),
            )
            .track_scroll(&self.scroll)
            .flex_1()
            .on_drag_move(cx.listener(|this, event: &gpui::DragMoveEvent<DraggedEntry>, _, cx| this.on_drag_hover(event, cx)))
            .on_drop(cx.listener(|this, entry: &DraggedEntry, window, cx| this.on_drop_entry(entry, window, cx)))
            .on_drag_move(cx.listener(|this, event: &gpui::DragMoveEvent<gpui::ExternalPaths>, _, cx| this.on_external_hover(event, cx)))
            .on_drop(cx.listener(|this, paths: &gpui::ExternalPaths, _, cx| this.on_drop_external(paths, cx)))
            .into_any_element(),
        };
        // `size_full`: this view is cached, so it's laid out as its own root.
        let context_menu = self.context_menu.as_ref().map(|(menu, at, _)| {
            gpui::deferred(gpui::anchored().position(*at).snap_to_window_with_margin(px(8.)).child(menu.clone())).with_priority(2).into_any_element()
        });
        div()
            .id("explorer")
            .key_context(match (self.input.is_some(), vim) {
                (true, _) => "ExplorerEditing",
                (false, true) => "Explorer vim",
                (false, false) => "Explorer",
            })
            .track_focus(&self.focus)
            .on_action(cx.listener(Self::select_next))
            .on_action(cx.listener(Self::select_previous))
            .on_action(cx.listener(Self::select_first))
            .on_action(cx.listener(Self::select_last))
            .on_action(cx.listener(Self::collapse))
            .on_action(cx.listener(Self::expand))
            .on_action(cx.listener(Self::toggle_selected))
            .on_action(cx.listener(Self::open_selected))
            .on_action(cx.listener(Self::on_new_file))
            .on_action(cx.listener(Self::on_new_folder))
            .on_action(cx.listener(Self::on_open_to_side))
            .on_action(cx.listener(Self::on_reveal))
            .on_action(cx.listener(Self::on_cut))
            .on_action(cx.listener(Self::on_copy))
            .on_action(cx.listener(Self::on_paste))
            .on_action(cx.listener(Self::on_copy_path))
            .on_action(cx.listener(Self::on_copy_relative_path))
            .on_action(cx.listener(Self::on_rename))
            .on_action(cx.listener(Self::on_delete))
            .on_mouse_down(MouseButton::Right, cx.listener(Self::on_empty_right_click))
            .flex()
            .flex_col()
            .size_full()
            .min_h_0()
            .child(body)
            .children(context_menu)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui::{Entity, TestAppContext};

    fn entry(path: &str, ignored: bool, is_dir: bool) -> FileEntry {
        FileEntry { path: path.into(), ignored, is_dir }
    }

    /// Visible rows as indented strings: folders end in `/`, ignored rows are marked `(ignored)`.
    fn rows(explorer: &Explorer) -> Vec<String> {
        explorer
            .rows
            .iter()
            .map(|row| match row {
                Row::Root => "# root".to_string(),
                Row::Folder { name, depth, ignored, .. } => {
                    format!("{}{name}/{}", "  ".repeat(*depth), if *ignored { " (ignored)" } else { "" })
                }
                Row::File { name, depth, ignored, .. } => {
                    format!("{}{name}{}", "  ".repeat(*depth), if *ignored { " (ignored)" } else { "" })
                }
                Row::Input { depth, rename } => format!("{}<input{}>", "  ".repeat(*depth), if *rename { " rename" } else { "" }),
            })
            .collect()
    }

    #[gpui::test]
    fn builds_a_sorted_compacted_tree_with_lazy_ignored_folders(cx: &mut TestAppContext) {
        cx.update(|cx| cx.set_global(Theme::dark_2026()));
        let temp = std::env::temp_dir().join(format!("scry-explorer-{}", std::process::id()));
        std::fs::create_dir_all(temp.join("target/debug")).unwrap();
        std::fs::write(temp.join("target/debug/app"), "").unwrap();
        let explorer = cx.new(|cx| Explorer::new(crate::backend::test_backend(&temp, cx), cx));
        explorer.update(cx, |e, cx| {
            e.set_files(
                Ok(vec![
                    entry("README.md", false, false),
                    entry("Cargo.toml", false, false),
                    entry("crates/app/src/main.rs", false, false),
                    entry("crates/app/src/ui/tab.rs", false, false),
                    entry("build.log", true, false),
                    entry("target", true, true),
                ]),
                cx,
            );
            // Closed folders show; the root is open.
            assert_eq!(rows(e), ["# root", "crates/app/src/", "target/ (ignored)", "build.log (ignored)", "Cargo.toml", "README.md"]);

            e.set_expanded("crates/app/src".into(), true, cx);
            e.set_expanded("target".into(), true, cx); // read from disk
            assert_eq!(
                rows(e),
                [
                    "# root",
                    "crates/app/src/",
                    "  ui/",
                    "  main.rs",
                    "target/ (ignored)",
                    "  debug/ (ignored)",
                    "build.log (ignored)",
                    "Cargo.toml",
                    "README.md",
                ]
            );
        });
        let _ = std::fs::remove_dir_all(&temp);
    }

    #[gpui::test]
    fn folders_take_the_strongest_status_inside(cx: &mut TestAppContext) {
        cx.update(|cx| cx.set_global(Theme::dark_2026()));
        let explorer = cx.new(|cx| Explorer::new(crate::backend::test_backend(std::env::temp_dir(), cx), cx));
        let out = format!(
            "1 .M N... 100644 100644 100644 {o} {o} src/a.rs\0? src/ui/new.rs\0",
            o = "1111111111111111111111111111111111111111"
        );
        let status = scry_core::status::parse_porcelain_v2(&out);
        explorer.update(cx, |e, cx| {
            e.set_status(Some(&status), Some(""), cx);
            assert_eq!(e.folder_statuses.get("src"), Some(&FileStatus::Modified), "modified beats untracked");
            assert_eq!(e.folder_statuses.get("src/ui"), Some(&FileStatus::Untracked));
            assert_eq!(e.statuses.get("src/a.rs"), Some(&FileStatus::Modified));
            // The tree at `src` inside the repository: its own relative paths.
            e.set_status(Some(&status), Some("src"), cx);
            assert_eq!(e.statuses.get("a.rs"), Some(&FileStatus::Modified));
            assert_eq!(e.folder_statuses.get("ui"), Some(&FileStatus::Untracked));
            assert_eq!(e.statuses.len(), 2);
            // Outside git: no decorations.
            e.set_status(Some(&status), None, cx);
            assert!(e.statuses.is_empty() && e.folder_statuses.is_empty());
        });
    }

    fn two_file_tree(cx: &mut TestAppContext) -> Entity<Explorer> {
        cx.update(|cx| cx.set_global(Theme::dark_2026()));
        let explorer = cx.new(|cx| Explorer::new(crate::backend::test_backend(std::env::temp_dir(), cx), cx));
        explorer.update(cx, |e, cx| {
            e.set_files(Ok(vec![entry("src/lib.rs", false, false), entry("src/main.rs", false, false)]), cx);
            e.set_expanded("src".into(), true, cx);
        });
        explorer
    }

    fn select_path(explorer: &mut Explorer, path: &str) {
        explorer.selected = explorer.rows.iter().position(|row| row.path() == path);
    }

    fn name_input(cx: &mut Context<Explorer>, kind: NameKind, parent: &str, target: &str, depth: usize) -> NameInput {
        let input = cx.new(|cx| TextInput::new("name", cx));
        NameInput { kind, parent: parent.into(), target: target.into(), is_dir: kind == NameKind::Folder, depth, input }
    }

    #[gpui::test]
    fn the_name_row_sits_under_the_target_folder_or_replaces_the_renamed_row(cx: &mut TestAppContext) {
        let explorer = two_file_tree(cx);
        explorer.update(cx, |e, cx| {
            assert_eq!(rows(e), ["# root", "src/", "  lib.rs", "  main.rs"]);

            // New File in the selected folder: first child, VS Code style.
            select_path(e, "src");
            e.input = Some(name_input(cx, NameKind::File, "src", "", 1));
            e.rebuild();
            assert_eq!(rows(e), ["# root", "src/", "  <input>", "  lib.rs", "  main.rs"]);

            // Rename replaces the row it renames.
            e.input = None;
            select_path(e, "src/main.rs");
            e.input = Some(name_input(cx, NameKind::Rename, "", "src/main.rs", 1));
            e.rebuild();
            assert_eq!(rows(e), ["# root", "src/", "  lib.rs", "  <input rename>"]);
        });
    }

    #[gpui::test]
    fn new_files_and_paste_use_the_selected_folder_or_the_file_s_parent(cx: &mut TestAppContext) {
        let explorer = two_file_tree(cx);
        explorer.update(cx, |e, _| {
            select_path(e, "");
            assert_eq!(e.target_folder(), "", "the root row");
            select_path(e, "src");
            assert_eq!(e.target_folder(), "src", "a folder uses itself");
            select_path(e, "src/main.rs");
            assert_eq!(e.target_folder(), "src", "a file uses its folder");
        });
    }

    #[gpui::test]
    fn the_context_menu_disables_what_the_target_can_t(cx: &mut TestAppContext) {
        let explorer = two_file_tree(cx);
        explorer.update(cx, |e, cx| {
            let disabled = |entries: &[MenuEntry], label: &str| {
                entries
                    .iter()
                    .find_map(|entry| match entry {
                        Some((name, _, disabled)) if *name == label => Some(*disabled),
                        _ => None,
                    })
                    .unwrap_or_else(|| panic!("no {label} item"))
            };

            select_path(e, "src/main.rs");
            let (file_entries, _) = e.context_menu_entries().unwrap();
            assert!(!disabled(&file_entries, "Open to Side"));
            assert!(!disabled(&file_entries, "Cut"));
            assert!(disabled(&file_entries, "Paste"), "nothing copied yet");

            select_path(e, "src");
            let (folder_entries, _) = e.context_menu_entries().unwrap();
            assert!(disabled(&folder_entries, "Open to Side"), "a folder can't open in a tab");
            assert!(!disabled(&folder_entries, "Cut"));

            select_path(e, "");
            let (root_entries, _) = e.context_menu_entries().unwrap();
            assert!(disabled(&root_entries, "Cut"), "the root can't be cut");
            assert!(disabled(&root_entries, "Rename"), "the root can't be renamed");
            assert!(disabled(&root_entries, "Delete"), "the root can't be deleted");

            e.clipboard = Some(FileClipboard { path: "src/lib.rs".into(), cut: false });
            let (with_clipboard, _) = e.context_menu_entries().unwrap();
            assert!(!disabled(&with_clipboard, "Paste"));

            e.input = Some(name_input(cx, NameKind::File, "src", "", 1));
            e.rebuild();
            assert!(e.context_menu_entries().is_none(), "no menu on the name row");
        });
    }

    #[gpui::test]
    fn pasting_a_cut_entry_spends_the_clipboard(cx: &mut TestAppContext) {
        let explorer = two_file_tree(cx);
        explorer.update(cx, |e, cx| {
            e.clipboard = Some(FileClipboard { path: "src/lib.rs".into(), cut: true });
            e.note_pasted("src/lib.rs", cx);
            assert!(e.clipboard.is_none(), "a cut is spent once pasted");

            e.clipboard = Some(FileClipboard { path: "src/lib.rs".into(), cut: false });
            e.note_pasted("src/lib.rs", cx);
            assert!(e.clipboard.is_some(), "a copy can be pasted again");
        });
    }

    #[gpui::test]
    fn an_empty_folder_created_this_session_survives_a_refresh(cx: &mut TestAppContext) {
        let explorer = two_file_tree(cx);
        explorer.update(cx, |e, cx| {
            e.note_created("src/empty", true, cx);
            assert!(rows(e).contains(&"  empty/".to_string()), "created folder shows at once: {:?}", rows(e));

            // A file inside it before git sees either still shows under one folder row.
            e.note_created("src/empty/a.txt", false, cx);
            assert_eq!(rows(e).iter().filter(|row| *row == "  empty/").count(), 1, "one folder row: {:?}", rows(e));
            assert!(rows(e).contains(&"    a.txt".to_string()), "the file shows: {:?}", rows(e));

            // git never lists an empty folder, so the refresh's list doesn't have it either.
            e.set_files(Ok(vec![entry("src/lib.rs", false, false), entry("src/main.rs", false, false)]), cx);
            assert!(rows(e).contains(&"  empty/".to_string()), "and stays after a refresh: {:?}", rows(e));

            // Once git lists something inside, its own folder takes over.
            e.set_files(
                Ok(vec![
                    entry("src/empty/a.txt", false, false),
                    entry("src/lib.rs", false, false),
                    entry("src/main.rs", false, false),
                ]),
                cx,
            );
            assert!(e.local_dirs.is_empty(), "the empty-folder stand-in is dropped");
            assert!(rows(e).contains(&"  empty/".to_string()), "the folder is still there: {:?}", rows(e));
        });
    }

    #[test]
    fn drops_land_in_the_folder_and_never_inside_the_dragged_entry() {
        let file = Row::File { path: "src/main.rs".into(), name: "main.rs".into(), depth: 1, ignored: false };
        let folder = Row::Folder { path: "src".into(), name: "src".into(), depth: 0, ignored: false };
        assert_eq!(drop_folder(&file).as_deref(), Some("src"), "a file's folder");
        assert_eq!(drop_folder(&folder).as_deref(), Some("src"), "the folder itself");
        assert_eq!(drop_folder(&Row::Root).as_deref(), Some(""), "the root");
        assert_eq!(drop_folder(&Row::Input { depth: 0, rename: false }), None);

        assert!(can_move("src/main.rs", "docs"));
        assert!(can_move("src/main.rs", ""), "up to the root");
        assert!(!can_move("src/main.rs", "src"), "already there");
        assert!(!can_move("src", "src"), "into itself");
        assert!(!can_move("src", "src/ui"), "into its own subfolder");
        assert!(can_move("src", "srcs"), "a folder that only starts with the same letters");
    }

    /// A real mouse drag: press on a file row, drag onto a folder row (it and its rows light up),
    /// release to move (spec 7.2).
    #[gpui::test]
    fn dragging_a_row_onto_a_folder_moves_it(cx: &mut TestAppContext) {
        use gpui::{Modifiers, point};
        cx.update(|cx| {
            cx.set_global(Theme::dark_2026());
            cx.set_global(crate::settings::Settings::defaults());
        });
        let (explorer, vcx) = cx.add_window_view(|_, cx| Explorer::new(crate::backend::test_backend(std::env::temp_dir(), cx), cx));
        explorer.update(vcx, |e, cx| {
            e.set_files(
                Ok(vec![entry("docs/readme.md", false, false), entry("src/lib.rs", false, false), entry("src/main.rs", false, false)]),
                cx,
            );
            e.set_expanded("src".into(), true, cx);
            e.set_expanded("docs".into(), true, cx);
        });
        assert_eq!(explorer.read_with(vcx, |e, _| rows(e)), ["# root", "docs/", "  readme.md", "src/", "  lib.rs", "  main.rs"]);
        let moves = std::rc::Rc::new(std::cell::RefCell::new(Vec::new()));
        let seen = moves.clone();
        vcx.update(|_, cx| {
            cx.subscribe(&explorer, move |_, event: &ExplorerEvent, _| {
                if let ExplorerEvent::Move { from, into } = event {
                    seen.borrow_mut().push((from.clone(), into.clone()));
                }
            })
            .detach();
        });
        vcx.run_until_parked();

        let row_y = |index: usize| px(index as f32 * ROW_HEIGHT + ROW_HEIGHT / 2.);
        let main_rs = point(px(80.), row_y(5));
        vcx.simulate_mouse_down(main_rs, MouseButton::Left, Modifiers::none());
        vcx.simulate_mouse_move(point(px(90.), row_y(5) - px(10.)), MouseButton::Left, Modifiers::none());
        // Over readme.md: the drop goes to its folder, docs.
        vcx.simulate_mouse_move(point(px(80.), row_y(2)), MouseButton::Left, Modifiers::none());
        explorer.read_with(vcx, |e, cx| {
            assert_eq!(e.drop_target.as_deref(), Some("docs"));
            assert!(e.in_drop_zone(&e.rows[1], cx) && e.in_drop_zone(&e.rows[2], cx), "docs and its rows light up");
            assert!(!e.in_drop_zone(&e.rows[3], cx), "src doesn't");
        });
        // Over its own folder: nowhere to go.
        vcx.simulate_mouse_move(point(px(80.), row_y(4)), MouseButton::Left, Modifiers::none());
        assert_eq!(explorer.read_with(vcx, |e, _| e.drop_target.clone()), None, "already in src");

        // The drop asks first: Cancel leaves everything where it was…
        vcx.simulate_mouse_move(point(px(80.), row_y(1)), MouseButton::Left, Modifiers::none());
        vcx.simulate_mouse_up(point(px(80.), row_y(1)), MouseButton::Left, Modifiers::none());
        assert_eq!(explorer.read_with(vcx, |e, _| e.drop_target.clone()), None, "the highlight is gone");
        assert!(vcx.has_pending_prompt(), "Move / Cancel");
        vcx.simulate_prompt_answer("Cancel");
        vcx.run_until_parked();
        assert!(moves.borrow().is_empty(), "cancelled");

        // …and Move moves.
        vcx.simulate_mouse_down(main_rs, MouseButton::Left, Modifiers::none());
        vcx.simulate_mouse_move(point(px(90.), row_y(5) - px(10.)), MouseButton::Left, Modifiers::none());
        vcx.simulate_mouse_move(point(px(80.), row_y(1)), MouseButton::Left, Modifiers::none());
        vcx.simulate_mouse_up(point(px(80.), row_y(1)), MouseButton::Left, Modifiers::none());
        vcx.simulate_prompt_answer("Move");
        vcx.run_until_parked();
        assert_eq!(*moves.borrow(), [("src/main.rs".to_string(), "docs".to_string())]);
    }

    /// Files dragged in from Finder are copied into the folder they're dropped on (spec 7.2).
    #[gpui::test]
    fn dropping_files_from_finder_copies_them_in(cx: &mut TestAppContext) {
        use gpui::{ExternalPaths, FileDropEvent, point};
        cx.update(|cx| {
            cx.set_global(Theme::dark_2026());
            cx.set_global(crate::settings::Settings::defaults());
        });
        let (explorer, vcx) = cx.add_window_view(|_, cx| Explorer::new(crate::backend::test_backend(std::env::temp_dir(), cx), cx));
        explorer.update(vcx, |e, cx| {
            e.set_files(Ok(vec![entry("docs/readme.md", false, false), entry("main.rs", false, false)]), cx);
            e.set_expanded("docs".into(), true, cx);
        });
        assert_eq!(explorer.read_with(vcx, |e, _| rows(e)), ["# root", "docs/", "  readme.md", "main.rs"]);
        let copies = std::rc::Rc::new(std::cell::RefCell::new(Vec::new()));
        let seen = copies.clone();
        vcx.update(|_, cx| {
            cx.subscribe(&explorer, move |_, event: &ExplorerEvent, _| {
                if let ExplorerEvent::CopyIn { paths, into } = event {
                    seen.borrow_mut().push((paths.clone(), into.clone()));
                }
            })
            .detach();
        });
        vcx.run_until_parked();

        let row_y = |index: usize| px(index as f32 * ROW_HEIGHT + ROW_HEIGHT / 2.);
        let photo = std::path::PathBuf::from("/Users/someone/Desktop/photo.png");
        vcx.simulate_event(FileDropEvent::Entered {
            position: point(px(80.), row_y(3)),
            paths: ExternalPaths(vec![photo.clone()].into()),
        });
        // Over readme.md: into docs, which lights up.
        vcx.simulate_event(FileDropEvent::Pending { position: point(px(80.), row_y(2)) });
        explorer.read_with(vcx, |e, cx| {
            assert_eq!(e.drop_target.as_deref(), Some("docs"));
            assert!(e.in_drop_zone(&e.rows[1], cx));
        });
        vcx.simulate_event(FileDropEvent::Submit { position: point(px(80.), row_y(2)) });
        assert_eq!(*copies.borrow(), [(vec![photo], "docs".to_string())], "no prompt for a copy");
        assert_eq!(explorer.read_with(vcx, |e, _| e.drop_target.clone()), None);
    }

    #[gpui::test]
    fn resting_a_drag_on_a_closed_folder_opens_it(cx: &mut TestAppContext) {
        use gpui::{Modifiers, point};
        cx.update(|cx| {
            cx.set_global(Theme::dark_2026());
            cx.set_global(crate::settings::Settings::defaults());
        });
        let (explorer, vcx) = cx.add_window_view(|_, cx| Explorer::new(crate::backend::test_backend(std::env::temp_dir(), cx), cx));
        explorer.update(vcx, |e, cx| {
            e.set_files(Ok(vec![entry("docs/readme.md", false, false), entry("main.rs", false, false)]), cx);
        });
        assert_eq!(explorer.read_with(vcx, |e, _| rows(e)), ["# root", "docs/", "main.rs"]);
        vcx.run_until_parked();

        let row_y = |index: usize| px(index as f32 * ROW_HEIGHT + ROW_HEIGHT / 2.);
        vcx.simulate_mouse_down(point(px(80.), row_y(2)), MouseButton::Left, Modifiers::none());
        vcx.simulate_mouse_move(point(px(90.), row_y(2) - px(10.)), MouseButton::Left, Modifiers::none());
        vcx.simulate_mouse_move(point(px(80.), row_y(1)), MouseButton::Left, Modifiers::none());
        assert!(!explorer.read_with(vcx, |e, _| e.expanded.contains("docs")), "not straight away");
        vcx.executor().advance_clock(std::time::Duration::from_millis(700));
        vcx.run_until_parked();
        assert!(explorer.read_with(vcx, |e, _| e.expanded.contains("docs")), "opened after a moment");
        vcx.simulate_mouse_up(point(px(80.), row_y(1)), MouseButton::Left, Modifiers::none());
    }
}
