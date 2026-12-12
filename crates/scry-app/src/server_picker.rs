//! File → Open Remote… (client-server.md 6.6): the saved servers with their status, then a
//! server's folders to open one. Quick Open's look and keys.
//!
//! The rows ([`server_rows`], [`folder_rows`], [`address_in`]) are plain functions, tested without a
//! UI; [`ServerPicker`] is the box, and the workspace acts on its [`ServerPickerEvent`]s.

use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::time::Duration;

use gpui::{
    AnyElement, Context, Entity, EventEmitter, Hsla, IntoElement, Render, ScrollStrategy, SharedString, Task, UniformListScrollHandle,
    Window, div, prelude::*, px, uniform_list,
};
use scry_core::servers::Servers;
use scry_proto::{Folder, Request};

use crate::card_tabs::{POPOVER_RADIUS, ROW_RADIUS};
use crate::actions::{ConfirmResult, DismissQuickOpen, SelectNextResult, SelectPreviousResult};
use crate::hosts::{Hosts, Location};
use crate::icons::{self, icon};
use crate::link::LinkState;
use crate::quick_open::fuzzy;
use crate::text_input::{Changed, TextInput};
use crate::theme::Theme;

const VISIBLE_ROWS: usize = 12;
const ROW_HEIGHT: f32 = 24.0;

/// What the workspace should do.
#[derive(Debug, Clone, PartialEq)]
pub enum ServerPickerEvent {
    Dismiss,
    /// This Mac: the system folder picker.
    OpenLocal,
    Open(Location),
    /// Connect to this host (the picker waits for `host_connected`).
    Connect(String),
    Disconnect(String),
    /// Stop a host's server (`None`: this Mac's, i.e. Quit Server).
    StopServer(Option<String>),
}

#[derive(Debug, Clone, PartialEq)]
pub enum Row {
    Local,
    Server { host: String },
    Recent { host: String, path: String },
    /// Typed text that's an address: connect to it (and go to its path, if it has one).
    Connect { host: String, path: Option<String> },
    /// Typed text that's a path on the server being browsed.
    GoTo(PathBuf),
    Open(PathBuf),
    Parent(PathBuf),
    Folder { path: PathBuf, name: String, is_repo: bool },
    Message(String),
}

impl Row {
    fn pickable(&self) -> bool {
        !matches!(self, Row::Message(_))
    }
}

/// A host's link status, as the picker shows it.
#[derive(Debug, Clone, PartialEq)]
pub enum Status {
    Connected,
    Reconnecting(u32),
    NotConnected,
}

pub fn status(hosts: Option<&Hosts>, host: Option<&str>) -> Status {
    match hosts.and_then(|h| h.link(host)).map(|link| link.state()) {
        Some(LinkState::Connected) => Status::Connected,
        Some(LinkState::Reconnecting { attempt, .. }) => Status::Reconnecting(attempt),
        Some(LinkState::Stopped) | None => Status::NotConnected,
    }
}

/// A typed address: `ssh://…`, `tailscale://…` or `user@host` (with an optional path), as a host
/// and the path to start in.
pub fn address_in(text: &str) -> Option<(String, Option<String>)> {
    let text = text.trim();
    if text.is_empty() || text.contains(char::is_whitespace) {
        return None;
    }
    let url = if text.starts_with("ssh://") || text.starts_with("tailscale://") {
        text.to_string()
    } else if text.contains('@') && !text.starts_with('/') && !text.starts_with('~') {
        format!("ssh://{text}")
    } else {
        return None;
    };
    let location = Location::parse(Path::new(&url));
    let host = location.host?;
    let path = location.path.to_string_lossy().into_owned();
    Some((host, (path != "~").then_some(path)))
}

/// The servers stage: This Mac, each saved server and its recent folders, filtered by `query`;
/// an address typed offers to connect to it.
pub fn server_rows(servers: &Servers, query: &str) -> Vec<Row> {
    let query = query.trim();
    let matches = |text: &str| query.is_empty() || fuzzy(text, query).is_some();
    let mut rows = Vec::new();
    if let Some((host, path)) = address_in(query)
        && servers.get(&host).is_none()
    {
        rows.push(Row::Connect { host, path });
    }
    if matches("This Mac") {
        rows.push(Row::Local);
    }
    for server in &servers.servers {
        let label = server.name.clone().unwrap_or_else(|| Location::host_label(&server.address).to_string());
        let recent: Vec<&String> = server.recent.iter().filter(|p| matches(p) || matches(&label)).collect();
        if matches(&label) || !recent.is_empty() {
            rows.push(Row::Server { host: server.address.clone() });
            rows.extend(recent.into_iter().map(|path| Row::Recent { host: server.address.clone(), path: path.clone() }));
        }
    }
    if rows.is_empty() {
        rows.push(Row::Message("No servers match. Type an address: user@host, ssh://…, tailscale://…".into()));
    }
    rows
}

/// The folders stage for a listed folder: open it, go up, its subfolders (filtered); a typed path
/// goes there.
pub fn folder_rows(folder: &Folder, query: &str) -> Vec<Row> {
    let query = query.trim();
    let mut rows = Vec::new();
    if query.starts_with('/') || query.starts_with('~') {
        rows.push(Row::GoTo(PathBuf::from(query)));
        return rows;
    }
    if query.is_empty() {
        rows.push(Row::Open(folder.path.clone()));
        if let Some(parent) = &folder.parent {
            rows.push(Row::Parent(parent.clone()));
        }
    }
    let mut matched: Vec<(i32, &scry_proto::FolderEntry)> = folder
        .entries
        .iter()
        .filter_map(|e| if query.is_empty() { Some((0, e)) } else { fuzzy(&e.name, query).map(|(score, _)| (score, e)) })
        .collect();
    if !query.is_empty() {
        matched.sort_by(|a, b| b.0.cmp(&a.0));
    }
    rows.extend(matched.into_iter().map(|(_, e)| Row::Folder { path: folder.path.join(&e.name), name: e.name.clone(), is_repo: e.is_repo }));
    if rows.is_empty() {
        rows.push(Row::Message("No folders match".into()));
    }
    rows
}

enum Stage {
    Servers,
    Folders { host: String, state: FolderState },
}

enum FolderState {
    Connecting { then: Option<String> },
    Loading,
    Ready(Folder),
    Failed(String),
}

pub struct ServerPicker {
    input: Entity<TextInput>,
    servers: Servers,
    /// Where the list is kept (`None` in tests: never read or written).
    servers_path: Option<PathBuf>,
    stage: Stage,
    rows: Vec<Row>,
    selected: usize,
    scroll: UniformListScrollHandle,
    _list_task: Option<Task<()>>,
    /// Redraws while open, so server status stays current.
    _tick: Task<()>,
}

impl EventEmitter<ServerPickerEvent> for ServerPicker {}

impl ServerPicker {
    pub fn new(cx: &mut Context<Self>) -> Self {
        let input = cx.new(|cx| TextInput::new("Pick a server, or type an address (user@host, ssh://…, tailscale://…)", cx));
        cx.subscribe(&input, |this, _, _: &Changed, cx| this.rebuild(cx)).detach();
        let tick = cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor().timer(Duration::from_secs(1)).await;
                if this.update(cx, |_, cx| cx.notify()).is_err() {
                    break;
                }
            }
        });
        let mut this = Self {
            input,
            servers: Servers::load(),
            servers_path: Servers::path(),
            stage: Stage::Servers,
            rows: Vec::new(),
            selected: 0,
            scroll: UniformListScrollHandle::new(),
            _list_task: None,
            _tick: tick,
        };
        this.rebuild(cx);
        this
    }

    /// With a given list instead of `servers.toml` (tests).
    #[cfg(test)]
    pub fn with_servers(servers: Servers, cx: &mut Context<Self>) -> Self {
        let mut this = Self::new(cx);
        this.servers = servers;
        this.servers_path = None;
        this.rebuild(cx);
        this
    }

    pub fn focus(&self, window: &mut Window, cx: &mut gpui::App) {
        self.input.update(cx, |input, cx| input.focus(window, cx));
    }

    #[cfg(test)]
    pub fn set_query(&mut self, text: &str, cx: &mut Context<Self>) {
        self.input.update(cx, |input, cx| input.set_text(text.to_string(), cx));
    }

    #[cfg(test)]
    pub fn rows(&self) -> &[Row] {
        &self.rows
    }

    /// The host being browsed (or connected to) in the folders stage.
    #[cfg(test)]
    pub fn browsing(&self) -> Option<&str> {
        match &self.stage {
            Stage::Folders { host, .. } => Some(host),
            Stage::Servers => None,
        }
    }

    /// The workspace finished connecting to `host`.
    pub fn host_connected(&mut self, host: &str, result: Result<(), String>, cx: &mut Context<Self>) {
        let Stage::Folders { host: browsing, state: FolderState::Connecting { then } } = &self.stage else { return };
        if browsing != host {
            return;
        }
        let then = then.clone();
        match result {
            Ok(()) => self.list(then.unwrap_or_default(), cx),
            Err(error) => self.set_folder_state(FolderState::Failed(error), cx),
        }
    }

    /// The server list changed elsewhere (a server disconnected, a folder opened).
    pub fn refresh(&mut self, cx: &mut Context<Self>) {
        self.reload();
        self.rebuild(cx);
    }

    fn reload(&mut self) {
        if let Some(path) = &self.servers_path {
            self.servers = Servers::load_from(path);
        }
    }

    fn save(&self) {
        if let Some(path) = &self.servers_path {
            let _ = self.servers.save_to(path);
        }
    }

    fn rebuild(&mut self, cx: &mut Context<Self>) {
        let query = self.input.read(cx).text().to_string();
        self.rows = match &self.stage {
            Stage::Servers => server_rows(&self.servers, &query),
            Stage::Folders { host, state } => match state {
                FolderState::Connecting { .. } => vec![Row::Message(format!("Connecting to {}…", Location::host_label(host)))],
                FolderState::Loading => vec![Row::Message("Loading…".into())],
                FolderState::Failed(error) => vec![Row::Message(error.lines().next().unwrap_or_default().to_string())],
                FolderState::Ready(folder) => folder_rows(folder, &query),
            },
        };
        self.selected = self.rows.iter().position(Row::pickable).unwrap_or(0);
        self.scroll.scroll_to_item(self.selected, ScrollStrategy::Top);
        cx.notify();
    }

    fn set_folder_state(&mut self, state: FolderState, cx: &mut Context<Self>) {
        if let Stage::Folders { state: current, .. } = &mut self.stage {
            *current = state;
        }
        self.rebuild(cx);
    }

    fn clear_query(&mut self, cx: &mut Context<Self>) {
        self.input.update(cx, |input, cx| input.set_text("", cx));
    }

    /// Browses `host`, connecting first if needed; starts in `path` (its home when `None`).
    fn browse(&mut self, host: String, path: Option<String>, cx: &mut Context<Self>) {
        let connected = status(cx.try_global::<Hosts>(), Some(&host)) == Status::Connected;
        self.stage = Stage::Folders { host: host.clone(), state: FolderState::Connecting { then: path.clone() } };
        self.clear_query(cx);
        if connected {
            self.list(path.unwrap_or_default(), cx);
        } else {
            self.rebuild(cx);
            cx.emit(ServerPickerEvent::Connect(host));
        }
    }

    /// Lists a folder on the host being browsed.
    fn list(&mut self, path: impl Into<PathBuf>, cx: &mut Context<Self>) {
        let Stage::Folders { host, .. } = &self.stage else { return };
        let Some(link) = cx.try_global::<Hosts>().and_then(|h| h.link(Some(host))) else {
            self.set_folder_state(FolderState::Failed(format!("Not connected to {}", Location::host_label(host))), cx);
            return;
        };
        let reply = link.connection().request(Request::ListFolders { path: path.into() });
        self.set_folder_state(FolderState::Loading, cx);
        self._list_task = Some(cx.spawn(async move |this, cx| {
            let result = reply.await.unwrap_or_else(|_| Err(crate::connection::CLOSED.into()));
            let state = match result.and_then(|v| serde_json::from_value::<Folder>(v).map_err(|e| e.to_string())) {
                Ok(folder) => FolderState::Ready(folder),
                Err(error) => FolderState::Failed(error),
            };
            this.update(cx, |this, cx| {
                this.clear_query(cx);
                this.set_folder_state(state, cx);
            })
            .ok();
        }));
    }

    fn open(&mut self, path: &Path, cx: &mut Context<Self>) {
        let Stage::Folders { host, .. } = &self.stage else { return };
        cx.emit(ServerPickerEvent::Open(Location { host: Some(host.clone()), path: path.to_path_buf() }));
    }

    fn confirm(&mut self, index: usize, cx: &mut Context<Self>) {
        let Some(row) = self.rows.get(index).cloned() else { return };
        match row {
            Row::Local => cx.emit(ServerPickerEvent::OpenLocal),
            Row::Server { host } => self.browse(host, None, cx),
            Row::Recent { host, path } => cx.emit(ServerPickerEvent::Open(Location { host: Some(host), path: path.into() })),
            Row::Connect { host, path } => {
                self.servers.add(&host);
                self.save();
                self.browse(host, path, cx);
            }
            Row::GoTo(path) | Row::Parent(path) => self.list(path, cx),
            Row::Open(path) => self.open(&path, cx),
            Row::Folder { path, is_repo: true, .. } => self.open(&path, cx),
            Row::Folder { path, is_repo: false, .. } => self.list(path, cx),
            Row::Message(_) => {}
        }
    }

    fn remove(&mut self, host: &str, cx: &mut Context<Self>) {
        self.servers.remove(host);
        self.save();
        self.rebuild(cx);
    }

    fn move_selection(&mut self, delta: isize, cx: &mut Context<Self>) {
        let pickable: Vec<usize> = (0..self.rows.len()).filter(|&i| self.rows[i].pickable()).collect();
        if pickable.is_empty() {
            return;
        }
        let at = pickable.iter().position(|&i| i == self.selected).unwrap_or(0) as isize;
        self.selected = pickable[(at + delta).rem_euclid(pickable.len() as isize) as usize];
        self.scroll.scroll_to_item(self.selected, ScrollStrategy::Nearest);
        cx.notify();
    }

    fn on_next(&mut self, _: &SelectNextResult, _: &mut Window, cx: &mut Context<Self>) {
        self.move_selection(1, cx);
    }

    fn on_previous(&mut self, _: &SelectPreviousResult, _: &mut Window, cx: &mut Context<Self>) {
        self.move_selection(-1, cx);
    }

    fn on_confirm(&mut self, _: &ConfirmResult, _: &mut Window, cx: &mut Context<Self>) {
        self.confirm(self.selected, cx);
    }

    /// Esc: back from a server's folders to the list, then away.
    fn on_dismiss(&mut self, _: &DismissQuickOpen, _: &mut Window, cx: &mut Context<Self>) {
        match self.stage {
            Stage::Folders { .. } => {
                self.stage = Stage::Servers;
                self._list_task = None;
                self.reload();
                self.clear_query(cx);
                self.rebuild(cx);
            }
            Stage::Servers => cx.emit(ServerPickerEvent::Dismiss),
        }
    }
}

impl Render for ServerPicker {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = Theme::get(cx).clone();
        let width = (f32::from(window.viewport_size().width) * 0.62).min(600.);
        let rows: Rc<Vec<Row>> = Rc::new(self.rows.clone());
        let statuses: Rc<Vec<Option<Status>>> = Rc::new(
            self.rows
                .iter()
                .map(|row| match row {
                    Row::Server { host } => Some(status(cx.try_global::<Hosts>(), Some(host))),
                    Row::Local => Some(status(cx.try_global::<Hosts>(), None)),
                    _ => None,
                })
                .collect(),
        );
        let names: Rc<Vec<Option<String>>> = Rc::new(
            self.rows
                .iter()
                .map(|row| match row {
                    Row::Server { host } => {
                        Some(self.servers.get(host).and_then(|s| s.name.clone()).unwrap_or_else(|| Location::host_label(host).to_string()))
                    }
                    _ => None,
                })
                .collect(),
        );
        let title = match &self.stage {
            Stage::Servers => "Open Remote".to_string(),
            Stage::Folders { host, state: FolderState::Ready(folder) } => {
                format!("{} — {}", Location::host_label(host), folder.path.display())
            }
            Stage::Folders { host, .. } => Location::host_label(host).to_string(),
        };
        let selected = self.selected;
        let count = rows.len();
        let entity = cx.entity().downgrade();
        let row_theme = theme.clone();
        let list = uniform_list("server-picker-rows", count, move |range, _, _| {
            range.map(|i| render_row(i, &rows[i], statuses[i].as_ref(), names[i].as_deref(), i == selected, &row_theme, entity.clone())).collect()
        })
        .track_scroll(&self.scroll)
        .h(px(count.clamp(1, VISIBLE_ROWS) as f32 * ROW_HEIGHT));

        div()
            .id("server-picker")
            .key_context("QuickOpen")
            .on_action(cx.listener(Self::on_next))
            .on_action(cx.listener(Self::on_previous))
            .on_action(cx.listener(Self::on_confirm))
            .on_action(cx.listener(Self::on_dismiss))
            .on_mouse_down_out(cx.listener(|_, _, _, cx| cx.emit(ServerPickerEvent::Dismiss)))
            .occlude()
            .flex()
            .flex_col()
            .gap(px(6.))
            .w(px(width))
            .p(px(6.))
            .rounded(px(POPOVER_RADIUS))
            .border_1()
            .border_color(theme.card_border)
            .bg(theme.card_bg)
            .shadow_lg()
            .text_size(px(13.))
            .text_color(theme.foreground)
            .child(div().px_2().text_size(px(11.)).text_color(theme.description).child(title))
            .child(
                div()
                    .flex()
                    .items_center()
                    .h(px(26.))
                    .px_2()
                    .rounded(px(ROW_RADIUS))
                    .bg(theme.input_bg)
                    .border_1()
                    .border_color(theme.focus_border)
                    .cursor_text()
                    .child(self.input.clone()),
            )
            .child(list)
    }
}

fn status_dot(status: &Status, theme: &Theme) -> (Hsla, &'static str) {
    match status {
        Status::Connected => (theme.live.into(), "connected"),
        Status::Reconnecting(_) => (theme.git_deleted.into(), "reconnecting"),
        Status::NotConnected => (theme.disabled.into(), ""),
    }
}

fn render_row(
    index: usize,
    row: &Row,
    status: Option<&Status>,
    name: Option<&str>,
    selected: bool,
    theme: &Theme,
    entity: gpui::WeakEntity<ServerPicker>,
) -> AnyElement {
    let group: SharedString = format!("server-picker-row-{index}").into();
    let dim: Hsla = theme.description.into();
    let mut base = div()
        .id(("server-picker-row", index))
        .group(group.clone())
        .flex()
        .items_center()
        .gap(px(6.))
        .w_full()
        .h(px(ROW_HEIGHT))
        .px_2()
        .rounded(px(ROW_RADIUS))
        .whitespace_nowrap()
        .overflow_hidden();
    if row.pickable() {
        let pick = entity.clone();
        base = base
            .cursor_pointer()
            .when(selected, |d| d.bg(theme.selection_bg))
            .when(!selected, |d| d.hover(|s| s.bg(theme.list_hover_bg)))
            .on_mouse_down(gpui::MouseButton::Left, move |_, _, cx| {
                cx.stop_propagation();
                pick.update(cx, |this, cx| this.confirm(index, cx)).ok();
            });
    }
    let action = |label: &'static str, id: &'static str, event: Box<dyn Fn(&mut ServerPicker, &mut Context<ServerPicker>)>| {
        let entity = entity.clone();
        div()
            .id((id, index))
            .px_1()
            .rounded(px(8.))
            .text_size(px(11.))
            .text_color(dim)
            .hover(|s| s.bg(theme.button_hover_bg))
            .child(label)
            .on_mouse_down(gpui::MouseButton::Left, move |_, _, cx| {
                cx.stop_propagation();
                entity.update(cx, |this, cx| event(this, cx)).ok();
            })
    };
    match row {
        Row::Local => {
            let (color, label) = status_dot(status.unwrap_or(&Status::NotConnected), theme);
            base.child(icon(icons::TERMINAL, 14.).text_color(dim))
                .child("This Mac")
                .child(icon(icons::CIRCLE_FILLED, 8.).text_color(color))
                .child(div().text_color(dim).child(if label.is_empty() { "in-process" } else { label }))
                .child(div().flex_1())
                .when(status == Some(&Status::Connected), |d| {
                    d.child(
                        div()
                            .flex()
                            .gap_1()
                            .invisible()
                            .group_hover(group.clone(), |s| s.visible())
                            .child(action("Stop Server", "stop", Box::new(|_, cx| cx.emit(ServerPickerEvent::StopServer(None))))),
                    )
                })
                .into_any_element()
        }
        Row::Server { host } => {
            let status = status.cloned().unwrap_or(Status::NotConnected);
            let (color, label) = status_dot(&status, theme);
            let label = match status {
                Status::Reconnecting(attempt) => format!("reconnecting (attempt {attempt})"),
                _ => label.to_string(),
            };
            let connected = status != Status::NotConnected;
            let (disconnect, stop, remove) = (host.clone(), host.clone(), host.clone());
            base.child(icon(icons::CLOUD, 14.).text_color(dim))
                .child(name.unwrap_or(host).to_string())
                .when(name.is_some_and(|n| n != Location::host_label(host)), |d| d.child(div().text_color(dim).child(host.clone())))
                .child(icon(icons::CIRCLE_FILLED, 8.).text_color(color))
                .child(div().text_color(dim).child(label))
                .child(div().flex_1())
                .child(
                    div()
                        .flex()
                        .gap_1()
                        .invisible()
                        .group_hover(group.clone(), |s| s.visible())
                        .when(connected, |d| {
                            d.child(action("Disconnect", "disconnect", Box::new(move |_, cx| cx.emit(ServerPickerEvent::Disconnect(disconnect.clone())))))
                                .child(action("Stop Server", "stop", Box::new(move |_, cx| cx.emit(ServerPickerEvent::StopServer(Some(stop.clone()))))))
                        })
                        .child(action("Remove", "remove", Box::new(move |this, cx| this.remove(&remove, cx)))),
                )
                .into_any_element()
        }
        Row::Recent { path, .. } => base
            .pl(px(28.))
            .child(icon(crate::file_icons_table::FOLDER, 14.))
            .child(path.clone())
            .into_any_element(),
        Row::Connect { host, path } => base
            .child(icon(icons::ADD, 14.).text_color(dim))
            .child(format!("Connect to {}", Location::host_label(host)))
            .when_some(path.clone(), |d, path| d.child(div().text_color(dim).child(path)))
            .into_any_element(),
        Row::GoTo(path) => base.child(icon(icons::CHEVRON_RIGHT, 14.).text_color(dim)).child(format!("Go to {}", path.display())).into_any_element(),
        Row::Open(path) => base
            .child(icon(icons::CHECK, 14.).text_color(dim))
            .child(format!("Open {}", path.file_name().map_or_else(|| path.display().to_string(), |n| n.to_string_lossy().into_owned())))
            .into_any_element(),
        Row::Parent(_) => base.child(icon(icons::CHEVRON_LEFT, 14.).text_color(dim)).child("..").into_any_element(),
        Row::Folder { name, is_repo, .. } => base
            .child(icon(crate::file_icons_table::FOLDER, 14.))
            .child(name.clone())
            .when(*is_repo, |d| d.child(icon(icons::SOURCE_CONTROL, 12.).text_color(dim)))
            .into_any_element(),
        Row::Message(text) => base.text_color(dim).child(text.clone()).into_any_element(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use scry_core::servers::SavedServer;
    use scry_proto::FolderEntry;

    fn saved() -> Servers {
        Servers {
            servers: vec![
                SavedServer { address: "me@box".into(), name: None, recent: vec!["/srv/app".into(), "/srv/web".into()] },
                SavedServer { address: "tailscale://pi:7319".into(), name: Some("Pi".into()), recent: vec![] },
            ],
            ..Default::default()
        }
    }

    /// Against an in-process server standing in for `box`: pick it, go to a path, enter a folder,
    /// open a repo.
    #[gpui::test]
    fn browses_a_server_and_opens_a_repo(cx: &mut gpui::TestAppContext) {
        cx.executor().allow_parking();
        let dir = std::env::temp_dir().join(format!("scry-picker-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("work/app/.git")).unwrap();
        std::fs::create_dir_all(dir.join("work/notes")).unwrap();
        let dir = dir.canonicalize().unwrap();
        let server = scry_server::Server::new(None);
        cx.update(|cx| {
            gpui_kit::init(cx);
            cx.set_global(crate::settings::Settings::defaults());
            crate::theme::Theme::dark_2026().install(cx);
            crate::text_input::bind_keys(cx);
            let hosts = Hosts::new(None);
            hosts.add("me@box".into(), crate::backend::test_link(&server));
            cx.set_global(hosts);
        });
        let servers = Servers { servers: vec![SavedServer { address: "me@box".into(), ..Default::default() }], ..Default::default() };
        let window = cx.add_window(|_, cx| ServerPicker::with_servers(servers, cx));
        let picker = window.root(cx).unwrap();
        let mut vcx = gpui::VisualTestContext::from_window(window.into(), cx);
        let events = Rc::new(std::cell::RefCell::new(Vec::new()));
        let seen = events.clone();
        vcx.update(|_, cx| cx.subscribe(&picker, move |_, event: &ServerPickerEvent, _| seen.borrow_mut().push(event.clone())).detach());
        let settle = |vcx: &mut gpui::VisualTestContext| {
            for _ in 0..20 {
                vcx.run_until_parked();
                std::thread::sleep(Duration::from_millis(5));
            }
        };
        let rows = |vcx: &mut gpui::VisualTestContext| picker.read_with(vcx, |p, _| p.rows().to_vec());

        // The saved server shows as connected; picking it browses it.
        assert_eq!(vcx.update(|_, cx| status(cx.try_global::<Hosts>(), Some("me@box"))), Status::Connected);
        let index = rows(&mut vcx).iter().position(|r| *r == Row::Server { host: "me@box".into() }).unwrap();
        picker.update(&mut vcx, |p, cx| p.confirm(index, cx));
        settle(&mut vcx);
        assert_eq!(picker.read_with(&vcx, |p, _| p.browsing().map(str::to_string)), Some("me@box".into()));
        assert!(matches!(rows(&mut vcx)[0], Row::Open(_)), "the home folder is listed");

        // A typed path goes there; a plain folder is entered, a repo opens.
        let work = dir.join("work");
        picker.update(&mut vcx, |p, cx| p.set_query(&work.to_string_lossy(), cx));
        picker.update(&mut vcx, |p, cx| p.confirm(0, cx));
        settle(&mut vcx);
        let listed = rows(&mut vcx);
        assert_eq!(listed[0], Row::Open(work.clone()));
        assert!(listed.contains(&Row::Folder { path: work.join("notes"), name: "notes".into(), is_repo: false }));
        let repo = listed.iter().position(|r| matches!(r, Row::Folder { is_repo: true, .. })).unwrap();
        picker.update(&mut vcx, |p, cx| p.confirm(repo, cx));
        assert_eq!(events.borrow().last(), Some(&ServerPickerEvent::Open(Location { host: Some("me@box".into()), path: work.join("app") })));

        // A server not connected yet asks the workspace to connect, and shows how that went.
        picker.update(&mut vcx, |p, cx| {
            p.stage = Stage::Servers;
            p.servers.add("you@other");
            p.set_query("", cx);
            p.rebuild(cx);
        });
        let index = rows(&mut vcx).iter().position(|r| *r == Row::Server { host: "you@other".into() }).unwrap();
        picker.update(&mut vcx, |p, cx| p.confirm(index, cx));
        assert_eq!(events.borrow().last(), Some(&ServerPickerEvent::Connect("you@other".into())));
        assert!(matches!(&rows(&mut vcx)[0], Row::Message(m) if m.starts_with("Connecting to you@other")));
        picker.update(&mut vcx, |p, cx| p.host_connected("you@other", Err("ssh: Could not resolve hostname other".into()), cx));
        assert_eq!(rows(&mut vcx)[0], Row::Message("ssh: Could not resolve hostname other".into()));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn reads_typed_addresses() {
        assert_eq!(address_in("me@box"), Some(("me@box".into(), None)));
        assert_eq!(address_in("ssh://me@box/srv/repo"), Some(("me@box".into(), Some("/srv/repo".into()))));
        assert_eq!(address_in("tailscale://pi"), Some(("tailscale://pi:7319".into(), None)));
        assert_eq!(address_in("box"), None, "a bare word filters instead");
        assert_eq!(address_in("/srv/repo"), None);
        assert_eq!(address_in("me @box"), None);
    }

    #[test]
    fn lists_servers_with_their_recent_folders_and_offers_new_addresses() {
        let rows = server_rows(&saved(), "");
        assert_eq!(rows[0], Row::Local);
        assert_eq!(rows[1], Row::Server { host: "me@box".into() });
        assert_eq!(rows[2], Row::Recent { host: "me@box".into(), path: "/srv/app".into() });
        assert_eq!(rows[4], Row::Server { host: "tailscale://pi:7319".into() });

        let rows = server_rows(&saved(), "web");
        assert_eq!(rows, [Row::Server { host: "me@box".into() }, Row::Recent { host: "me@box".into(), path: "/srv/web".into() }]);

        let rows = server_rows(&saved(), "you@other");
        assert_eq!(rows[0], Row::Connect { host: "you@other".into(), path: None });
        assert!(!server_rows(&saved(), "me@box").contains(&Row::Connect { host: "me@box".into(), path: None }), "already saved");
    }

    #[test]
    fn lists_folders_to_open_or_enter() {
        let folder = Folder {
            path: "/home/me".into(),
            parent: Some("/home".into()),
            entries: vec![FolderEntry { name: "notes".into(), is_repo: false }, FolderEntry { name: "scry".into(), is_repo: true }],
        };
        let rows = folder_rows(&folder, "");
        assert_eq!(rows[0], Row::Open("/home/me".into()));
        assert_eq!(rows[1], Row::Parent("/home".into()));
        assert_eq!(rows[3], Row::Folder { path: "/home/me/scry".into(), name: "scry".into(), is_repo: true });
        assert_eq!(folder_rows(&folder, "scr"), [Row::Folder { path: "/home/me/scry".into(), name: "scry".into(), is_repo: true }]);
        assert_eq!(folder_rows(&folder, "~/src"), [Row::GoTo("~/src".into())]);
        assert!(matches!(folder_rows(&folder, "zzz")[0], Row::Message(_)));
    }
}
