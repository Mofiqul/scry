//! VS Code's file explorer (spec Article 7): every file in the repo as a tree with a
//! root row, folders first, single-folder chains compacted (`src/ui`), gitignored entries dimmed,
//! git decorations (colored names, status letters, a dot on folders holding changes) and indent
//! guides. Ignored folders are read from disk only when opened.

use std::collections::{BTreeMap, HashMap, HashSet};

use gpui::{
    AnyElement, Context, EventEmitter, FocusHandle, FontWeight, IntoElement, Render, Rgba, ScrollStrategy,
    UniformListScrollHandle, Window, div, prelude::*, px, uniform_list,
};
use scry_core::{FileEntry, FileStatus, Repository, Status};

use crate::actions::*;
use crate::file_list::status_color;
use crate::icons::{self, icon};
use crate::theme::Theme;

const ROW_HEIGHT: f32 = 22.0;
const INDENT: f32 = 12.0;

pub enum ExplorerEvent {
    /// A file was selected (single click / keyboard).
    Selected(String),
    /// Enter / `o` / double-click on a file.
    Open(String),
}

#[derive(Clone, Debug, PartialEq)]
enum Row {
    /// The repository folder itself.
    Root,
    /// `path` is the folder that opens (the last of a compacted chain); `name` what's shown.
    Folder { path: String, name: String, depth: usize, ignored: bool },
    File { path: String, name: String, depth: usize, ignored: bool },
}

impl Row {
    fn path(&self) -> &str {
        match self {
            Row::Root => "",
            Row::Folder { path, .. } | Row::File { path, .. } => path,
        }
    }
    fn depth(&self) -> Option<usize> {
        match self {
            Row::Root => None,
            Row::Folder { depth, .. } | Row::File { depth, .. } => Some(*depth),
        }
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

pub struct Explorer {
    repository: Repository,
    root_name: String,
    entries: Vec<FileEntry>,
    /// Contents of lazily listed folders that have been opened, by folder path.
    loaded: HashMap<String, Vec<FileEntry>>,
    statuses: HashMap<String, FileStatus>,
    folder_statuses: HashMap<String, FileStatus>,
    /// Open folders by path ("" is the root).
    expanded: HashSet<String>,
    rows: Vec<Row>,
    selected: Option<usize>,
    selected_path: Option<String>,
    focus: FocusHandle,
    scroll: UniformListScrollHandle,
    error: Option<String>,
}

impl EventEmitter<ExplorerEvent> for Explorer {}

impl Explorer {
    pub fn new(repository: Repository, cx: &mut Context<Self>) -> Self {
        let mut this = Self {
            root_name: repository.name(),
            repository,
            entries: Vec::new(),
            loaded: HashMap::new(),
            statuses: HashMap::new(),
            folder_statuses: HashMap::new(),
            expanded: HashSet::from([String::new()]),
            rows: Vec::new(),
            selected: None,
            selected_path: None,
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
                self.error = None;
                // Re-read opened lazy folders: their contents may have changed too.
                let open: Vec<(String, bool)> = self.loaded.keys().map(|p| (p.clone(), self.lazy_is_ignored(p))).collect();
                for (path, ignored) in open {
                    let contents = self.repository.list_dir(&path, ignored);
                    self.loaded.insert(path, contents);
                }
            }
            Err(error) => self.error = Some(error),
        }
        self.rebuild();
        cx.notify();
    }

    /// Git decorations from the latest status.
    pub fn set_status(&mut self, status: &Status, cx: &mut Context<Self>) {
        self.statuses.clear();
        self.folder_statuses.clear();
        for change in &status.changes {
            let entry = self.statuses.entry(change.path.clone()).or_insert(change.status);
            if rank(change.status) > rank(*entry) {
                *entry = change.status;
            }
            let mut dir = change.path.as_str();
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

        // Keep the selection on the same path.
        self.selected = match &self.selected_path {
            Some(path) => self.rows.iter().position(|r| r.path() == path).or(self.selected.map(|i| i.min(self.rows.len() - 1))),
            None => None,
        };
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
                let contents = self.repository.list_dir(&path, ignored);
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
                let contents = self.repository.list_dir(&dir, ignored);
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
        let changed = self.selected != Some(index);
        self.selected = Some(index);
        self.selected_path = Some(row.path().to_string());
        self.scroll.scroll_to_item(index, ScrollStrategy::Center);
        if changed && let Row::File { path, .. } = row {
            cx.emit(ExplorerEvent::Selected(path.clone()));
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
            Row::File { .. } => false,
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
            Row::File { .. } => return,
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

    // MARK: Rendering

    fn render_row(&self, index: usize, focused: bool, theme: &Theme, cx: &mut Context<Self>) -> AnyElement {
        let row = &self.rows[index];
        let is_selected = self.selected == Some(index);
        let depth = row.depth().map_or(0, |d| d + 1);
        let left = 4. + depth as f32 * INDENT;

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
            .on_click(cx.listener(move |this, event: &gpui::ClickEvent, window, cx| {
                window.focus(&this.focus, cx);
                this.select(index, cx);
                match this.rows.get(index) {
                    Some(Row::File { path, .. }) if event.click_count() == 2 => cx.emit(ExplorerEvent::Open(path.clone())),
                    Some(Row::File { .. }) => {}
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
            .into_any_element(),
        };
        // `size_full`: this view is cached, so it's laid out as its own root.
        div()
            .id("explorer")
            .key_context(if vim { "Explorer vim" } else { "Explorer" })
            .track_focus(&self.focus)
            .on_action(cx.listener(Self::select_next))
            .on_action(cx.listener(Self::select_previous))
            .on_action(cx.listener(Self::select_first))
            .on_action(cx.listener(Self::select_last))
            .on_action(cx.listener(Self::collapse))
            .on_action(cx.listener(Self::expand))
            .on_action(cx.listener(Self::toggle_selected))
            .on_action(cx.listener(Self::open_selected))
            .flex()
            .flex_col()
            .size_full()
            .min_h_0()
            .child(body)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui::{TestAppContext};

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
            })
            .collect()
    }

    #[gpui::test]
    fn builds_a_sorted_compacted_tree_with_lazy_ignored_folders(cx: &mut TestAppContext) {
        cx.update(|cx| cx.set_global(Theme::dark_2026()));
        let temp = std::env::temp_dir().join(format!("scry-explorer-{}", std::process::id()));
        std::fs::create_dir_all(temp.join("target/debug")).unwrap();
        std::fs::write(temp.join("target/debug/app"), "").unwrap();
        let explorer = cx.new(|cx| Explorer::new(Repository::new(&temp), cx));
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
        let explorer = cx.new(|cx| Explorer::new(Repository::new(std::env::temp_dir()), cx));
        let out = format!(
            "1 .M N... 100644 100644 100644 {o} {o} src/a.rs\0? src/ui/new.rs\0",
            o = "1111111111111111111111111111111111111111"
        );
        let status = scry_core::status::parse_porcelain_v2(&out);
        explorer.update(cx, |e, cx| {
            e.set_status(&status, cx);
            assert_eq!(e.folder_statuses.get("src"), Some(&FileStatus::Modified), "modified beats untracked");
            assert_eq!(e.folder_statuses.get("src/ui"), Some(&FileStatus::Untracked));
            assert_eq!(e.statuses.get("src/a.rs"), Some(&FileStatus::Modified));
        });
    }
}
