//! The project switcher (spec 4.5): the round button after the left pane toggle shows the open
//! projects in a list under the title bar, grouped by server, like the server picker, to switch
//! between them, close one, or open another.

use gpui::{
    Context, EventEmitter, FocusHandle, Focusable, FontWeight, Hsla, IntoElement, Render, SharedString, WeakEntity, Window, div,
    prelude::*, px,
};

use crate::card_tabs::{POPOVER_RADIUS, ROW_RADIUS};
use crate::actions::{ConfirmResult, DismissQuickOpen, SelectNextResult, SelectPreviousResult};
use std::path::PathBuf;

use scry_core::servers::Servers;

use crate::hosts::{Hosts, Location};
use crate::icons::{self, icon};
use crate::server_picker::{Status, status};
use crate::tab_strip::repo_icon;
use crate::theme::Theme;
use crate::workspace::Workspace;

const ROW_HEIGHT: f32 = 28.0;
const WIDTH: f32 = 420.0;
/// Recent folders shown per server.
const MAX_RECENT: usize = 5;

/// What one project's row shows.
#[derive(Clone)]
pub struct ProjectInfo {
    /// The folder's name.
    pub name: String,
    /// The SSH host it's on (client-server.md 6.1); `None` for this machine.
    pub host: Option<String>,
    /// The folder, on its host.
    pub path: String,
    pub branch: String,
    pub changes: usize,
    /// Its repository changed while it was in the background.
    pub activity: bool,
}

/// One server's part of the list: its host (`None`: this machine), its open projects (by their
/// index in the workspace), and its recent folders that aren't open.
#[derive(Clone, Debug, PartialEq)]
pub struct ServerGroup {
    pub host: Option<String>,
    pub projects: Vec<usize>,
    pub recent: Vec<String>,
}

/// The list's servers (spec 4.5): this machine first, then the hosts in the order their first
/// project was opened, then saved servers with recent folders and nothing open.
pub fn by_server(projects: &[ProjectInfo], servers: &Servers) -> Vec<ServerGroup> {
    let mut groups: Vec<ServerGroup> = Vec::new();
    let mut group = |host: &Option<String>| -> usize {
        match groups.iter().position(|g| g.host == *host) {
            Some(index) => index,
            None => {
                groups.push(ServerGroup { host: host.clone(), projects: Vec::new(), recent: Vec::new() });
                groups.len() - 1
            }
        }
    };
    let mut places = Vec::new();
    for (index, project) in projects.iter().enumerate() {
        places.push((group(&project.host), index));
    }
    group(&None);
    for server in &servers.servers {
        group(&Some(server.address.clone()));
    }
    for (place, index) in places {
        groups[place].projects.push(index);
    }
    for group in &mut groups {
        let saved = match &group.host {
            None => &servers.local,
            Some(host) => match servers.get(host) {
                Some(server) => &server.recent,
                None => continue,
            },
        };
        let open = |folder: &String| projects.iter().any(|p| p.host == group.host && p.path == *folder);
        group.recent = saved.iter().filter(|f| !open(f)).take(MAX_RECENT).cloned().collect();
    }
    groups.retain(|g| !g.projects.is_empty() || !g.recent.is_empty());
    // This machine first; the rest keep their order (open projects' hosts before saved ones).
    groups.sort_by_key(|g| g.host.is_some());
    groups
}

/// A row of the list, in order.
#[derive(Clone, Debug, PartialEq)]
enum Entry {
    Header(Option<String>),
    Project(usize),
    Recent(Location),
    OpenFolder,
    OpenRemote,
}

impl Entry {
    fn pickable(&self) -> bool {
        !matches!(self, Entry::Header(_))
    }
}

fn entries(groups: &[ServerGroup]) -> Vec<Entry> {
    let mut rows = Vec::new();
    for group in groups {
        rows.push(Entry::Header(group.host.clone()));
        rows.extend(group.projects.iter().map(|&i| Entry::Project(i)));
        rows.extend(group.recent.iter().map(|path| Entry::Recent(Location { host: group.host.clone(), path: PathBuf::from(path) })));
    }
    rows.push(Entry::OpenFolder);
    rows.push(Entry::OpenRemote);
    rows
}

#[derive(Clone, Debug, PartialEq)]
pub enum ProjectSwitcherEvent {
    Dismiss,
    Activate(usize),
    Close(usize),
    /// A recent folder: open it as a project.
    Open(Location),
    OpenFolder,
    OpenRemote,
}

pub struct ProjectSwitcher {
    workspace: WeakEntity<Workspace>,
    focus_handle: FocusHandle,
    /// The saved servers and recent folders, as when the list opened.
    servers: Servers,
    /// The highlighted row (never a header).
    selected: usize,
}

impl EventEmitter<ProjectSwitcherEvent> for ProjectSwitcher {}

impl Focusable for ProjectSwitcher {
    fn focus_handle(&self, _: &gpui::App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

impl ProjectSwitcher {
    /// Opens with the active project highlighted. The workspace passes its projects (it's being
    /// updated, so it can't be read from here).
    pub fn new(workspace: WeakEntity<Workspace>, projects: &[ProjectInfo], active: usize, cx: &mut Context<Self>) -> Self {
        let servers = Servers::load();
        let rows = entries(&by_server(projects, &servers));
        let selected = rows.iter().position(|e| *e == Entry::Project(active)).or_else(|| rows.iter().position(Entry::pickable)).unwrap_or(0);
        Self { workspace, focus_handle: cx.focus_handle(), servers, selected }
    }

    pub fn focus(&self, window: &mut Window, cx: &mut gpui::App) {
        window.focus(&self.focus_handle, cx);
    }

    fn projects(&self, cx: &gpui::App) -> (Vec<ProjectInfo>, usize) {
        self.workspace.upgrade().map(|ws| ws.read(cx).project_infos(cx)).unwrap_or_default()
    }

    fn rows(&self, cx: &gpui::App) -> Vec<Entry> {
        entries(&by_server(&self.projects(cx).0, &self.servers))
    }

    /// Confirms row `row` of the list.
    fn confirm(&mut self, row: usize, cx: &mut Context<Self>) {
        let event = match self.rows(cx).get(row) {
            Some(Entry::Project(index)) => ProjectSwitcherEvent::Activate(*index),
            Some(Entry::Recent(location)) => ProjectSwitcherEvent::Open(location.clone()),
            Some(Entry::OpenFolder) => ProjectSwitcherEvent::OpenFolder,
            Some(Entry::OpenRemote) => ProjectSwitcherEvent::OpenRemote,
            Some(Entry::Header(_)) | None => return,
        };
        cx.emit(event);
    }

    /// Moves the highlight to the next pickable row (skipping headers), wrapping around.
    fn step(&mut self, forward: bool, cx: &mut Context<Self>) {
        let rows = self.rows(cx);
        let n = rows.len();
        let mut at = self.selected;
        for _ in 0..n {
            at = if forward { (at + 1) % n } else { (at + n - 1) % n };
            if rows[at].pickable() {
                break;
            }
        }
        self.selected = at;
        cx.notify();
    }

    fn on_next(&mut self, _: &SelectNextResult, _: &mut Window, cx: &mut Context<Self>) {
        self.step(true, cx);
    }

    fn on_previous(&mut self, _: &SelectPreviousResult, _: &mut Window, cx: &mut Context<Self>) {
        self.step(false, cx);
    }

    fn on_confirm(&mut self, _: &ConfirmResult, _: &mut Window, cx: &mut Context<Self>) {
        self.confirm(self.selected, cx);
    }

    fn on_dismiss(&mut self, _: &DismissQuickOpen, _: &mut Window, cx: &mut Context<Self>) {
        cx.emit(ProjectSwitcherEvent::Dismiss);
    }
}

impl Render for ProjectSwitcher {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = Theme::get(cx).clone();
        let (projects, active) = self.projects(cx);
        let rows = entries(&by_server(&projects, &self.servers));
        self.selected = self.selected.min(rows.len() - 1);
        let dim: Hsla = theme.description.into();

        // Server by server: a header, its projects, its recent folders (spec 4.5); then the
        // open actions after a line.
        let mut list = div().flex().flex_col();
        for (row, entry) in rows.into_iter().enumerate() {
            let element = match entry {
                Entry::Header(host) => render_header(host.as_deref(), &theme, cx).into_any_element(),
                Entry::Project(index) => self.render_project(row, index, projects[index].clone(), index == active, &theme, cx).into_any_element(),
                Entry::Recent(location) => {
                    let path = location.path.to_string_lossy().into_owned();
                    let name = path.rsplit('/').find(|s| !s.is_empty()).unwrap_or(&path).to_string();
                    let shown = if location.host.is_none() { tilde(&path) } else { path };
                    self.row(row, &theme, cx)
                        .pl(px(20.))
                        .text_color(dim)
                        .child(icon(icons::for_folder(false), 16.).text_color(dim))
                        .child(div().flex_none().child(name))
                        .child(div().truncate().text_size(px(11.)).child(shown))
                        .into_any_element()
                }
                Entry::OpenFolder => {
                    let action = self.render_action(row, icons::ADD, "New Session", "⌘O", &theme, cx);
                    div().flex().flex_col().gap(px(4.)).child(div().h(px(1.)).mx_1().my_1().bg(theme.card_border)).child(action).into_any_element()
                }
                Entry::OpenRemote => self.render_action(row, icons::SERVER, "Add Remote Host", "⇧⌘O", &theme, cx).into_any_element(),
            };
            list = list.child(element);
        }

        div()
            .id("project-switcher")
            .key_context("QuickOpen")
            .track_focus(&self.focus_handle)
            .on_action(cx.listener(Self::on_next))
            .on_action(cx.listener(Self::on_previous))
            .on_action(cx.listener(Self::on_confirm))
            .on_action(cx.listener(Self::on_dismiss))
            .on_mouse_down_out(cx.listener(|_, _, _, cx| cx.emit(ProjectSwitcherEvent::Dismiss)))
            .occlude()
            .flex()
            .flex_col()
            .w(px(WIDTH))
            .max_h(px(560.))
            .overflow_y_scroll()
            .p(px(6.))
            .rounded(px(POPOVER_RADIUS))
            .border_1()
            .border_color(theme.card_border)
            .bg(theme.card_bg)
            .shadow_lg()
            .text_size(px(13.))
            .text_color(theme.foreground)
            .child(list)
    }
}

impl ProjectSwitcher {
    fn render_action(&self, row: usize, glyph: &'static str, label: &'static str, keys: &'static str, theme: &Theme, cx: &mut Context<Self>) -> impl IntoElement {
        let dim: Hsla = theme.description.into();
        self.row(row, theme, cx)
            .child(icon(glyph, 14.).text_color(dim))
            .child(label)
            .child(div().flex_1())
            .child(div().text_size(px(11.)).text_color(dim).child(keys))
    }

    /// A row's frame: highlighted when selected, clicking confirms it.
    fn row(&self, index: usize, theme: &Theme, cx: &mut Context<Self>) -> gpui::Stateful<gpui::Div> {
        let selected = index == self.selected;
        div()
            .id(("project-switcher-row", index))
            .group(SharedString::from(format!("project-switcher-row-{index}")))
            .flex()
            .items_center()
            .gap(px(6.))
            .w_full()
            .h(px(ROW_HEIGHT))
            .px_2()
            .rounded(px(ROW_RADIUS))
            .whitespace_nowrap()
            .overflow_hidden()
            .cursor_pointer()
            .when(selected, |d| d.bg(theme.selection_bg))
            .when(!selected, |d| d.hover(|s| s.bg(theme.list_hover_bg)))
            .on_mouse_down(
                gpui::MouseButton::Left,
                cx.listener(move |this, _, _, cx| {
                    cx.stop_propagation();
                    this.confirm(index, cx);
                }),
            )
    }

    /// List row `row` showing the workspace's project `index`.
    fn render_project(&self, row: usize, index: usize, project: ProjectInfo, active: bool, theme: &Theme, cx: &mut Context<Self>) -> impl IntoElement {
        let group: SharedString = format!("project-switcher-row-{row}").into();
        let dim: Hsla = theme.description.into();
        let close = div()
            .id(("close-project", index))
            .flex()
            .flex_none()
            .items_center()
            .justify_center()
            .size(px(20.))
            .rounded(px(8.))
            .invisible()
            .group_hover(group.clone(), |s| s.visible())
            .hover(|s| s.bg(theme.button_hover_bg))
            .child(icon(icons::CLOSE, 14.).text_color(dim))
            .on_mouse_down(
                gpui::MouseButton::Left,
                cx.listener(move |_, _, _, cx| {
                    cx.stop_propagation();
                    cx.emit(ProjectSwitcherEvent::Close(index));
                }),
            );
        self.row(row, theme, cx)
            .pl(px(20.))
            .child(repo_icon(&project.name, 16.))
            .child(div().truncate().when(active, |d| d.font_weight(FontWeight::SEMIBOLD)).child(project.name))
            .when(!project.branch.is_empty(), |d| d.child(div().truncate().text_size(px(12.)).text_color(dim).child(project.branch)))
            .child(div().flex_1())
            .when(project.activity && !active, |d| d.child(icon(icons::CIRCLE_FILLED, 8.).text_color(dim)))
            .when(project.changes > 0, |d| {
                d.child(
                    div()
                        .flex_none()
                        .px_1p5()
                        .rounded_full()
                        .text_size(px(11.))
                        .font_weight(FontWeight::MEDIUM)
                        .bg(theme.badge_bg)
                        .text_color(theme.badge_fg)
                        .child(project.changes.to_string()),
                )
            })
            .child(close)
    }
}

/// A local path with the home folder as `~`.
fn tilde(path: &str) -> String {
    match std::env::var("HOME") {
        Ok(home) if path == home => "~".into(),
        Ok(home) if path.starts_with(&format!("{home}/")) => format!("~{}", &path[home.len()..]),
        _ => path.to_string(),
    }
}

/// A server's header: its icon, name and connection dot (as in the server picker).
fn render_header(host: Option<&str>, theme: &Theme, cx: &gpui::App) -> impl IntoElement {
    let dim: Hsla = theme.description.into();
    let (glyph, label) = match host {
        None => (icons::TERMINAL, "This Mac".to_string()),
        Some(host) => (icons::SERVER, crate::hosts::Location::host_label(host).to_string()),
    };
    let color: Hsla = match status(cx.try_global::<Hosts>(), host) {
        Status::Connected => theme.live.into(),
        Status::Reconnecting(_) => theme.git_deleted.into(),
        Status::NotConnected => theme.disabled.into(),
    };
    div()
        .flex()
        .items_center()
        .gap(px(6.))
        .h(px(24.))
        .px_2()
        .text_size(px(11.))
        .font_weight(FontWeight::SEMIBOLD)
        .text_color(dim)
        .child(icon(glyph, 14.).text_color(dim))
        .child(div().truncate().child(label))
        .child(icon(icons::CIRCLE_FILLED, 8.).text_color(color))
}

#[cfg(test)]
mod tests {
    use super::*;
    use scry_core::servers::SavedServer;

    fn project(name: &str, host: Option<&str>) -> ProjectInfo {
        ProjectInfo { name: name.into(), host: host.map(Into::into), path: format!("/code/{name}"), branch: String::new(), changes: 0, activity: false }
    }

    #[test]
    fn projects_and_recent_folders_are_grouped_by_server() {
        let projects = [project("api", Some("box")), project("scry", None), project("cli", Some("box"))];
        let servers = Servers {
            local: vec!["/code/scry".into(), "/code/notes".into()],
            servers: vec![
                SavedServer { address: "pi".into(), name: None, recent: vec!["/srv/web".into()] },
                SavedServer { address: "box".into(), name: None, recent: vec!["/code/api".into(), "/srv/db".into()] },
                SavedServer { address: "old".into(), name: None, recent: vec![] },
            ],
        };
        let groups = by_server(&projects, &servers);
        let hosts: Vec<Option<&str>> = groups.iter().map(|g| g.host.as_deref()).collect();
        assert_eq!(hosts, [None, Some("box"), Some("pi")], "this Mac first, open hosts, then saved ones; none empty");
        assert_eq!((groups[0].projects.clone(), groups[0].recent.clone()), (vec![1], vec!["/code/notes".to_string()]), "open folders aren't recent rows");
        assert_eq!((groups[1].projects.clone(), groups[1].recent.clone()), (vec![0, 2], vec!["/srv/db".to_string()]));
        assert_eq!(groups[2].recent, ["/srv/web"]);

        let rows = entries(&groups);
        assert_eq!(rows[0], Entry::Header(None));
        assert_eq!(rows[1], Entry::Project(1));
        assert_eq!(rows[2], Entry::Recent(Location { host: None, path: "/code/notes".into() }));
        assert_eq!(rows.last(), Some(&Entry::OpenRemote));
    }
}
