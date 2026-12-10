//! The window: title bar with the project tabs, above the active project (spec 4.3, 4.4).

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
use crate::project::{DiffMode, Project};
use crate::tab_strip::{TabInfo, TabStrip};
use crate::icons::{self, icon};
use crate::settings::Fonts;
use crate::theme::Theme;

/// Height of the title bar (it holds the project tabs), VS Code's 35 px; the traffic lights are
/// centred in it.
pub const TITLE_BAR_HEIGHT: f32 = 35.0;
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
}

impl Workspace {
    /// `keep_session`: restore-and-save tabs in the session file (`--new-instance` windows don't).
    pub fn new(keep_session: bool, window: &mut Window, cx: &mut Context<Self>) -> Self {
        // Follow the OS light/dark appearance.
        cx.observe_window_appearance(window, |_, window, cx| {
            Theme::for_appearance(window.appearance()).install(cx);
            cx.notify();
        })
        .detach();

        let weak = cx.entity().downgrade();
        let tab_strip = cx.new(|_| TabStrip::new(weak));
        // The tab strip redraws whenever the workspace changes (tabs added, closed, activated).
        cx.observe_self(|this, cx| this.tab_strip.update(cx, |_, cx| cx.notify())).detach();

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
        // Fonts may have changed: GPUI Kit's editor reads them from its theme.
        Theme::get(cx).clone().install(cx);
        window.refresh();
        // Panes are cached views: make each one redraw with the new fonts and settings.
        for project in self.projects.clone() {
            project.update(cx, |p, cx| p.settings_changed(window, cx));
        }
        let warning = cx.global::<crate::settings::Settings>().font_warning.clone();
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

    /// Tab labels for the tab strip, plus the active index.
    pub fn tab_infos(&self, cx: &gpui::App) -> (Vec<TabInfo>, usize) {
        let tabs = self
            .projects
            .iter()
            .map(|p| {
                let p = p.read(cx);
                TabInfo {
                    name: p.name(),
                    branch: p.branch(),
                    changes: p.change_count,
                    activity: p.has_unseen_activity,
                }
            })
            .collect();
        (tabs, self.active)
    }

    /// Opens the repository containing `path` (or an `ssh://` location) as a tab, or focuses its
    /// tab if already open.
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
        if let Some(host) = backend.host() {
            // The server and folder join the saved list (6.6).
            let mut servers = scry_core::servers::Servers::load();
            servers.note_opened(host, &backend.root().to_string_lossy());
            servers.save();
        }
        let project = cx.new(|cx| Project::new(backend, window, cx));
        cx.observe(&project, |_, _, cx| cx.notify()).detach();   // title and tabs follow project state
        if let Some(state) = &state {
            project.update(cx, |p, cx| p.apply_tab_state(state, window, cx));
        }
        project.update(cx, |p, cx| p.focus_file_list(window, cx));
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
        let (terminals, unsaved) = project.read(cx).work_in_progress(cx);
        if !project.read(cx).backend.can_detach() || (terminals == 0 && unsaved == 0) {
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
    /// ⌘W: the active editor tab, or the project tab once it has none.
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
    fn on_next_editor_tab(&mut self, _: &NextEditorTab, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(project) = self.active_project().cloned() {
            project.update(cx, |p, cx| p.cycle_editor_tabs(true, window, cx));
        }
    }
    fn on_previous_editor_tab(&mut self, _: &PreviousEditorTab, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(project) = self.active_project().cloned() {
            project.update(cx, |p, cx| p.cycle_editor_tabs(false, window, cx));
        }
    }
    fn on_next(&mut self, _: &NextTab, _: &mut Window, cx: &mut Context<Self>) {
        if !self.projects.is_empty() {
            self.activate((self.active + 1) % self.projects.len(), cx);
        }
    }
    fn on_previous(&mut self, _: &PreviousTab, _: &mut Window, cx: &mut Context<Self>) {
        if !self.projects.is_empty() {
            self.activate((self.active + self.projects.len() - 1) % self.projects.len(), cx);
        }
    }
    fn on_toggle_files(&mut self, _: &ToggleFileList, window: &mut Window, cx: &mut Context<Self>) {
        self.with_active(cx, |p, cx| p.toggle_files(window, cx));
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
    fn on_side_by_side(&mut self, _: &ShowSideBySide, _: &mut Window, cx: &mut Context<Self>) {
        self.with_active(cx, |p, cx| p.set_diff_mode(DiffMode::SideBySide, cx));
    }
    fn on_inline(&mut self, _: &ShowInline, _: &mut Window, cx: &mut Context<Self>) {
        self.with_active(cx, |p, cx| p.set_diff_mode(DiffMode::Inline, cx));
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
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = Theme::get(cx).clone();

        let body = match self.active_project() {
            Some(project) => project.clone().into_any_element(),
            None => self.render_empty(&theme, cx).into_any_element(),
        };

        div()
            .id("workspace")
            .key_context("Workspace")
            .track_focus(&self.focus_handle)
            .on_action(cx.listener(Self::quit_server))
            .on_action(cx.listener(Self::open_remote))
            .on_action(cx.listener(Self::on_open))
            .on_action(cx.listener(Self::on_close))
            .on_action(cx.listener(Self::on_next))
            .on_action(cx.listener(Self::on_previous))
            .on_action(cx.listener(|this, _: &ActivateTab1, _, cx| this.activate(0, cx)))
            .on_action(cx.listener(|this, _: &ActivateTab2, _, cx| this.activate(1, cx)))
            .on_action(cx.listener(|this, _: &ActivateTab3, _, cx| this.activate(2, cx)))
            .on_action(cx.listener(|this, _: &ActivateTab4, _, cx| this.activate(3, cx)))
            .on_action(cx.listener(|this, _: &ActivateTab5, _, cx| this.activate(4, cx)))
            .on_action(cx.listener(|this, _: &ActivateTab6, _, cx| this.activate(5, cx)))
            .on_action(cx.listener(|this, _: &ActivateTab7, _, cx| this.activate(6, cx)))
            .on_action(cx.listener(|this, _: &ActivateTab8, _, cx| this.activate(7, cx)))
            .on_action(cx.listener(|this, _: &ActivateLastTab, _, cx| {
                let last = this.projects.len().saturating_sub(1);
                this.activate(last, cx)
            }))
            .on_action(cx.listener(Self::on_toggle_files))
            .on_action(cx.listener(Self::on_toggle_agent))
            .on_action(cx.listener(Self::on_show_explorer))
            .on_action(cx.listener(Self::on_save_file))
            .on_action(cx.listener(Self::on_next_editor_tab))
            .on_action(cx.listener(Self::on_previous_editor_tab))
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
            .on_action(cx.listener(|this, _: &FocusFileList, window, cx| {
                if let Some(project) = this.active_project().cloned() {
                    project.update(cx, |p, cx| p.focus_file_list(window, cx));
                }
            }))
            .on_action(cx.listener(|this, _: &NextChange, _, cx| {
                this.with_active(cx, |p, cx| p.diff_view.update(cx, |v, cx| v.next_change(cx)))
            }))
            .on_action(cx.listener(|this, _: &PreviousChange, _, cx| {
                this.with_active(cx, |p, cx| p.diff_view.update(cx, |v, cx| v.previous_change(cx)))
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
            .child(self.render_title_bar(&theme, cx))
            .child(div().flex().flex_col().flex_1().min_h_0().child(body))
            .when_some(self.server_picker.clone(), |d, picker| {
                d.child(
                    gpui::deferred(div().absolute().top(px(TITLE_BAR_HEIGHT + 4.)).left_0().right_0().flex().justify_center().child(picker))
                        .with_priority(2),
                )
            })
    }
}

impl Workspace {
    fn render_title_bar(&self, theme: &Theme, cx: &mut Context<Self>) -> impl IntoElement {
        let active = self.active_project().map(|p| p.read(cx));
        let (files_on, agent_on, mode) = active
            .map(|p| (p.show_files, p.show_agent, p.diff_mode))
            .unwrap_or((true, true, DiffMode::SideBySide));

        div()
            .id("title-bar")
            .relative()
            .flex()
            .flex_none()
            .items_center()
            .h(px(TITLE_BAR_HEIGHT))
            .bg(theme.title_bar)
            // The project tabs' bar border (spec 4.5); the active tab covers it.
            .child(crate::card_tabs::bottom_border(theme))
            // Double-click zooms, like a native title bar.
            .on_click(|event, window, _| {
                if event.click_count() == 2 {
                    window.titlebar_double_click();
                }
            })
            .child(div().flex_none().w(px(TRAFFIC_LIGHT_SPACE)).h_full())
            .child(self.tab_strip.clone())
            .child(div().flex_1().h_full())
            // A debug build running beside the installed app (developing Scry with Scry).
            .when(scry_core::config::Config::IS_DEV_BUILD, |d| {
                d.child(
                    div()
                        .flex_none()
                        .mr_2()
                        .px_1p5()
                        .rounded_sm()
                        .bg(theme.mode_visual)
                        .text_color(gpui::white())
                        .text_size(px(10.))
                        .font_weight(gpui::FontWeight::BOLD)
                        .child("DEV"),
                )
            })
            .child(
                div()
                    .flex()
                    .flex_none()
                    .gap_0p5()
                    .pr_2()
                    .child(title_button(theme, "toggle-files",
                        if files_on { icons::LAYOUT_SIDEBAR_LEFT } else { icons::LAYOUT_SIDEBAR_LEFT_OFF }, files_on,
                        cx.listener(|this, _, window, cx| this.with_active(cx, |p, cx| p.toggle_files(window, cx)))))
                    .child(title_button(theme, "diff-mode",
                        if mode == DiffMode::SideBySide { icons::SPLIT_HORIZONTAL } else { icons::DIFF_SINGLE }, true,
                        cx.listener(|this, _, _, cx| this.with_active(cx, |p, cx| {
                            let mode = p.diff_mode.toggled();
                            p.set_diff_mode(mode, cx)
                        }))))
                    .child(title_button(theme, "toggle-agent",
                        if agent_on { icons::LAYOUT_SIDEBAR_RIGHT } else { icons::LAYOUT_SIDEBAR_RIGHT_OFF }, agent_on,
                        cx.listener(|this, _, window, cx| this.with_active(cx, |p, cx| p.toggle_agent(window, cx))))),
            )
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
                    .text_color(gpui::white())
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
        .size(px(26.))
        .rounded_md()
        .cursor_pointer()
        .hover(|s| s.bg(theme.button_hover_bg))
        .child(icon(glyph, 16.).text_color(if on { theme.foreground } else { theme.description }))
        .on_click(on_click)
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

/// "1 project tab", "3 project tabs".
fn tabs(count: usize) -> String {
    if count == 1 { "1 project tab".into() } else { format!("{count} project tabs") }
}
