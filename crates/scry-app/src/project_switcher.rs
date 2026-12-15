//! The project switcher (spec 4.5): the round button after the left pane toggle shows the open
//! projects in a list under the title bar, grouped by server, like the server picker, to switch
//! between them, close one, or open another.

use gpui::{
    Context, EventEmitter, FocusHandle, Focusable, FontWeight, Hsla, IntoElement, Render, SharedString, WeakEntity, Window, div,
    prelude::*, px,
};

use crate::card_tabs::{POPOVER_RADIUS, ROW_RADIUS};
use crate::actions::{ConfirmResult, DismissQuickOpen, SelectNextResult, SelectPreviousResult};
use crate::hosts::Hosts;
use crate::icons::{self, icon};
use crate::server_picker::{Status, status};
use crate::tab_strip::repo_icon;
use crate::theme::Theme;
use crate::workspace::Workspace;

const ROW_HEIGHT: f32 = 28.0;
const WIDTH: f32 = 420.0;

/// What one project's row shows.
#[derive(Clone)]
pub struct ProjectInfo {
    /// The folder's name.
    pub name: String,
    /// The SSH host it's on (client-server.md 6.1); `None` for this machine.
    pub host: Option<String>,
    pub branch: String,
    pub changes: usize,
    /// Its repository changed while it was in the background.
    pub activity: bool,
}

/// One server's part of the list: its host (`None`: this machine) and its open projects (by their
/// index in the workspace).
#[derive(Clone, Debug, PartialEq)]
pub struct ServerGroup {
    pub host: Option<String>,
    pub projects: Vec<usize>,
}

/// The list's servers (spec 4.5): this machine first, then the hosts in the order their first
/// project was opened. Only open projects are listed, so a server with none has no group.
pub fn by_server(projects: &[ProjectInfo]) -> Vec<ServerGroup> {
    let mut groups: Vec<ServerGroup> = Vec::new();
    for (index, project) in projects.iter().enumerate() {
        match groups.iter_mut().find(|g| g.host == project.host) {
            Some(group) => group.projects.push(index),
            None => groups.push(ServerGroup { host: project.host.clone(), projects: vec![index] }),
        }
    }
    // This machine first; the rest keep their order.
    groups.sort_by_key(|g| g.host.is_some());
    groups
}

/// A row of the list, in order.
#[derive(Clone, Debug, PartialEq)]
enum Entry {
    Header(Option<String>),
    Project(usize),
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
    OpenFolder,
    OpenRemote,
}

pub struct ProjectSwitcher {
    workspace: WeakEntity<Workspace>,
    focus_handle: FocusHandle,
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
        let rows = entries(&by_server(projects));
        let selected = rows.iter().position(|e| *e == Entry::Project(active)).or_else(|| rows.iter().position(Entry::pickable)).unwrap_or(0);
        Self { workspace, focus_handle: cx.focus_handle(), selected }
    }

    pub fn focus(&self, window: &mut Window, cx: &mut gpui::App) {
        window.focus(&self.focus_handle, cx);
    }

    fn projects(&self, cx: &gpui::App) -> (Vec<ProjectInfo>, usize) {
        self.workspace.upgrade().map(|ws| ws.read(cx).project_infos(cx)).unwrap_or_default()
    }

    fn rows(&self, cx: &gpui::App) -> Vec<Entry> {
        entries(&by_server(&self.projects(cx).0))
    }

    /// Confirms row `row` of the list.
    fn confirm(&mut self, row: usize, cx: &mut Context<Self>) {
        let event = match self.rows(cx).get(row) {
            Some(Entry::Project(index)) => ProjectSwitcherEvent::Activate(*index),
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
        let rows = entries(&by_server(&projects));
        self.selected = self.selected.min(rows.len() - 1);

        // Server by server: a header and its open projects (spec 4.5); then the open actions
        // after a line.
        let mut list = div().flex().flex_col();
        for (row, entry) in rows.into_iter().enumerate() {
            let element = match entry {
                Entry::Header(host) => render_header(host.as_deref(), &theme, cx).into_any_element(),
                Entry::Project(index) => self.render_project(row, index, projects[index].clone(), index == active, &theme, cx).into_any_element(),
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

    fn project(name: &str, host: Option<&str>) -> ProjectInfo {
        ProjectInfo { name: name.into(), host: host.map(Into::into), branch: String::new(), changes: 0, activity: false }
    }

    #[test]
    fn open_projects_are_grouped_by_server() {
        let projects = [project("api", Some("box")), project("scry", None), project("cli", Some("box"))];
        let groups = by_server(&projects);
        let hosts: Vec<Option<&str>> = groups.iter().map(|g| g.host.as_deref()).collect();
        assert_eq!(hosts, [None, Some("box")], "this Mac first, then hosts in the order they were opened");
        assert_eq!(groups[0].projects, [1]);
        assert_eq!(groups[1].projects, [0, 2]);

        let rows = entries(&groups);
        assert_eq!(rows, [
            Entry::Header(None),
            Entry::Project(1),
            Entry::Header(Some("box".into())),
            Entry::Project(0),
            Entry::Project(2),
            Entry::OpenFolder,
            Entry::OpenRemote,
        ], "only open projects: no rows for closed ones");
    }

    #[test]
    fn a_server_with_no_open_project_has_no_header() {
        assert_eq!(entries(&by_server(&[])), [Entry::OpenFolder, Entry::OpenRemote]);
    }
}
