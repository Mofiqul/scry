//! Open tabs are restored on relaunch (spec 3.4). Stored as `~/.config/scry/session.toml`.

use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Session {
    pub tabs: Vec<TabState>,
    /// Index of the active tab.
    pub active: usize,
    pub window: Option<WindowState>,
}

impl Default for Session {
    fn default() -> Self {
        Self { tabs: Vec::new(), active: 0, window: None }
    }
}

/// One project tab and its layout.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct TabState {
    /// The SSH host the project is on (client-server.md 6.1); `None` for this machine.
    pub host: Option<String>,
    /// The project's folder, on its host.
    pub path: PathBuf,
    /// `true` for inline, `false` for side by side.
    pub inline: bool,
    pub show_files: bool,
    pub show_agent: bool,
    pub files_width: f32,
    /// The bottom panel under the editor (Problems, spec 4.3): shown, and its height.
    pub show_panel: bool,
    pub panel_height: f32,
    pub agent_width: f32,
    /// File list shown as a folder tree rather than a flat list.
    pub tree: bool,
    /// The left pane shows the Explorer rather than Source Control (sessions before `left_view`).
    pub explorer: bool,
    /// The side pane's view (spec 6.1): `explorer`, `source-control` or `search`.
    pub left_view: Option<String>,
    /// The Search view's fields (spec 6.8).
    pub search: crate::search::SearchFields,
    /// Open file tabs and which one is active: from before editor groups, read into one group.
    pub files: Vec<String>,
    pub active_file: Option<usize>,
    /// Quick Open's recently opened files, most recent first.
    pub recent: Vec<String>,
    /// The editor groups from before tabs (spec 9.8); read into tabs (`spaces_or_migrated`).
    pub groups: Option<GroupLayout>,
    /// The active group, by its place in reading order (with `groups`).
    pub active_group: usize,
    /// The project's tabs (spec 9.8), each a split tree of one-item panes.
    pub spaces: Vec<SpaceState>,
    /// The active tab.
    pub active_space: usize,
    /// The Explorer's folder (spec 12.6).
    pub explorer_root: Option<PathBuf>,
    /// The agent panel's threads, by their server ids (client-server.md 4.9), and the shown one
    /// (its place among them).
    pub agent_thread_ids: Vec<u64>,
    pub active_agent_thread: Option<usize>,
    /// Threads kept here from before they lived on the server: handed to it once, then empty.
    pub agent_threads: Vec<AgentThreadState>,
}

/// An agent thread kept across launches (spec 14.1): its transcript, and the agent's session to
/// load again when it's next used. The agent is named, not stored (its environment can hold
/// keys); it's looked up among the agents found at the time.
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct AgentThreadState {
    pub agent: String,
    pub cwd: PathBuf,
    pub title: String,
    pub session_id: Option<String>,
    /// Whether the agent said it can load sessions.
    pub load_session: bool,
    pub entries: Vec<SavedEntry>,
}

/// One entry of a kept thread's transcript.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum SavedEntry {
    User { text: String },
    Agent { text: String },
    Thought { text: String },
    /// A tool call: ACP's `kind` and `status` names, and its input as JSON.
    Tool { title: String, kind: String, status: String, text: String, raw_input: Option<String> },
    Notice { text: String },
}

/// One tab (spec 9.8): its split tree, each pane holding one kept item, and the focused pane by
/// its place in reading order.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct SpaceState {
    pub layout: GroupLayout,
    pub active_pane: usize,
    /// Panes floating above the splits (spec 9.8).
    pub floating: Vec<FloatState>,
}

impl Default for SpaceState {
    fn default() -> Self {
        Self { layout: GroupLayout::Group(GroupState::default()), active_pane: 0, floating: Vec::new() }
    }
}

/// A floating pane: its kept item and its place, as fractions of the tab's area.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct FloatState {
    pub pane: GroupState,
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
}

/// A tab's split tree (spec 9.8), as the session keeps it.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum GroupLayout {
    /// `row`: side by side; otherwise one above the other. (First: a group's fields are all
    /// optional, so it would match a split too.)
    Split { row: bool, ratios: Vec<f32>, children: Vec<GroupLayout> },
    Group(GroupState),
}

/// One pane's kept item (a list, as groups before tabs kept several; `active` picks one).
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct GroupState {
    pub tabs: Vec<SavedTab>,
    pub active: Option<usize>,
}

/// A kept tab: a file (relative to the project's folder, or absolute outside it), or a terminal
/// (its id on the server, to adopt it again; a fresh shell when it's gone).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum SavedTab {
    File { file: String },
    Terminal { terminal: Option<u64> },
}

impl Default for TabState {
    fn default() -> Self {
        Self { host: None, path: PathBuf::new(), inline: false, show_files: true, show_agent: true, files_width: 280.0, show_panel: false, panel_height: 200.0, agent_width: 400.0, tree: false, explorer: false, left_view: None, search: Default::default(), files: Vec::new(), active_file: None, recent: Vec::new(), groups: None, active_group: 0, spaces: Vec::new(), active_space: 0, explorer_root: None, agent_thread_ids: Vec::new(), active_agent_thread: None, agent_threads: Vec::new() }
    }
}

impl TabState {
    /// The tabs and the active one. A session from before tabs (spec 3.4): its split tree becomes
    /// the first tab, each group showing its active item, and every other item it kept gets a tab
    /// of its own; from before groups, its file tabs, the active one first.
    pub fn spaces_or_migrated(&self) -> (Vec<SpaceState>, usize) {
        if !self.spaces.is_empty() {
            return (self.spaces.clone(), self.active_space.min(self.spaces.len() - 1));
        }
        let old = self.groups.clone().unwrap_or_else(|| {
            GroupLayout::Group(GroupState { tabs: self.files.iter().map(|f| SavedTab::File { file: f.clone() }).collect(), active: self.active_file })
        });
        let mut rest = Vec::new();
        let first = SpaceState { layout: one_per_group(&old, &mut rest), active_pane: self.active_group, floating: Vec::new() };
        let mut spaces = vec![first];
        spaces.extend(rest.into_iter().map(|tab| SpaceState { layout: GroupLayout::Group(GroupState { tabs: vec![tab], active: Some(0) }), ..Default::default() }));
        (spaces, 0)
    }
}

/// `layout` with each group down to its active tab (else its first); the others go to `rest`.
fn one_per_group(layout: &GroupLayout, rest: &mut Vec<SavedTab>) -> GroupLayout {
    match layout {
        GroupLayout::Split { row, ratios, children } => {
            GroupLayout::Split { row: *row, ratios: ratios.clone(), children: children.iter().map(|c| one_per_group(c, rest)).collect() }
        }
        GroupLayout::Group(state) => {
            let keep = state.active.filter(|&i| i < state.tabs.len()).unwrap_or(0);
            let mut kept = Vec::new();
            for (index, tab) in state.tabs.iter().enumerate() {
                if index == keep {
                    kept.push(tab.clone());
                } else {
                    rest.push(tab.clone());
                }
            }
            let active = (!kept.is_empty()).then_some(0);
            GroupLayout::Group(GroupState { tabs: kept, active })
        }
    }
}

/// Window position and size in screen points.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct WindowState {
    pub x: f32,
    pub y: f32,
    pub width: f32,
    pub height: f32,
    #[serde(default)]
    pub maximized: bool,
}

impl Session {
    /// Next to `config.toml` (`session-dev.toml` for debug builds).
    pub fn path() -> Option<PathBuf> {
        crate::config::Config::instance_file("session", "toml")
    }

    /// The saved session, or an empty one when there's none or it can't be read.
    pub fn load() -> Self {
        Self::path().map(|p| Self::load_from(&p)).unwrap_or_default()
    }

    pub fn load_from(path: &Path) -> Self {
        std::fs::read_to_string(path).map(|text| Self::from_toml(&text)).unwrap_or_default()
    }

    /// Parses a session (the server's layout snapshot); broken text gives an empty one.
    pub fn from_toml(text: &str) -> Self {
        toml::from_str(text).unwrap_or_default()
    }

    pub fn to_toml(&self) -> String {
        toml::to_string_pretty(self).unwrap_or_default()
    }

    /// Writes atomically (temp file + rename), so a crash never leaves half a file.
    pub fn save_to(&self, path: &Path) -> std::io::Result<()> {
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir)?;
        }
        let tmp = path.with_extension(format!("toml.{}.tmp", std::process::id()));
        std::fs::write(&tmp, self.to_toml())?;
        std::fs::rename(&tmp, path)
    }

    /// Tabs whose folders still exist, with `active` adjusted to match.
    pub fn existing_tabs(&self) -> (Vec<TabState>, usize) {
        let mut active = 0;
        let mut tabs = Vec::new();
        for (i, tab) in self.tabs.iter().enumerate() {
            // A remote folder can't be checked from here; its server says if it's gone.
            if tab.host.is_some() || tab.path.is_dir() {
                if i == self.active {
                    active = tabs.len();
                }
                tabs.push(tab.clone());
            }
        }
        (tabs, active)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::repository::tests::TempDir;

    fn sample(dir: &Path) -> Session {
        Session {
            tabs: vec![
                TabState { path: dir.join("a"), ..Default::default() },
                TabState { path: dir.join("b"), inline: true, show_agent: false, files_width: 320.0, ..Default::default() },
            ],
            active: 1,
            window: Some(WindowState { x: 10.0, y: 20.0, width: 1200.0, height: 800.0, maximized: false }),
        }
    }

    #[test]
    fn round_trips_through_toml() {
        let dir = TempDir::new("scry-session");
        let path = dir.0.join("nested/session.toml");
        let session = sample(&dir.0);
        session.save_to(&path).unwrap();
        assert_eq!(Session::load_from(&path), session);
    }

    #[test]
    fn missing_or_broken_files_give_an_empty_session() {
        let dir = TempDir::new("scry-session");
        assert_eq!(Session::load_from(&dir.0.join("none.toml")), Session::default());
        let broken = dir.0.join("broken.toml");
        std::fs::write(&broken, "tabs = 7").unwrap();
        assert_eq!(Session::load_from(&broken), Session::default());
    }

    #[test]
    fn editor_groups_round_trip() {
        let dir = TempDir::new("scry-session");
        let path = dir.0.join("groups.toml");
        let groups = GroupLayout::Split {
            row: true,
            ratios: vec![0.4, 0.6],
            children: vec![
                GroupLayout::Group(GroupState { tabs: vec![SavedTab::Terminal { terminal: Some(7) }, SavedTab::File { file: "src/a.rs".into() }], active: Some(1) }),
                GroupLayout::Split {
                    row: false,
                    ratios: vec![0.5, 0.5],
                    children: vec![
                        GroupLayout::Group(GroupState { tabs: vec![SavedTab::Terminal { terminal: None }], active: Some(0) }),
                        GroupLayout::Group(GroupState::default()),
                    ],
                },
            ],
        };
        let session = Session {
            tabs: vec![TabState { path: dir.0.clone(), groups: Some(groups), active_group: 2, explorer_root: Some(dir.0.join("src")), ..Default::default() }],
            ..Default::default()
        };
        session.save_to(&path).unwrap();
        assert_eq!(Session::load_from(&path), session);
    }

    #[test]
    fn tabs_round_trip() {
        let dir = TempDir::new("scry-session");
        let path = dir.0.join("spaces.toml");
        let pane = |tab: SavedTab| GroupLayout::Group(GroupState { tabs: vec![tab], active: Some(0) });
        let spaces = vec![
            SpaceState {
                layout: GroupLayout::Split { row: true, ratios: vec![0.5, 0.5], children: vec![pane(SavedTab::Terminal { terminal: Some(3) }), pane(SavedTab::File { file: "a.rs".into() })] },
                active_pane: 1,
                floating: vec![FloatState { pane: GroupState { tabs: vec![SavedTab::File { file: "b.rs".into() }], active: Some(0) }, x: 0.2, y: 0.1, w: 0.6, h: 0.5 }],
            },
            SpaceState { layout: pane(SavedTab::Terminal { terminal: None }), active_pane: 0, floating: Vec::new() },
        ];
        let session = Session { tabs: vec![TabState { path: dir.0.clone(), spaces: spaces.clone(), active_space: 1, ..Default::default() }], ..Default::default() };
        session.save_to(&path).unwrap();
        let loaded = Session::load_from(&path);
        assert_eq!(loaded, session);
        assert_eq!(loaded.tabs[0].spaces_or_migrated(), (spaces, 1));
    }

    #[test]
    fn sessions_from_before_tabs_migrate() {
        let pane = |tab: SavedTab| GroupLayout::Group(GroupState { tabs: vec![tab], active: Some(0) });
        let (a, b, t) = (SavedTab::File { file: "a.rs".into() }, SavedTab::File { file: "b.rs".into() }, SavedTab::Terminal { terminal: Some(7) });
        // Editor groups: the tree stays as the first tab with each group's active item; the rest
        // get a tab each.
        let groups = GroupLayout::Split {
            row: true,
            ratios: vec![0.4, 0.6],
            children: vec![
                GroupLayout::Group(GroupState { tabs: vec![t.clone(), a.clone()], active: Some(1) }),
                GroupLayout::Group(GroupState { tabs: vec![b.clone()], active: Some(0) }),
            ],
        };
        let state = TabState { groups: Some(groups), active_group: 1, ..Default::default() };
        let (spaces, active) = state.spaces_or_migrated();
        assert_eq!(active, 0);
        assert_eq!(spaces.len(), 2);
        assert_eq!(spaces[0].layout, GroupLayout::Split { row: true, ratios: vec![0.4, 0.6], children: vec![pane(a.clone()), pane(b.clone())] });
        assert_eq!(spaces[0].active_pane, 1);
        assert_eq!(spaces[1].layout, pane(t));

        // Before groups: the active file in the first tab, the other files after it.
        let state = TabState { files: vec!["a.rs".into(), "b.rs".into()], active_file: Some(1), ..Default::default() };
        let (spaces, _) = state.spaces_or_migrated();
        assert_eq!(spaces.iter().map(|s| s.layout.clone()).collect::<Vec<_>>(), [pane(b), pane(a)]);
    }

    #[test]
    fn older_files_with_missing_keys_still_load() {
        let session: Session = toml::from_str("active = 0\n[[tabs]]\npath = \"/tmp\"\n").unwrap();
        assert_eq!(session.tabs[0].files_width, 280.0);
        assert!(session.tabs[0].show_files);
        assert_eq!((session.tabs[0].show_panel, session.tabs[0].panel_height), (false, 200.0), "the bottom panel");
        assert_eq!(session.tabs[0].left_view, None, "from `explorer` then");
        assert!(session.tabs[0].search.query.is_empty());
    }

    #[test]
    fn skips_folders_that_are_gone_and_keeps_the_active_tab() {
        let dir = TempDir::new("scry-session");
        std::fs::create_dir_all(dir.0.join("b")).unwrap(); // "a" doesn't exist
        let (tabs, active) = sample(&dir.0).existing_tabs();
        assert_eq!(tabs.len(), 1);
        assert_eq!(tabs[0].path, dir.0.join("b"));
        assert_eq!(active, 0);
    }
}
