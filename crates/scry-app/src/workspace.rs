//! The window: title bar with the project switcher and the active project's tabs, above the
//! active project (spec 4.3, 4.4).

use std::path::{Path, PathBuf};

use gpui::{
    Context, Entity, FocusHandle, Focusable, IntoElement, PathPromptOptions, PromptLevel, Render, Window,
    div, prelude::*, px,
};
use scry_core::{Session, TabState, WindowState};

use crate::actions::*;
use crate::backend::Backend;
use crate::hosts::{Hosts, Location};
use crate::server_picker::{ServerPicker, ServerPickerEvent};
use crate::editor_groups::{Axis, Direction};
use crate::project::{DiffMode, LeftView, Project};
use crate::project_switcher::{ProjectInfo, ProjectSwitcher, ProjectSwitcherEvent};
use crate::tab_strip::{TabInfo, TabStrip};
use crate::icons::{self, icon};
use crate::settings::Fonts;
use crate::theme::Theme;
use crate::theme_picker::{ThemePicker, ThemePickerEvent};

/// Height of the title bar (it holds the tabs), 40 px; the traffic lights are centred
/// in it.
pub const TITLE_BAR_HEIGHT: f32 = 40.0;
/// Room left of the first tab for the traffic lights.
const TRAFFIC_LIGHT_SPACE: f32 = 76.0;

pub struct Workspace {
    projects: Vec<Entity<Project>>,
    active: usize,
    tab_strip: Entity<TabStrip>,
    focus_handle: FocusHandle,
    /// Where the session is saved (`None`: don't save, e.g. in tests).
    session_path: Option<PathBuf>,
    window_state: Option<WindowState>,
    last_saved: String,
    /// The session as last scheduled for saving (cheap to compare on every redraw).
    last_snapshot: Option<Session>,
    _save_task: Option<gpui::Task<()>>,
    /// Hosts being connected to over SSH, with the projects to open once they are (6.1).
    connecting: std::collections::HashMap<String, Vec<(Location, Option<TabState>)>>,
    /// File → Open Remote… (client-server.md 6.6), while it's showing.
    server_picker: Option<Entity<ServerPicker>>,
    /// The project switcher's list (spec 4.5), while it's showing.
    project_switcher: Option<Entity<ProjectSwitcher>>,
    /// The colour theme picker (spec 4.2), while open.
    theme_picker: Option<Entity<ThemePicker>>,
    /// The side pane tabs' raised background: the pill it's at, and its slide there (spec 4.9).
    side_tab_at: Option<usize>,
    side_tab_glide: Option<(f32, crate::motion::Motion)>,
    /// The agent panel's tabs scroll like the project's; the active one is brought into view.
    agent_tabs_scroll: gpui::ScrollHandle,
    agent_tab_shown: std::cell::Cell<Option<usize>>,
}

impl Workspace {
    /// `keep_session`: restore-and-save tabs in the session file (`--new-instance` windows don't).
    pub fn new(keep_session: bool, window: &mut Window, cx: &mut Context<Self>) -> Self {
        // Follow the OS light/dark appearance.
        cx.observe_window_appearance(window, |_, window, cx| {
            crate::theme::install_chosen(window.appearance(), cx);
            cx.notify();
        })
        .detach();

        let weak = cx.entity().downgrade();
        let tab_strip = cx.new(|_| TabStrip::new(weak));
        // The tab strip and the project switcher redraw whenever the workspace changes (projects
        // and tabs added, closed, activated, retitled).
        cx.observe_self(|this, cx| {
            this.tab_strip.update(cx, |_, cx| cx.notify());
            if let Some(switcher) = this.project_switcher.clone() {
                switcher.update(cx, |_, cx| cx.notify());
            }
        })
        .detach();

        // Save the session as it changes (debounced), and once more on quit.
        cx.observe_self(|this, cx| this.schedule_save(cx)).detach();
        cx.observe_window_bounds(window, |this, window, cx| {
            this.window_state = Some(window_state(window));
            this.schedule_save(cx);
        })
        .detach();
        cx.on_app_quit(|this, cx| {
            let session = this.snapshot(cx);
            this.write_session(&session, cx);
            async {}
        })
        .detach();

        Self {
            projects: Vec::new(),
            active: 0,
            tab_strip,
            focus_handle: cx.focus_handle(),
            session_path: Session::path().filter(|_| keep_session),
            window_state: Some(window_state(window)),
            last_saved: String::new(),
            last_snapshot: None,
            _save_task: None,
            connecting: Default::default(),
            server_picker: None,
            project_switcher: None,
            theme_picker: None,
            side_tab_at: None,
            side_tab_glide: None,
            agent_tabs_scroll: gpui::ScrollHandle::new(),
            agent_tab_shown: Default::default(),
        }
    }

    // MARK: Session (spec 3.4)

    /// Reopens the saved tabs (skipping folders that are gone) with their layouts.
    pub fn restore(&mut self, session: &Session, window: &mut Window, cx: &mut Context<Self>) {
        let (tabs, active) = session.existing_tabs();
        for tab in &tabs {
            let location = Location { host: tab.host.clone(), path: tab.path.clone() };
            self.open_location(location, Some(tab.clone()), window, cx);
        }
        if active < self.projects.len() {
            self.activate(active, cx);
        }
    }

    fn snapshot(&self, cx: &gpui::App) -> Session {
        Session {
            tabs: self.projects.iter().map(|p| p.read(cx).tab_state(cx)).collect::<Vec<TabState>>(),
            active: self.active,
            window: self.window_state,
        }
    }

    /// Writes the session half a second after the last change (pane drags change it constantly).
    fn schedule_save(&mut self, cx: &mut Context<Self>) {
        if self.session_path.is_none() {
            return;
        }
        let snapshot = self.snapshot(cx);
        if self.last_snapshot.as_ref() == Some(&snapshot) {
            return;
        }
        self.last_snapshot = Some(snapshot);
        self._save_task = Some(cx.spawn(async move |this, cx| {
            cx.background_executor().timer(std::time::Duration::from_millis(500)).await;
            this.update(cx, |this, cx| {
                let session = this.snapshot(cx);
                this.write_session(&session, cx);
            })
            .ok();
        }));
    }

    /// Saves right away (window closing / app quitting).
    pub fn save_now(&mut self, cx: &mut Context<Self>) {
        let session = self.snapshot(cx);
        self.write_session(&session, cx);
    }

    /// Saves the layout on the server (client-server.md 5.4) and the session file (the window,
    /// and the tabs for when there's no server).
    fn write_session(&mut self, session: &Session, cx: &gpui::App) {
        let Some(path) = &self.session_path else { return };
        let text = session.to_toml();
        if text == self.last_saved {
            return;
        }
        if let Some(connection) = cx.try_global::<Hosts>().and_then(|h| h.local.as_ref()).map(|link| link.connection()) {
            let layout = Session { window: None, ..session.clone() };
            connection.notify(scry_proto::Request::LayoutSet { toml: layout.to_toml() });
        }
        if session.save_to(path).is_ok() {
            self.last_saved = text;
        }
    }

    /// Settings were reloaded from config.toml: redraw with them and say so in the status bar.
    pub fn config_reloaded(&mut self, error: Option<String>, window: &mut Window, cx: &mut Context<Self>) {
        // The theme may have changed, and fonts: GPUI Kit's editor reads them from its theme.
        crate::theme::install_chosen(window.appearance(), cx);
        window.refresh();
        // Panes are cached views: make each one redraw with the new fonts and settings.
        for project in self.projects.clone() {
            project.update(cx, |p, cx| p.settings_changed(window, cx));
        }
        let warning = cx.global::<crate::settings::Settings>().font_warning.clone();
        let warning = warning.or_else(|| crate::theme::Themes::summary(cx));
        let (text, is_error) = match (error, warning) {
            (Some(error), _) => (format!("config.toml not applied: {error}"), true),
            (None, Some(warning)) => (format!("Reloaded config.toml, but {warning}"), true),
            (None, None) => ("Reloaded config.toml".to_string(), false),
        };
        self.show_message(text, is_error, cx);
        cx.notify();
    }

    /// Shows a message in the active tab's status bar.
    pub fn show_message(&mut self, text: String, is_error: bool, cx: &mut Context<Self>) {
        self.with_active(cx, |project, cx| project.show_message(text, is_error, cx));
    }

    /// Opens forwarded paths (from a second `scry` invocation) and brings the window forward.
    pub fn open_forwarded(&mut self, paths: &[PathBuf], window: &mut Window, cx: &mut Context<Self>) {
        self.open_paths(paths, window, cx);
        window.activate_window();
        cx.activate(true);
    }

    fn active_project(&self) -> Option<&Entity<Project>> {
        self.projects.get(self.active)
    }

    /// The project switcher's rows, plus the active index.
    pub fn project_infos(&self, cx: &gpui::App) -> (Vec<ProjectInfo>, usize) {
        let projects = self
            .projects
            .iter()
            .map(|p| {
                let p = p.read(cx);
                ProjectInfo {
                    name: p.backend.name(),
                    host: p.backend.host().map(str::to_string),
                    branch: p.branch(),
                    changes: p.change_count,
                    activity: p.has_unseen_activity,
                }
            })
            .collect();
        (projects, self.active)
    }

    /// The active project's tabs for the tab strip, plus the one on screen.
    pub fn space_infos(&self, cx: &gpui::App) -> Option<(Vec<TabInfo>, usize)> {
        self.active_project().map(|p| p.read(cx).space_infos(cx))
    }

    /// ⌘T / `+`: a new tab with a terminal in the active project (spec 9.8).
    pub fn new_tab(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(project) = self.active_project().cloned() {
            project.update(cx, |p, cx| p.new_tab(window, cx));
        }
    }

    pub fn activate_space(&mut self, index: usize, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(project) = self.active_project().cloned() {
            project.update(cx, |p, cx| p.activate_space(index, window, cx));
        }
    }

    /// A tab dragged onto another (spec 4.5).
    pub fn move_space(&mut self, from: usize, to: usize, cx: &mut Context<Self>) {
        self.with_active(cx, |p, cx| p.move_space(from, to, cx));
    }

    /// A pane dropped on a tab (spec 9.8).
    pub fn move_pane_to_space(&mut self, pane: crate::editor_groups::GroupId, index: usize, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(project) = self.active_project().cloned() {
            project.update(cx, |p, cx| {
                p.move_pane_to_space(pane, index, cx);
                p.focus_editor_area(window, cx);
            });
        }
    }

    pub fn close_space(&mut self, index: usize, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(project) = self.active_project().cloned() {
            project.update(cx, |p, cx| p.close_space(index, window, cx));
        }
    }

    // MARK: Theme picker (spec 4.2)

    fn open_theme_picker(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.theme_picker.is_some() {
            return;
        }
        let themes = match cx.try_global::<crate::theme::Themes>() {
            Some(themes) => themes.set.names(),
            None => scry_core::theme::ThemeSet::builtin().names(),
        };
        let current = Theme::get(cx).name.clone();
        let picker = cx.new(|cx| ThemePicker::new(themes, current, cx));
        cx.subscribe_in(&picker, window, Self::on_theme_picker_event).detach();
        picker.update(cx, |p, cx| p.focus(window, cx));
        self.theme_picker = Some(picker);
        cx.notify();
    }

    fn on_theme_picker_event(&mut self, _: &Entity<ThemePicker>, event: &ThemePickerEvent, window: &mut Window, cx: &mut Context<Self>) {
        match event {
            ThemePickerEvent::Preview(name) => {
                if crate::theme::install_named(name, cx) {
                    self.redraw_in_new_theme(window, cx);
                }
            }
            ThemePickerEvent::Confirm { name, dark } => {
                crate::theme::install_named(name, cx);
                self.redraw_in_new_theme(window, cx);
                // The config watcher then reloads it, which installs the same theme.
                let os_dark = matches!(window.appearance(), gpui::WindowAppearance::Dark | gpui::WindowAppearance::VibrantDark);
                if let Err(error) = scry_core::config::Config::save_theme(name, *dark, os_dark) {
                    self.show_message(format!("Couldn't save the theme to config.toml: {error}"), true, cx);
                }
                self.close_theme_picker(window, cx);
            }
            ThemePickerEvent::Dismiss => {
                crate::theme::install_chosen(window.appearance(), cx);
                self.redraw_in_new_theme(window, cx);
                self.close_theme_picker(window, cx);
            }
        }
    }

    fn close_theme_picker(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.theme_picker = None;
        self.focus_active(window, cx);
        cx.notify();
    }

    /// Every view redraws in the theme just installed.
    fn redraw_in_new_theme(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        window.refresh();
        for project in self.projects.clone() {
            project.update(cx, |p, cx| p.theme_changed(cx));
        }
        cx.notify();
    }

    // MARK: Project switcher (spec 4.5)

    /// The round button: shows (or hides) the list of projects.
    fn toggle_switcher(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.project_switcher.take().is_some() {
            self.focus_active(window, cx);
            cx.notify();
            return;
        }
        let weak = cx.entity().downgrade();
        let (projects, active) = self.project_infos(cx);
        let switcher = cx.new(|cx| ProjectSwitcher::new(weak, &projects, active, cx));
        cx.subscribe_in(&switcher, window, Self::on_switcher_event).detach();
        switcher.update(cx, |s, cx| s.focus(window, cx));
        self.project_switcher = Some(switcher);
        cx.notify();
    }

    fn close_switcher(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.project_switcher = None;
        self.focus_active(window, cx);
        cx.notify();
    }

    /// Keyboard focus back in the active project (its focused pane).
    fn focus_active(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        match self.active_project().cloned() {
            Some(project) => project.update(cx, |p, cx| p.focus_editor_area(window, cx)),
            None => window.focus(&self.focus_handle, cx),
        }
    }

    fn on_switcher_event(&mut self, _: &Entity<ProjectSwitcher>, event: &ProjectSwitcherEvent, window: &mut Window, cx: &mut Context<Self>) {
        match event.clone() {
            ProjectSwitcherEvent::Dismiss => self.close_switcher(window, cx),
            ProjectSwitcherEvent::Activate(index) => {
                self.activate(index, cx);
                self.close_switcher(window, cx);
            }
            ProjectSwitcherEvent::Close(index) => self.close(index, window, cx),
            ProjectSwitcherEvent::OpenFolder => {
                self.close_switcher(window, cx);
                self.prompt_open(window, cx);
            }
            ProjectSwitcherEvent::OpenRemote => {
                self.close_switcher(window, cx);
                self.open_remote(&OpenRemote, window, cx);
            }
        }
    }

    /// Opens the folder `path` (or an `ssh://` location) as a tab, or focuses its tab if already
    /// open.
    pub fn open_path(&mut self, path: &Path, window: &mut Window, cx: &mut Context<Self>) {
        self.open_location(Location::parse(path), None, window, cx);
    }

    /// Opens a project, with its saved layout when restoring. A host not yet connected is
    /// connected first, in the background (client-server.md 6.1).
    pub fn open_location(&mut self, location: Location, state: Option<TabState>, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(host) = location.host.clone() {
            let connected = cx.try_global::<Hosts>().is_some_and(|h| h.link(Some(&host)).is_some());
            if !connected {
                let waiting = self.connecting.entry(host.clone()).or_default();
                waiting.push((location, state));
                if waiting.len() == 1 {
                    self.connect(host, window, cx);
                }
                cx.notify();
                return;
            }
        }
        let backend = match Backend::open(&location, cx) {
            Ok(backend) => backend,
            Err(message) => {
                let _ = window.prompt(PromptLevel::Warning, "Can’t Open Folder", Some(&message), &["OK"], cx);
                return;
            }
        };
        if let Some(index) = self.projects.iter().position(|p| p.read(cx).backend == backend) {
            self.activate(index, cx);
            return;
        }
        // The folder joins its server's recent list (client-server.md 6.6).
        let mut servers = scry_core::servers::Servers::load();
        match backend.host() {
            Some(host) => servers.note_opened(host, &backend.root().to_string_lossy()),
            None => servers.note_opened_local(&backend.root().to_string_lossy()),
        }
        servers.save();
        let project = cx.new(|cx| Project::new(backend, window, cx));
        cx.observe(&project, |_, _, cx| cx.notify()).detach();   // title and tabs follow project state
        // The agent panel's thread tabs are in the title bar (spec 14.2).
        let panel = project.read(cx).agent_panel.clone();
        cx.observe(&panel, |_, _, cx| cx.notify()).detach();
        // A project opens on its terminal (spec 12.1).
        match &state {
            Some(state) => project.update(cx, |p, cx| p.apply_tab_state(state, window, cx)),
            None => project.update(cx, |p, cx| p.place_terminals(window, cx)),
        }
        project.update(cx, |p, cx| p.focus_editor_area(window, cx));
        self.projects.push(project);
        self.activate(self.projects.len() - 1, cx);
    }

    /// Connects to an SSH host off the UI thread, then opens the projects waiting for it.
    fn connect(&mut self, host: String, window: &mut Window, cx: &mut Context<Self>) {
        if !cx.has_global::<Hosts>() {
            cx.set_global(Hosts::new(None));
        }
        self.show_message(format!("Connecting to {}…", Location::host_label(&host)), false, cx);
        let task = cx.background_executor().spawn({
            let host = host.clone();
            async move { crate::hosts::connect(&host) }
        });
        cx.spawn_in(window, async move |this, cx| {
            let result = task.await;
            this.update_in(cx, |this, window, cx| {
                let waiting = this.connecting.remove(&host).unwrap_or_default();
                let outcome = result.as_ref().map(|_| ()).map_err(Clone::clone);
                if let Some(picker) = this.server_picker.clone() {
                    picker.update(cx, |p, cx| p.host_connected(&host, outcome, cx));
                }
                match result {
                    Ok(link) => {
                        cx.global::<Hosts>().add(host, link);
                        for (location, state) in waiting {
                            this.open_location(location, state, window, cx);
                        }
                    }
                    // Only the picker was waiting: it shows the error itself.
                    Err(_) if waiting.is_empty() => {}
                    Err(error) => {
                        let title = format!("Can’t connect to {}", Location::host_label(&host));
                        let _ = window.prompt(PromptLevel::Warning, &title, Some(&error), &["OK"], cx);
                    }
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    // MARK: Servers (client-server.md 6.6)

    /// File → Open Remote…: shows (or hides) the server picker.
    fn open_remote(&mut self, _: &OpenRemote, window: &mut Window, cx: &mut Context<Self>) {
        if self.server_picker.take().is_some() {
            window.focus(&self.focus_handle, cx);
            cx.notify();
            return;
        }
        let picker = cx.new(ServerPicker::new);
        cx.subscribe_in(&picker, window, Self::on_picker_event).detach();
        picker.update(cx, |p, cx| p.focus(window, cx));
        self.server_picker = Some(picker);
        cx.notify();
    }

    fn close_picker(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.server_picker = None;
        window.focus(&self.focus_handle, cx);
        cx.notify();
    }

    fn on_picker_event(&mut self, _: &Entity<ServerPicker>, event: &ServerPickerEvent, window: &mut Window, cx: &mut Context<Self>) {
        match event.clone() {
            ServerPickerEvent::Dismiss => self.close_picker(window, cx),
            ServerPickerEvent::OpenLocal => {
                self.close_picker(window, cx);
                self.prompt_open(window, cx);
            }
            ServerPickerEvent::Open(location) => {
                self.close_picker(window, cx);
                self.open_location(location, None, window, cx);
            }
            ServerPickerEvent::Connect(host) => self.ensure_connecting(host, window, cx),
            ServerPickerEvent::Disconnect(host) => self.disconnect_host(host, window, cx),
            ServerPickerEvent::StopServer(None) => window.dispatch_action(Box::new(QuitServer), cx),
            ServerPickerEvent::StopServer(Some(host)) => self.stop_host(host, window, cx),
        }
    }

    /// Connects to a host for the picker, which hears the outcome through `host_connected`.
    fn ensure_connecting(&mut self, host: String, window: &mut Window, cx: &mut Context<Self>) {
        if cx.try_global::<Hosts>().is_some_and(|h| h.link(Some(&host)).is_some()) {
            if let Some(picker) = self.server_picker.clone() {
                picker.update(cx, |p, cx| p.host_connected(&host, Ok(()), cx));
            }
            return;
        }
        if self.connecting.contains_key(&host) {
            return;
        }
        self.connecting.insert(host.clone(), Vec::new());
        self.connect(host, window, cx);
    }

    /// The project tabs on a host.
    fn projects_on(&self, host: &str, cx: &gpui::App) -> Vec<Entity<Project>> {
        self.projects.iter().filter(|p| p.read(cx).backend.host() == Some(host)).cloned().collect()
    }

    /// Disconnect: the host's project tabs close by detaching (their terminals and unsaved edits
    /// stay on the server), then its link stops. Asks first when there are tabs.
    fn disconnect_host(&mut self, host: String, window: &mut Window, cx: &mut Context<Self>) {
        let projects = self.projects_on(&host, cx);
        let label = Location::host_label(&host).to_string();
        let question = (!projects.is_empty()).then(|| {
            (
                format!("Disconnect from {label}?"),
                format!("Its {} close. Their terminals and unsaved edits stay on the server for next time.", tabs(projects.len())),
                "Disconnect",
            )
        });
        self.confirm_then(question, window, cx, move |this, cx| {
            for project in &projects {
                this.remove_project(project, false, cx);
            }
            if let Some(link) = cx.try_global::<Hosts>().and_then(|h| h.remove(&host)) {
                link.stop();
                link.connection().close();
            }
            this.refresh_picker(cx);
        });
    }

    /// Stop Server on a remote host: asks, stops its projects' work, shuts the server down.
    fn stop_host(&mut self, host: String, window: &mut Window, cx: &mut Context<Self>) {
        let projects = self.projects_on(&host, cx);
        let label = Location::host_label(&host).to_string();
        let mut detail = "Its terminals and agents stop, and unsaved changes kept there are lost.".to_string();
        if !projects.is_empty() {
            detail.push_str(&format!(" Its {} close.", tabs(projects.len())));
        }
        let question = Some((format!("Stop the Scry server on {label}?"), detail, "Stop Server"));
        self.confirm_then(question, window, cx, move |this, cx| {
            for project in &projects {
                this.remove_project(project, true, cx);
            }
            if let Some(link) = cx.try_global::<Hosts>().and_then(|h| h.remove(&host)) {
                link.stop();
                link.connection().notify(scry_proto::Request::Shutdown);
            }
            this.refresh_picker(cx);
        });
    }

    /// Runs `then` at once, or after the user agrees to `question` (title, detail, button).
    fn confirm_then(
        &mut self,
        question: Option<(String, String, &'static str)>,
        window: &mut Window,
        cx: &mut Context<Self>,
        then: impl FnOnce(&mut Self, &mut Context<Self>) + 'static,
    ) {
        let Some((title, detail, button)) = question else {
            then(self, cx);
            return;
        };
        let answer = window.prompt(PromptLevel::Warning, &title, Some(&detail), &[button, "Cancel"], cx);
        cx.spawn_in(window, async move |this, cx| {
            if answer.await.ok() == Some(0) {
                this.update(cx, |this, cx| then(this, cx)).ok();
            }
        })
        .detach();
    }

    fn refresh_picker(&mut self, cx: &mut Context<Self>) {
        if let Some(picker) = self.server_picker.clone() {
            picker.update(cx, |p, cx| p.refresh(cx));
        }
        cx.notify();
    }

    /// The local daemon is from an older build of Scry, with work running on it (an idle one
    /// was replaced at startup): offers to restart it so this build's server code runs. On
    /// Restart, the link starts a new daemon and the projects reconnect to it.
    pub fn offer_server_restart(&mut self, outdated: &crate::hosts::OutdatedServer, window: &mut Window, cx: &mut Context<Self>) {
        let detail = format!(
            "It keeps running when Scry quits, so it still has the old build's code (fixes to terminals, language servers and agents aren't in it). Restarting it: {}",
            outdated.consequences()
        );
        let answer = window.prompt(PromptLevel::Warning, "The Scry server is from an older build", Some(&detail), &["Restart Server", "Not Now"], cx);
        cx.spawn_in(window, async move |this, cx| {
            if answer.await.ok() != Some(0) {
                return;
            }
            this.update(cx, |this, cx| {
                let Some(link) = cx.try_global::<Hosts>().and_then(|h| h.local.clone()) else { return };
                // The layout goes to disk with the old daemon, and the new one reads it.
                this.save_now(cx);
                link.connection().notify(scry_proto::Request::Shutdown);
            })
            .ok();
        })
        .detach();
    }

    /// Quit Server (client-server.md 5.2): stops the daemon, and with it every terminal and the
    /// unsaved buffers it kept, then quits. Asks first.
    fn quit_server(&mut self, _: &QuitServer, window: &mut Window, cx: &mut Context<Self>) {
        let Some(link) = cx.try_global::<Hosts>().and_then(|h| h.local.clone()) else {
            cx.quit();
            return;
        };
        let answer = window.prompt(
            gpui::PromptLevel::Warning,
            "Quit Scry and its server?",
            Some("Terminals and agents still running stop, and unsaved changes are lost. Quit Scry alone to leave them running."),
            &["Quit Server", "Cancel"],
            cx,
        );
        cx.spawn_in(window, async move |this, cx| {
            if answer.await.ok() != Some(0) {
                return;
            }
            this.update(cx, |this, cx| {
                this.save_now(cx);
                // Or the link would start the daemon again (6A.3).
                link.stop();
                link.connection().notify(scry_proto::Request::Shutdown);
                cx.quit();
            })
            .ok();
        })
        .detach();
    }

    /// Shows the folder picker; each chosen folder opens as a tab.
    pub fn prompt_open(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let paths = cx.prompt_for_paths(PathPromptOptions {
            files: false,
            directories: true,
            multiple: true,
            prompt: Some("Open".into()),
        });
        cx.spawn_in(window, async move |this, cx| {
            let Ok(Ok(Some(paths))) = paths.await else { return };
            this.update_in(cx, |this, window, cx| {
                for path in paths {
                    this.open_path(&path, window, cx);
                }
            })
            .ok();
        })
        .detach();
    }

    pub fn open_paths(&mut self, paths: &[PathBuf], window: &mut Window, cx: &mut Context<Self>) {
        for path in paths {
            self.open_path(path, window, cx);
        }
    }

    /// No project tabs, and none on the way from a host being connected.
    pub fn is_empty(&self) -> bool {
        self.projects.is_empty() && self.connecting.is_empty()
    }

    pub fn activate(&mut self, index: usize, cx: &mut Context<Self>) {
        if index >= self.projects.len() {
            return;
        }
        self.active = index;
        for (i, project) in self.projects.iter().enumerate() {
            project.update(cx, |project, _| {
                project.is_active = i == index;
                if project.is_active {
                    project.has_unseen_activity = false;
                }
            });
        }
        cx.notify();
    }

    /// Closes a project tab. With shells running or unsaved edits on a server, asks whether to
    /// detach (keep them for later) or stop them (client-server.md 5.2).
    pub fn close(&mut self, index: usize, window: &mut Window, cx: &mut Context<Self>) {
        let Some(project) = self.projects.get(index).cloned() else { return };
        let (terminals, unsaved, agents) = project.read(cx).work_in_progress(cx);
        if !project.read(cx).backend.can_detach() || (terminals == 0 && unsaved == 0 && agents == 0) {
            // Nothing to keep (or no server to keep it on): close for good.
            self.remove_project(&project, true, cx);
            return;
        }
        let plural = |n: usize, one: &str, many: &str| if n == 1 { format!("1 {one}") } else { format!("{n} {many}") };
        let mut parts = Vec::new();
        if terminals > 0 {
            parts.push(format!("{} still running", plural(terminals, "terminal is", "terminals are")));
        }
        if unsaved > 0 {
            parts.push(format!("{} unsaved changes", plural(unsaved, "file has", "files have")));
        }
        if agents > 0 {
            parts.push(format!("{} working", plural(agents, "agent is", "agents are")));
        }
        let detail = format!(
            "{}. Detach to keep them on the server: opening the folder again brings them back.",
            parts.join(" and ")
        );
        let name = project.read(cx).name();
        let answer = window.prompt(PromptLevel::Info, &format!("Close {name}?"), Some(&detail), &["Detach", "Stop and Close", "Cancel"], cx);
        cx.spawn_in(window, async move |this, cx| {
            let stop = match answer.await {
                Ok(0) => false,
                Ok(1) => true,
                _ => return,
            };
            this.update(cx, |this, cx| this.remove_project(&project, stop, cx)).ok();
        })
        .detach();
    }

    /// Takes a project tab away, stopping its work or detaching from it.
    fn remove_project(&mut self, project: &Entity<Project>, stop: bool, cx: &mut Context<Self>) {
        let Some(index) = self.projects.iter().position(|p| p == project) else { return };
        let project = self.projects.remove(index);
        if stop {
            project.update(cx, |p, cx| p.shut_down(cx));
        } else {
            project.update(cx, |p, cx| p.detach(cx));
        }
        if self.active > index || self.active >= self.projects.len() {
            self.active = self.active.saturating_sub(1);
        }
        if !self.projects.is_empty() {
            self.activate(self.active, cx);
        }
        cx.notify();
    }

    fn with_active(&mut self, cx: &mut Context<Self>, f: impl FnOnce(&mut Project, &mut Context<Project>)) {
        if let Some(project) = self.active_project().cloned() {
            project.update(cx, f);
        }
    }

    // MARK: Action handlers

    fn on_open(&mut self, _: &OpenProject, window: &mut Window, cx: &mut Context<Self>) {
        self.prompt_open(window, cx);
    }
    /// ⌘W: the focused pane, or the project once it has none.
    fn on_close(&mut self, _: &CloseTab, window: &mut Window, cx: &mut Context<Self>) {
        let closed_editor = self
            .active_project()
            .cloned()
            .is_some_and(|project| project.update(cx, |p, cx| p.close_active_editor(window, cx)));
        if !closed_editor {
            self.close(self.active, window, cx);
        }
    }
    fn on_save_file(&mut self, _: &SaveFile, _: &mut Window, cx: &mut Context<Self>) {
        self.with_active(cx, |p, cx| p.save_active(cx));
    }
    /// ⌃Tab / ⌃⇧Tab: the next or previous project (spec 5.1).
    fn on_next_project(&mut self, _: &NextProject, window: &mut Window, cx: &mut Context<Self>) {
        if !self.projects.is_empty() {
            self.activate((self.active + 1) % self.projects.len(), cx);
            self.focus_active(window, cx);
        }
    }
    fn on_previous_project(&mut self, _: &PreviousProject, window: &mut Window, cx: &mut Context<Self>) {
        if !self.projects.is_empty() {
            self.activate((self.active + self.projects.len() - 1) % self.projects.len(), cx);
            self.focus_active(window, cx);
        }
    }
    /// ⌘⇧] / ⌘⇧[: the active project's next or previous tab.
    fn on_next(&mut self, _: &NextTab, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(project) = self.active_project().cloned() {
            project.update(cx, |p, cx| p.cycle_spaces(true, window, cx));
        }
    }
    fn on_previous(&mut self, _: &PreviousTab, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(project) = self.active_project().cloned() {
            project.update(cx, |p, cx| p.cycle_spaces(false, window, cx));
        }
    }
    fn on_toggle_files(&mut self, _: &ToggleFileList, window: &mut Window, cx: &mut Context<Self>) {
        self.with_active(cx, |p, cx| p.toggle_files(window, cx));
    }
    // The bottom panel and Problems (spec 5.2, 11.9), and F8 / ⇧F8 (11.3).
    fn on_toggle_panel(&mut self, _: &TogglePanel, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(project) = self.active_project().cloned() {
            project.update(cx, |p, cx| p.toggle_panel(window, cx));
        }
    }
    fn on_show_problems(&mut self, _: &ShowProblems, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(project) = self.active_project().cloned() {
            project.update(cx, |p, cx| p.show_problems(window, cx));
        }
    }
    fn on_next_problem(&mut self, _: &NextProblem, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(project) = self.active_project().cloned() {
            project.update(cx, |p, cx| p.go_to_problem(true, window, cx));
        }
    }
    fn on_previous_problem(&mut self, _: &PreviousProblem, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(project) = self.active_project().cloned() {
            project.update(cx, |p, cx| p.go_to_problem(false, window, cx));
        }
    }
    fn on_show_search(&mut self, _: &ShowSearch, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(project) = self.active_project().cloned() {
            project.update(cx, |p, cx| p.show_search(window, cx));
        }
    }
    fn on_show_explorer(&mut self, _: &ShowExplorer, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(project) = self.active_project().cloned() {
            project.update(cx, |p, cx| p.show_left_view(crate::project::LeftView::Explorer, window, cx));
        }
    }
    fn on_show_source_control(&mut self, _: &ShowSourceControl, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(project) = self.active_project().cloned() {
            project.update(cx, |p, cx| p.show_left_view(crate::project::LeftView::SourceControl, window, cx));
        }
    }
    fn on_toggle_agent(&mut self, _: &ToggleAgentPanel, window: &mut Window, cx: &mut Context<Self>) {
        self.with_active(cx, |p, cx| p.toggle_agent(window, cx));
    }
    fn on_focus_agent(&mut self, _: &FocusAgentPrompt, window: &mut Window, cx: &mut Context<Self>) {
        self.with_active(cx, |p, cx| p.focus_agent(window, cx));
    }
    fn on_side_by_side(&mut self, _: &ShowSideBySide, _: &mut Window, cx: &mut Context<Self>) {
        self.with_active(cx, |p, cx| p.set_diff_mode(DiffMode::SideBySide, cx));
    }
    fn on_inline(&mut self, _: &ShowInline, _: &mut Window, cx: &mut Context<Self>) {
        self.with_active(cx, |p, cx| p.set_diff_mode(DiffMode::Inline, cx));
    }
    fn split(&mut self, axis: Axis, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(project) = self.active_project().cloned() {
            project.update(cx, |p, cx| p.split(axis, window, cx));
        }
    }
    fn focus_group(&mut self, direction: Direction, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(project) = self.active_project().cloned() {
            project.update(cx, |p, cx| p.focus_group(direction, window, cx));
        }
    }
    fn on_toggle_diff_mode(&mut self, _: &ToggleDiffMode, _: &mut Window, cx: &mut Context<Self>) {
        self.with_active(cx, |p, cx| {
            let mode = p.diff_mode.toggled();
            p.set_diff_mode(mode, cx)
        });
    }
}

impl Focusable for Workspace {
    fn focus_handle(&self, _: &gpui::App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

impl Render for Workspace {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        crate::frame_counter::rendered("Workspace");
        let theme = Theme::get(cx).clone();
        // The side pane tabs' raised background slides to the shown view, and the title bar
        // follows a side pane growing or shrinking (spec 4.9).
        if let Some(project) = self.active_project() {
            let project = project.read(cx);
            let at = project.left_view.index();
            if self.side_tab_glide.as_ref().is_some_and(|(_, motion)| motion.done()) {
                self.side_tab_glide = None;
            }
            if crate::motion::enabled(cx)
                && let Some(previous) = self.side_tab_at
                && previous != at
            {
                let drawn = previous as f32 + side_glide_left(self.side_tab_glide.as_ref());
                self.side_tab_glide = Some((drawn - at as f32, crate::motion::Motion::new(crate::motion::TAB)));
            }
            self.side_tab_at = Some(at);
            if self.side_tab_glide.is_some() || project.side_motion_running() {
                window.request_animation_frame();
            }
        }

        let body = match self.active_project() {
            Some(project) => project.clone().into_any_element(),
            None => self.render_empty(&theme, cx).into_any_element(),
        };

        // The extensions that are on: their key bindings require their flags (spec 13.4).
        let mut key_context = String::from("Workspace");
        for flag in crate::extensions::Extensions::context_flags(cx) {
            key_context.push(' ');
            key_context.push_str(&flag);
        }
        div()
            .id("workspace")
            .key_context(key_context.as_str())
            .track_focus(&self.focus_handle)
            .on_action(cx.listener(Self::quit_server))
            .on_action(cx.listener(Self::open_remote))
            .on_action(cx.listener(Self::on_open))
            .on_action(cx.listener(Self::on_close))
            .on_action(cx.listener(Self::on_next))
            .on_action(cx.listener(Self::on_previous))
            .on_action(cx.listener(|this, _: &ActivateTab1, window, cx| this.activate_space(0, window, cx)))
            .on_action(cx.listener(|this, _: &ActivateTab2, window, cx| this.activate_space(1, window, cx)))
            .on_action(cx.listener(|this, _: &ActivateTab3, window, cx| this.activate_space(2, window, cx)))
            .on_action(cx.listener(|this, _: &ActivateTab4, window, cx| this.activate_space(3, window, cx)))
            .on_action(cx.listener(|this, _: &ActivateTab5, window, cx| this.activate_space(4, window, cx)))
            .on_action(cx.listener(|this, _: &ActivateTab6, window, cx| this.activate_space(5, window, cx)))
            .on_action(cx.listener(|this, _: &ActivateTab7, window, cx| this.activate_space(6, window, cx)))
            .on_action(cx.listener(|this, _: &ActivateTab8, window, cx| this.activate_space(7, window, cx)))
            .on_action(cx.listener(|this, _: &ActivateLastTab, window, cx| {
                let last = this.active_project().map_or(0, |p| p.read(cx).spaces.len().saturating_sub(1));
                this.activate_space(last, window, cx)
            }))
            .on_action(cx.listener(|this, _: &NewTab, window, cx| this.new_tab(window, cx)))
            .on_action(cx.listener(|this, _: &SelectColorTheme, window, cx| this.open_theme_picker(window, cx)))
            .on_action(cx.listener(Self::on_next_project))
            .on_action(cx.listener(Self::on_previous_project))
            .on_action(cx.listener(Self::on_toggle_files))
            .on_action(cx.listener(Self::on_toggle_agent))
            .on_action(cx.listener(Self::on_focus_agent))
            .on_action(cx.listener(Self::on_show_explorer))
            .on_action(cx.listener(Self::on_toggle_panel))
            .on_action(cx.listener(Self::on_show_search))
            .on_action(cx.listener(Self::on_show_problems))
            .on_action(cx.listener(Self::on_next_problem))
            .on_action(cx.listener(Self::on_previous_problem))
            .on_action(cx.listener(Self::on_save_file))
            .on_action(cx.listener(Self::on_show_source_control))
            .on_action(cx.listener(Self::on_side_by_side))
            .on_action(cx.listener(Self::on_inline))
            .on_action(cx.listener(Self::on_toggle_diff_mode))
            .on_action(cx.listener(|this, _: &OpenFile, window, cx| {
                if let Some(project) = this.active_project().cloned() {
                    project.update(cx, |p, cx| p.open_selected(window, cx));
                }
            }))
            .on_action(cx.listener(|this, _: &FocusOtherPane, window, cx| {
                if let Some(project) = this.active_project().cloned() {
                    project.update(cx, |p, cx| p.focus_other_pane(window, cx));
                }
            }))
            .on_action(cx.listener(|this, _: &FocusTerminal, window, cx| {
                if let Some(project) = this.active_project().cloned() {
                    project.update(cx, |p, cx| p.toggle_terminal_focus(window, cx));
                }
            }))
            .on_action(cx.listener(|this, _: &NewTerminal, window, cx| this.new_tab(window, cx)))
            .on_action(cx.listener(|this, _: &ToggleZoomPane, _, cx| {
                this.with_active(cx, |p, cx| {
                    let id = p.active_group();
                    p.toggle_zoom(id, cx);
                })
            }))
            .on_action(cx.listener(|this, _: &ToggleFloatPane, window, cx| {
                if let Some(project) = this.active_project().cloned() {
                    project.update(cx, |p, cx| {
                        let id = p.active_group();
                        p.toggle_float(id, window, cx);
                    });
                }
            }))
            .on_action(cx.listener(|this, _: &ClearTerminal, _, cx| this.with_active(cx, |p, cx| p.clear_terminal(cx))))
            .on_action(cx.listener(|this, _: &SplitRight, window, cx| this.split(Axis::Row, window, cx)))
            .on_action(cx.listener(|this, _: &SplitDown, window, cx| this.split(Axis::Column, window, cx)))
            .on_action(cx.listener(|this, _: &FocusGroupLeft, window, cx| this.focus_group(Direction::Left, window, cx)))
            .on_action(cx.listener(|this, _: &FocusGroupRight, window, cx| this.focus_group(Direction::Right, window, cx)))
            .on_action(cx.listener(|this, _: &FocusGroupUp, window, cx| this.focus_group(Direction::Up, window, cx)))
            .on_action(cx.listener(|this, _: &FocusGroupDown, window, cx| this.focus_group(Direction::Down, window, cx)))
            .on_action(cx.listener(|this, _: &FocusFileList, window, cx| {
                if let Some(project) = this.active_project().cloned() {
                    project.update(cx, |p, cx| p.focus_file_list(window, cx));
                }
            }))
            .on_action(cx.listener(|this, _: &NextChange, _, cx| {
                this.with_active(cx, |p, cx| p.group().diff_view.update(cx, |v, cx| v.next_change(cx)))
            }))
            .on_action(cx.listener(|this, _: &PreviousChange, _, cx| {
                this.with_active(cx, |p, cx| p.group().diff_view.update(cx, |v, cx| v.previous_change(cx)))
            }))
            .on_action(cx.listener(|this, _: &GoToFile, window, cx| {
                if let Some(project) = this.active_project().cloned() {
                    project.update(cx, |p, cx| p.toggle_quick_open(window, cx));
                }
            }))
            .on_action(cx.listener(|this, _: &FocusFilter, window, cx| {
                if let Some(project) = this.active_project().cloned() {
                    project.update(cx, |p, cx| p.focus_filter(window, cx));
                }
            }))
            .flex()
            .flex_col()
            .size_full()
            .font_family(Fonts::get(cx).ui.clone())
            .text_size(px(13.))
            .text_color(theme.foreground)
            .bg(theme.window_bg)
            .relative()
            .child(self.render_title_bar(&theme, window, cx))
            .child(div().flex().flex_col().flex_1().min_h_0().child(body))
            .when_some(self.server_picker.clone(), |d, picker| {
                d.child(
                    gpui::deferred(div().absolute().top(px(TITLE_BAR_HEIGHT + 4.)).left_0().right_0().flex().justify_center().child(picker))
                        .with_priority(2),
                )
            })
            // Under its button (spec 4.5).
            .when_some(self.project_switcher.clone(), |d, switcher| {
                d.child(gpui::deferred(div().absolute().top(px(TITLE_BAR_HEIGHT + 2.)).left(px(TRAFFIC_LIGHT_SPACE)).child(switcher)).with_priority(2))
            })
            // Where Quick Open shows.
            .when_some(self.theme_picker.clone(), |d, picker| {
                d.child(
                    gpui::deferred(div().absolute().top(px(TITLE_BAR_HEIGHT + 4.)).left_0().right_0().flex().justify_center().child(picker))
                        .with_priority(2),
                )
            })
    }
}

impl Workspace {
    fn render_title_bar(&self, theme: &Theme, window: &Window, cx: &mut Context<Self>) -> impl IntoElement {
        let width = f32::from(window.viewport_size().width);
        let active = self.active_project().map(|p| p.read(cx));
        // The side pane at the right, as drawn now (it grows and shrinks, spec 4.9): the part of
        // the title bar above it, with its tabs, follows it (4.4).
        let side = active.map(|p| (p.files_drawn(width), p.files_width(), p.left_view)).filter(|(drawn, _, _)| *drawn > 0.5);
        let (files_on, agent_on) = active.map(|p| (p.show_files, p.show_agent)).unwrap_or((true, true));
        let agent = active.map(|p| (p.agent_drawn_now(width), p.agent_panel.clone())).filter(|(drawn, _)| *drawn > 0.5);
        // Another project's repository changed in the background.
        let activity = self.projects.iter().any(|p| p.read(cx).has_unseen_activity);
        let switcher_open = self.project_switcher.is_some();

        // The project switcher's pill button: its icon and the active project's server (spec 4.5).
        let server: gpui::SharedString = match active.and_then(|p| p.backend.host()) {
            None => "This Mac".into(),
            Some(host) => crate::hosts::Location::host_label(host).to_string().into(),
        };
        let label_width = switcher_label_width(&server, window, cx);
        let switcher = div()
            .id("project-switcher-button")
            .relative()
            .flex()
            .flex_none()
            .items_center()
            .gap(px(SWITCHER_GAP))
            .h(px(TITLE_BUTTON))
            .pl(px(SWITCHER_PAD_LEFT))
            .pr(px(SWITCHER_PAD_RIGHT))
            .mr(px(crate::card_tabs::END_PADDING))
            .rounded_full()
            .border_1()
            .border_color(theme.card_border)
            .cursor_pointer()
            .when(switcher_open, |d| d.bg(theme.button_hover_bg))
            .hover(|s| s.bg(theme.button_hover_bg))
            .child(icon(icons::LAYERS, 16.).text_color(if switcher_open { theme.foreground } else { theme.description }))
            .child(
                div()
                    .flex_none()
                    .w(px(label_width))
                    .truncate()
                    .text_size(px(SWITCHER_TEXT))
                    .text_color(if switcher_open { theme.foreground } else { theme.description })
                    .child(server),
            )
            .when(activity, |d| {
                d.child(div().absolute().top(px(-1.)).right(px(-1.)).child(icon(icons::CIRCLE_FILLED, 8.).text_color(theme.focus_border)))
            })
            .on_click(cx.listener(|this, _, window, cx| this.toggle_switcher(window, cx)));

        div()
            .id("title-bar")
            .relative()
            .flex()
            .flex_none()
            .items_center()
            .h(px(TITLE_BAR_HEIGHT))
            .bg(theme.title_bar)
            // The tabs' bar border (spec 4.5); the active tab covers it.
            .child(crate::card_tabs::bottom_border(theme))
            // The traffic lights and the project switcher (spec 4.4).
            .child(
                div()
                    .flex()
                    .flex_none()
                    .items_center()
                    .h_full()
                    .child(window_drag_area(div().flex_none().w(px(TRAFFIC_LIGHT_SPACE)).h_full()))
                    .child(switcher),
            )
            // It fills the bar up to the buttons; its empty end moves the window.
            .child(self.tab_strip.clone())
            // A debug build running beside the installed app (developing Scry with Scry).
            .when(scry_core::config::Config::IS_DEV_BUILD, |d| {
                d.child(
                    div()
                        .flex_none()
                        .mr_2()
                        .px_1p5()
                        .rounded_full()
                        .bg(theme.mode_visual)
                        .text_color(theme.on_accent)
                        .text_size(px(10.))
                        .font_weight(gpui::FontWeight::BOLD)
                        .child("DEV"),
                )
            })
            // The agent panel's toggle and tabs, while it can be opened (spec Article 14).
            .when(crate::agent_panel::AGENT_PANEL, |d| d.child({
                let toggle = title_button(theme, "toggle-agent",
                    if agent_on { icons::LAYOUT_SIDEBAR_RIGHT } else { icons::LAYOUT_SIDEBAR_RIGHT_OFF }, agent_on,
                    cx.listener(|this, _, window, cx| this.with_active(cx, |p, cx| p.toggle_agent(window, cx))));
                // Above the agent panel while it's shown: its thread tabs, as wide as the panel
                // (it grows and shrinks with it, spec 4.4, 14.2).
                match agent {
                    Some((drawn, panel)) => div()
                        .flex()
                        .flex_none()
                        .items_center()
                        .gap_1()
                        .h_full()
                        .w(px(drawn + 1.))
                        .overflow_hidden()
                        .pl(px(crate::card_tabs::END_PADDING))
                        .pr_2()
                        .border_l_1()
                        .border_color(theme.card_border)
                        .children(self.render_agent_tabs(&panel, theme, cx))
                        .child(window_drag_area(div().flex_1().min_w(px(4.)).h_full()))
                        .child(toggle)
                        .into_any_element(),
                    None => div().flex().flex_none().pr_2().child(toggle).into_any_element(),
                }
            }))
            // Above the side pane while it's shown: its tabs (6.1), then toggle side pane (4.4).
            .child({
                let toggle = title_button(theme, "toggle-files",
                    if files_on { icons::LAYOUT_SIDEBAR_RIGHT } else { icons::LAYOUT_SIDEBAR_RIGHT_OFF }, files_on,
                    cx.listener(|this, _, window, cx| this.with_active(cx, |p, cx| p.toggle_files(window, cx))));
                match side {
                    // As wide as the pane, starting with its 1 px line, never narrower than its
                    // tabs and button; the tabs fade with the pane.
                    Some((drawn, files_width, view)) => div()
                        .flex()
                        .flex_none()
                        .items_center()
                        .h_full()
                        .map(|d| {
                            if (drawn - files_width).abs() < 0.5 {
                                d.min_w(px(files_width + 1.))
                            } else {
                                d.w(px((drawn + 1.).max(SIDE_PART_MIN))).overflow_hidden()
                            }
                        })
                        .pr_2()
                        .border_l_1()
                        .border_color(theme.card_border)
                        .child(div().flex_none().opacity((drawn / files_width).clamp(0., 1.)).child(self.render_side_tabs(view, theme, cx)))
                        .child(window_drag_area(div().flex_1().h_full()))
                        .child(toggle)
                        .into_any_element(),
                    None => div().flex().flex_none().pr_2().child(toggle).into_any_element(),
                }
            })
    }

    /// The agent panel's threads as tabs (spec 14.2): its agent's logo and title, `×` on hover,
    /// then `+` for a new thread.
    /// Nothing while there are no threads (the panel lists the agents to start one with).
    fn render_agent_tabs(&self, panel: &Entity<crate::agent_panel::AgentPanel>, theme: &Theme, cx: &mut Context<Self>) -> Option<gpui::AnyElement> {
        let tabs = panel.read(cx).tabs();
        if tabs.is_empty() {
            self.agent_tab_shown.set(None);
            return None;
        }
        let add = {
            let panel = panel.clone();
            div()
                .id("agent-new-thread")
                .flex()
                .flex_none()
                .items_center()
                .justify_center()
                .size(px(28.))
                .rounded_full()
                .cursor_pointer()
                .hover(|s| s.bg(theme.button_hover_bg))
                .child(icon(icons::ADD, 16.).text_color(theme.description))
                .on_click(move |_, _, cx| panel.update(cx, |p, cx| p.toggle_agents_menu(cx)))
        };
        // One thread: no tabs, its logo and title right on the title bar, `×` on hover.
        if let [tab] = tabs.as_slice() {
            self.agent_tab_shown.set(None);
            let close = panel.clone();
            return Some(
                div()
                    .id("agent-single")
                    .group("agent-single")
                    .flex()
                    .flex_shrink(1.)
                    .min_w_0()
                    .items_center()
                    .gap_1p5()
                    .child(div().flex_none().child(crate::agent_panel::agent_logo(&tab.agent, 14., theme)))
                    .child(crate::card_tabs::title(tab.title.clone()).min_w_0().text_color(theme.tab_active_fg))
                    .child(
                        div()
                            .id("agent-single-close")
                            .flex()
                            .flex_none()
                            .items_center()
                            .justify_center()
                            .size(px(crate::tab_strip::CLOSE_SIZE))
                            .rounded_full()
                            .map(|d| if tab.working { d } else { d.invisible().group_hover("agent-single", |s| s.visible()) })
                            .hover(|s| s.bg(theme.button_hover_bg))
                            .child(icon(if tab.working { icons::LOADING } else { icons::CLOSE }, 14.).text_color(theme.description))
                            .on_click(move |_, _, cx| close.update(cx, |p, cx| p.close_thread(0, cx))),
                    )
                    .child(add)
                    .into_any_element(),
            );
        }
        // Switching threads brings the active one into view.
        let active = tabs.iter().position(|t| t.active);
        if active.is_some() && active != self.agent_tab_shown.get() {
            self.agent_tab_shown.set(active);
            self.agent_tabs_scroll.scroll_to_item(active.unwrap_or(0));
        }
        let scroll = self.agent_tabs_scroll.clone();
        let mut track = div()
            .id("agent-tab-scroll")
            .flex()
            .items_center()
            .gap(px(2.))
            .h_full()
            .min_w_0()
            .overflow_x_scroll()
            .track_scroll(&self.agent_tabs_scroll)
            .on_scroll(cx.listener(move |_, event: &gpui::ScrollEvent, _, cx| {
                if crate::tab_strip::wheel_scrolls_sideways(&scroll, event) {
                    cx.notify();
                }
            }));
        for (index, tab) in tabs.into_iter().enumerate() {
            let group: gpui::SharedString = format!("agent-tab-{index}").into();
            let fg = if tab.active { theme.tab_active_fg } else { theme.tab_inactive_fg };
            let (activate, close) = (panel.clone(), panel.clone());
            track = track.child(
                crate::card_tabs::pill(("agent-tab", index), tab.active, tab.active, theme)
                    .group(group.clone())
                    .flex_none()
                    .max_w(px(180.))
                    .gap_1p5()
                    .pl_2()
                    .pr_1()
                    .child(div().flex_none().child(crate::agent_panel::agent_logo(&tab.agent, 14., theme)))
                    .child(crate::card_tabs::title(tab.title).min_w_0().text_color(fg))
                    .child(
                        div()
                            .id(("agent-tab-close", index))
                            .flex()
                            .flex_none()
                            .items_center()
                            .justify_center()
                            .size(px(crate::tab_strip::CLOSE_SIZE))
                            .rounded_full()
                            .map(|d| if tab.working { d } else { d.invisible().group_hover(group.clone(), |s| s.visible()) })
                            .hover(|s| s.bg(theme.button_hover_bg))
                            .child(icon(if tab.working { icons::LOADING } else { icons::CLOSE }, 14.).text_color(theme.description))
                            .on_click(move |_, _, cx| {
                                cx.stop_propagation();
                                close.update(cx, |p, cx| p.close_thread(index, cx));
                            }),
                    )
                    .on_click(move |_, window, cx| activate.update(cx, |p, cx| p.activate(index, window, cx))),
            );
        }
        Some(div()
            .flex()
            .flex_shrink(1.)
            .min_w_0()
            .items_center()
            .gap_1()
            .child(crate::tab_strip::boxed_track(theme, track))
            .child(add)
            .into_any_element())
    }

    /// The side pane's Explorer / Source Control / Search tabs (spec 6.1): a small pill group of icons.
    fn render_side_tabs(&self, view: LeftView, theme: &Theme, cx: &mut Context<Self>) -> impl IntoElement {
        let tab = |index: usize, glyph: &'static str, tab_view: LeftView, cx: &mut Context<Self>| {
            let active = view == tab_view;
            let fg = if active { theme.tab_active_fg } else { theme.tab_inactive_fg };
            crate::card_tabs::pill(("side-tab", index), active, false, theme)
                .w(px(SIDE_PILL))
                .justify_center()
                .px(px(8.))
                .child(icon(glyph, 16.).text_color(fg))
                .on_click(cx.listener(move |this, _, window, cx| {
                    if let Some(project) = this.active_project().cloned() {
                        project.update(cx, |p, cx| p.show_left_view(tab_view, window, cx));
                    }
                }))
        };
        // The raised background, drawn once behind the pills so it slides between them (4.9).
        let at = view.index() as f32 + side_glide_left(self.side_tab_glide.as_ref());
        let raised = div()
            .absolute()
            .top(px(crate::card_tabs::TRACK_PAD))
            .left(px(crate::card_tabs::TRACK_PAD + at * (SIDE_PILL + 2.)))
            .w(px(SIDE_PILL))
            .h(px(crate::card_tabs::PILL_HEIGHT))
            .rounded_full()
            .bg(theme.tab_pill_bg)
            .shadow_sm();
        crate::card_tabs::track(theme)
            .relative()
            .flex_none()
            .ml(px(crate::card_tabs::END_PADDING))
            .child(raised)
            .child(tab(0, icons::FILES, LeftView::Explorer, cx))
            .child(tab(1, icons::SOURCE_CONTROL, LeftView::SourceControl, cx))
            .child(tab(2, icons::SEARCH, LeftView::Search, cx))
    }

    /// VS Code-style welcome when no project is open.
    fn render_empty(&self, theme: &Theme, cx: &mut Context<Self>) -> impl IntoElement {
        div()
            .flex()
            .flex_col()
            .size_full()
            .items_center()
            .justify_center()
            .gap_3()
            .child(div().text_size(px(20.)).text_color(theme.description).child("No repository open"))
            .child(
                div()
                    .id("open-folder")
                    .px_3()
                    .py_1()
                    .rounded_md()
                    .bg(theme.focus_border)
                    .text_color(theme.on_accent)
                    .cursor_pointer()
                    .child("Open Folder…  ⌘O")
                    .on_click(cx.listener(|this, _, window, cx| this.prompt_open(window, cx))),
            )
            .child(
                div()
                    .id("open-remote")
                    .px_3()
                    .py_1()
                    .rounded_md()
                    .border_1()
                    .border_color(theme.card_border)
                    .cursor_pointer()
                    .child("Open Remote…  ⇧⌘O")
                    .on_click(cx.listener(|this, _, window, cx| this.open_remote(&OpenRemote, window, cx))),
            )
    }
}

fn title_button(
    theme: &Theme,
    id: &'static str,
    glyph: &'static str,
    on: bool,
    on_click: impl Fn(&gpui::ClickEvent, &mut Window, &mut gpui::App) + 'static,
) -> impl IntoElement {
    div()
        .id(id)
        .flex()
        .items_center()
        .justify_center()
        .size(px(TITLE_BUTTON))
        .rounded_full()
        .cursor_pointer()
        .hover(|s| s.bg(theme.button_hover_bg))
        .child(icon(glyph, 16.).text_color(if on { theme.foreground } else { theme.description }))
        .on_click(on_click)
}

/// The project switcher pill: its padding, gap and server name's text.
const SWITCHER_PAD_LEFT: f32 = 8.0;
const SWITCHER_PAD_RIGHT: f32 = 12.0;
const SWITCHER_GAP: f32 = 6.0;
const SWITCHER_TEXT: f32 = 12.0;
/// A longer server name is cut short with `…`.
const SWITCHER_MAX_LABEL: f32 = 140.0;

/// The server name's width in the switcher pill, up to its most.
fn switcher_label_width(label: &gpui::SharedString, window: &Window, cx: &gpui::App) -> f32 {
    let font = gpui::font(Fonts::get(cx).ui.clone());
    let run = gpui::TextRun { len: label.len(), font, color: gpui::black(), background_color: None, underline: None, strikethrough: None };
    let line = window.text_system().shape_line(label.clone(), px(SWITCHER_TEXT), &[run], None);
    (f32::from(line.width) + 1.0).ceil().min(SWITCHER_MAX_LABEL)
}
/// The title bar's round buttons: as tall as the tabs' track (spec 4.4).
const TITLE_BUTTON: f32 = 32.0;
/// A side pane tab's width: a 16 px icon and 8 px each side.
const SIDE_PILL: f32 = 32.0;
/// The part of the title bar above the side pane, at its narrowest while the pane slides: the
/// tabs' track (two pills, 2 px apart, in its padding) and the toggle, with their spacing.
const SIDE_PART_MIN: f32 =
    1.0 + crate::card_tabs::END_PADDING + 2.0 * crate::card_tabs::TRACK_PAD + 3.0 * SIDE_PILL + 2.0 * 2.0 + TITLE_BUTTON + 8.0;

/// What's left of the side tabs' slide: its offset (in pills) scaled by the part still to go.
fn side_glide_left(glide: Option<&(f32, crate::motion::Motion)>) -> f32 {
    glide.map_or(0.0, |(offset, motion)| offset * (1.0 - motion.progress()))
}

/// Empty title bar space: dragging it moves the window, double-clicking zooms, like a native
/// title bar (Scry owns the title bar's drags, so its tabs can be dragged, spec 4.4).
pub fn window_drag_area(area: gpui::Div) -> gpui::Div {
    area.on_mouse_down(gpui::MouseButton::Left, |event, window, _| {
        if event.click_count == 2 {
            window.titlebar_double_click();
        } else {
            window.start_window_move();
        }
    })
}

fn window_state(window: &Window) -> WindowState {
    let (bounds, maximized) = match window.window_bounds() {
        gpui::WindowBounds::Windowed(b) => (b, false),
        gpui::WindowBounds::Maximized(b) | gpui::WindowBounds::Fullscreen(b) => (b, true),
    };
    WindowState {
        x: f32::from(bounds.origin.x),
        y: f32::from(bounds.origin.y),
        width: f32::from(bounds.size.width),
        height: f32::from(bounds.size.height),
        maximized,
    }
}

/// "1 project", "3 projects".
fn tabs(count: usize) -> String {
    if count == 1 { "1 project".into() } else { format!("{count} projects") }
}
