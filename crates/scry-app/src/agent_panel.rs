//! The agent panel (spec Article 14): threads with ACP agents, in the right card. The threads run
//! on the project's server (client-server.md 4.9), which talks to the agents; the panel attaches
//! to them, applies each change the server sends to its copy of the transcript, and sends what you
//! do back as requests. It draws the transcript: replies as markdown, thinking, tool calls, plans,
//! permission requests, and plans to approve or edit (14.3).

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};

use agent_client_protocol::v1::schema::{PermissionOptionKind, PlanEntryStatus, ToolCallStatus, ToolKind};
use futures::StreamExt as _;
use gpui::{
    AnyElement, App, ClipboardItem, Context, ElementId, Entity, FocusHandle, Focusable, FontWeight, Hsla, IntoElement, Render, ScrollHandle, SharedString, Task, WeakEntity, Window,
    div, prelude::*, px,
};
use gpui_kit::base::input::{InputEvent, Textarea, TextareaState};
use gpui_kit::component::text::{TextView, TextViewStyle};
use scry_core::agents::AgentSpec;
use scry_core::session::AgentThreadState;
use scry_core::transcript::Transcript;
pub use scry_core::transcript::{Entry, Permission, ThreadStatus as Status, Tool};
use scry_proto::{Request, ThreadSnapshot};

use crate::actions::{
    AcceptCompletion, ApproveAgentPlan, CancelAgentTurn, CopyAgentSelection, CompletionNext, CompletionPrevious, DismissCompletion, EditAgentPlan, NewAgentThread,
    SendAgentPrompt,
};
use crate::backend::Backend;
use crate::connection::{ThreadNotice, ThreadUpdate};
use crate::icons::{self, icon};
use crate::project::Project;
use crate::settings::Settings;
use crate::terminal::TerminalView;
use crate::theme::Theme;

pub struct AgentPanel {
    project: WeakEntity<Project>,
    backend: Backend,
    focus_handle: FocusHandle,
    /// The thread's own focus, taken on a click in it, so ⌘C copies what's selected there rather
    /// than going to the prompt box.
    thread_focus: FocusHandle,
    /// The agents found on the project's machine; `None` while looking.
    agents: Option<Vec<AgentSpec>>,
    threads: Vec<Thread>,
    active: Option<usize>,
    /// Ids for threads that aren't on a server (one that couldn't start), counting down.
    next_local_id: u64,
    /// Which connection the threads are attached through (a new one after a reconnect, 6A.3).
    link_generation: u64,
    _notices: Option<Task<()>>,
    _link: Option<Task<()>>,
    prompt: Entity<TextareaState>,
    _prompt_events: gpui::Subscription,
    scroll: ScrollHandle,
    menu: Option<Menu>,
    last_agent: Option<String>,
    _resolve: Option<Task<()>>,
    /// The `@` / `/` list over the prompt box (14.2).
    completion: Option<Completion>,
    /// The project's files for `@` mentions (relative to `files_base`), listed when first needed.
    files: Vec<String>,
    files_base: PathBuf,
    _files: Option<Task<()>>,
    /// The project's current folder (the Explorer's, which follows the terminal): new threads
    /// start in it and `@` lists its files.
    cwd: PathBuf,
    /// Long code blocks in replies the user opened: (thread, entry, block).
    expanded_code: HashSet<(u64, usize, usize)>,
    /// Previews of the terminals agents' commands run in (spec 14.2), by server terminal id.
    terminals: HashMap<u64, Entity<TerminalView>>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CompletionKind {
    File,
    Command,
}

struct Completion {
    kind: CompletionKind,
    /// Where the `@` or `/` is, in bytes.
    start: usize,
    items: Vec<CompletionItem>,
    selected: usize,
}

struct CompletionItem {
    label: String,
    detail: String,
    insert: String,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Menu {
    Agents,
}

pub struct Thread {
    /// The server's id for it.
    id: u64,
    /// Its agent, by name.
    agent: String,
    /// The folder its session works in (a session can't move).
    cwd: PathBuf,
    /// What was said, and what the agent told us about itself: the server's, kept up to date by
    /// its changes (`scry_core::transcript`).
    pub transcript: Transcript,
    pub status: Status,
    /// Whether its agent can load its session again (Continue, 14.1).
    load_session: bool,
    /// Thoughts and tool calls opened by a click, by entry index.
    open: HashSet<usize>,
    /// The connection to its server dropped: it shows what it had until it's attached again.
    lost: bool,
    _updates: Option<Task<()>>,
}

impl Thread {
    fn new(id: u64, agent: String, cwd: PathBuf) -> Self {
        Self { id, agent, cwd, transcript: Transcript::default(), status: Status::Idle, load_session: false, open: HashSet::new(), lost: false, _updates: None }
    }
}

/// A thread as a title bar tab.
pub struct ThreadTab {
    pub agent: String,
    pub title: String,
    pub working: bool,
    pub active: bool,
}

impl AgentPanel {
    pub fn new(project: WeakEntity<Project>, backend: Backend, window: &mut Window, cx: &mut Context<Self>) -> Self {
        // Grows with what's typed (up to 8 lines); Enter sends, ⇧Enter a new line (14.2).
        let prompt = cx.new(|cx| TextareaState::new(window, cx).auto_grow(1, 8).submit_on_enter(true).placeholder("Ask the agent…"));
        let prompt_events = cx.subscribe_in(&prompt, window, |this, _, event: &InputEvent, window, cx| match event {
            InputEvent::PressEnter { shift: false, .. } => this.send(&SendAgentPrompt, window, cx),
            InputEvent::Change => this.update_completion(cx),
            _ => {}
        });
        let mut panel = Self {
            project,
            backend: backend.clone(),
            focus_handle: cx.focus_handle(),
            thread_focus: cx.focus_handle(),
            agents: None,
            threads: Vec::new(),
            active: None,
            next_local_id: u64::MAX,
            link_generation: backend.link_generation(),
            _notices: None,
            _link: None,
            prompt,
            _prompt_events: prompt_events,
            scroll: ScrollHandle::new(),
            menu: None,
            last_agent: None,
            _resolve: None,
            completion: None,
            files: Vec::new(),
            files_base: PathBuf::new(),
            _files: None,
            cwd: backend.root().to_path_buf(),
            expanded_code: HashSet::new(),
            terminals: HashMap::new(),
        };
        panel.resolve_agents(cx);
        panel.listen(window, cx);
        // The server's threads in this project, from before (another window, or a detach).
        panel.adopt(backend.server_threads(), window, cx);
        panel
    }

    /// Looks for agents again (at start and when config.toml changes).
    pub fn resolve_agents(&mut self, cx: &mut Context<Self>) {
        let config = cx.global::<Settings>().config.agents.clone();
        let task = self.backend.resolve_agents(config);
        self._resolve = Some(cx.spawn(async move |this, cx| {
            let agents = task.await;
            this.update(cx, |this, cx| {
                this.agents = Some(agents);
                cx.notify();
            })
            .ok();
        }));
    }

    /// The project's folder moved (the Explorer follows the terminal): new threads start there and
    /// `@` lists its files. Threads already running stay where their session is.
    pub fn set_cwd(&mut self, dir: PathBuf, cx: &mut Context<Self>) {
        if self.cwd == dir {
            return;
        }
        self.cwd = dir;
        self.files.clear();
        self.files_base = PathBuf::new();
        self._files = None;
        cx.notify();
    }

    // MARK: Threads on the server (client-server.md 4.9)

    /// Hears what the server tells every client (threads made or closed elsewhere, files agents
    /// wrote), and the link coming back after a drop (6A.3).
    fn listen(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(mut notices) = self.backend.thread_notices() {
            self._notices = Some(cx.spawn_in(window, async move |this, cx| {
                while let Some(notice) = notices.next().await {
                    if this.update_in(cx, |this, window, cx| this.on_notice(notice, window, cx)).is_err() {
                        return;
                    }
                }
            }));
        }
        if self._link.is_none()
            && let Some(mut changes) = self.backend.link_changes()
        {
            self._link = Some(cx.spawn_in(window, async move |this, cx| {
                while changes.next().await.is_some() {
                    if this.update_in(cx, |this, window, cx| this.on_link_change(window, cx)).is_err() {
                        return;
                    }
                }
            }));
        }
    }

    fn on_notice(&mut self, notice: ThreadNotice, window: &mut Window, cx: &mut Context<Self>) {
        match notice {
            ThreadNotice::Opened(info) if info.root == self.backend.root() => self.adopt(vec![info.id], window, cx),
            ThreadNotice::Opened(_) => {}
            ThreadNotice::Closed(id) => {
                if let Some(index) = self.index_of(id) {
                    self.remove(index, cx);
                }
            }
            ThreadNotice::FileWritten(path) => {
                self.project.update(cx, |project, cx| project.reload_file_at(&path, window, cx)).ok();
            }
        }
    }

    /// The link came back on a new connection: attached again, each thread takes the server's
    /// transcript in place of what it showed.
    fn on_link_change(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let generation = self.backend.link_generation();
        if generation == self.link_generation || !self.backend.is_connected() {
            return cx.notify();
        }
        self.link_generation = generation;
        self.listen(window, cx);
        for id in self.threads.iter().map(|t| t.id).collect::<Vec<_>>() {
            if self.attach(id, window, cx).is_err()
                && let Some(index) = self.index_of(id)
            {
                self.remove(index, cx);
            }
        }
    }

    /// Attaches to the server's thread `id`: shown as it is, then kept up to date.
    fn attach(&mut self, id: u64, window: &mut Window, cx: &mut Context<Self>) -> Result<usize, String> {
        let (snapshot, mut updates): (ThreadSnapshot, _) = self.backend.attach_thread(id)?;
        let task = cx.spawn_in(window, async move |this, cx| {
            while let Some(update) = updates.next().await {
                if this.update(cx, |this, cx| this.on_update(id, update, cx)).is_err() {
                    return;
                }
            }
            // The connection dropped (or the thread was closed).
            this.update(cx, |this, cx| {
                if let Some(index) = this.index_of(id) {
                    this.threads[index].lost = true;
                    cx.notify();
                }
            })
            .ok();
        });
        let index = match self.index_of(id) {
            Some(index) => index,
            None => {
                self.threads.push(Thread::new(id, snapshot.info.agent.clone(), snapshot.cwd.clone()));
                self.threads.len() - 1
            }
        };
        let thread = &mut self.threads[index];
        thread.transcript = snapshot.transcript;
        thread.status = snapshot.info.status;
        thread.load_session = snapshot.load_session;
        thread.lost = false;
        thread._updates = Some(task);
        cx.notify();
        Ok(index)
    }

    fn on_update(&mut self, id: u64, update: ThreadUpdate, cx: &mut Context<Self>) {
        let Some(index) = self.index_of(id) else { return };
        let thread = &mut self.threads[index];
        match update {
            ThreadUpdate::Changed(change) => thread.transcript.change(&change),
            ThreadUpdate::Status(status, load_session) => {
                thread.status = status;
                thread.load_session = load_session;
            }
        }
        self.scroll.scroll_to_bottom();
        cx.notify();
    }

    /// Shows the server's threads `ids` that aren't shown yet (ones gone from the server are
    /// skipped).
    fn adopt(&mut self, ids: Vec<u64>, window: &mut Window, cx: &mut Context<Self>) {
        for id in ids {
            if self.index_of(id).is_none() && self.attach(id, window, cx).is_ok() && self.active.is_none() {
                self.active = Some(self.threads.len() - 1);
            }
        }
    }

    /// Sends a thread request; an error shows in the thread.
    fn request(&self, id: u64, request: Request, cx: &mut Context<Self>) {
        let reply = self.backend.thread_request(request);
        cx.spawn(async move |this, cx| {
            if let Err(e) = reply.await {
                this.update(cx, |this, cx| {
                    if let Some(index) = this.index_of(id) {
                        this.threads[index].transcript.entries.push(Entry::Notice(e));
                        cx.notify();
                    }
                })
                .ok();
            }
        })
        .detach();
    }

    // MARK: Kept across launches (14.1)

    /// The threads to keep with the layout (by id), and the shown one.
    pub fn saved_threads(&self) -> (Vec<u64>, Option<usize>) {
        (self.threads.iter().map(|t| t.id).collect(), self.active)
    }

    /// Shows the threads the layout kept (`ids`; `old` ones from before threads lived on the
    /// server are handed to it first), and the one that was shown.
    pub fn restore_threads(&mut self, ids: &[u64], old: &[AgentThreadState], active: Option<usize>, window: &mut Window, cx: &mut Context<Self>) {
        let mut all = if old.is_empty() { Vec::new() } else { self.backend.import_threads(old.to_vec()).unwrap_or_default() };
        all.extend_from_slice(ids);
        self.adopt(all.clone(), window, cx);
        if let Some(index) = active.and_then(|a| all.get(a)).and_then(|id| self.index_of(*id)) {
            self.active = Some(index);
        }
        cx.notify();
    }

    /// The threads whose agents are working (closing the project asks first, client-server.md 5.2).
    pub fn working(&self) -> usize {
        self.threads.iter().filter(|t| t.status.is_busy()).count()
    }

    /// The project is closing, not detaching: every agent stops; the threads are kept, saved.
    pub fn stop_all(&self, cx: &mut Context<Self>) {
        for thread in &self.threads {
            if !matches!(thread.status, Status::Saved | Status::Ended(_)) {
                self.request(thread.id, Request::ThreadStop { id: thread.id }, cx);
            }
        }
    }

    pub fn focus_prompt(&self, window: &mut Window, cx: &mut App) {
        let handle = self.prompt.focus_handle(cx);
        window.focus(&handle, cx);
    }

    // MARK: Tabs in the title bar (14.2)

    /// The threads as title bar tabs.
    pub fn tabs(&self) -> Vec<ThreadTab> {
        self.threads
            .iter()
            .enumerate()
            .map(|(i, t)| ThreadTab {
                agent: t.agent.clone(),
                title: t.transcript.title.clone(),
                working: t.status.is_busy(),
                active: self.active == Some(i),
            })
            .collect()
    }

    pub fn activate(&mut self, index: usize, window: &mut Window, cx: &mut Context<Self>) {
        if index < self.threads.len() {
            self.active = Some(index);
            self.menu = None;
            self.focus_prompt(window, cx);
            cx.notify();
        }
    }

    /// Ends a thread: its agent stops and the server forgets it.
    pub fn close_thread(&mut self, index: usize, cx: &mut Context<Self>) {
        let Some(id) = self.threads.get(index).map(|t| t.id) else { return };
        self.request(id, Request::ThreadClose { id }, cx);
        self.remove(index, cx);
    }

    fn remove(&mut self, index: usize, cx: &mut Context<Self>) {
        self.threads.remove(index);
        self.active = match self.active {
            _ if self.threads.is_empty() => None,
            Some(active) if active > index || active == self.threads.len() => Some(active - 1),
            other => other,
        };
        cx.notify();
    }

    /// `+`: the agents to start a thread with.
    pub fn toggle_agents_menu(&mut self, cx: &mut Context<Self>) {
        self.menu = if self.menu.is_some() { None } else { Some(Menu::Agents) };
        cx.notify();
    }

    /// The agents found, once looked for.
    #[cfg(test)]
    pub fn agents(&self) -> Option<&[AgentSpec]> {
        self.agents.as_deref()
    }

    /// Sends `text` as the prompt (as typing it and pressing Enter does).
    #[cfg(test)]
    pub fn send_text(&mut self, text: &str, window: &mut Window, cx: &mut Context<Self>) {
        self.prompt.update(cx, |p, cx| p.set_value(text.to_string(), window, cx));
        self.send(&SendAgentPrompt, window, cx);
    }

    /// ⌘E and ⌘↵ without the keys.
    #[cfg(test)]
    pub fn edit_pending_plan(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.edit_plan(&EditAgentPlan, window, cx);
    }

    #[cfg(test)]
    pub fn completion_labels(&self) -> Vec<String> {
        self.completion.as_ref().map(|c| c.items.iter().map(|i| i.label.clone()).collect()).unwrap_or_default()
    }

    #[cfg(test)]
    pub fn prompt_text(&self, cx: &App) -> String {
        self.prompt.read(cx).value().to_string()
    }

    #[cfg(test)]
    pub fn approve_pending_plan(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.approve_plan(&ApproveAgentPlan, window, cx);
    }

    /// A thread showing `entries`, with no agent (or server) behind it.
    #[cfg(test)]
    pub fn show_entries(&mut self, entries: Vec<Entry>, cx: &mut Context<Self>) {
        let mut thread = Thread::new(self.next_local_id, "Test".into(), self.cwd.clone());
        self.next_local_id -= 1;
        thread.transcript.entries = entries;
        thread.status = Status::Idle;
        self.threads.push(thread);
        self.active = Some(self.threads.len() - 1);
        cx.notify();
    }

    pub fn thread(&self) -> Option<&Thread> {
        self.threads.get(self.active?)
    }

    #[cfg(test)]
    pub fn terminal_preview(&self, id: u64) -> Option<Entity<TerminalView>> {
        self.terminals.get(&id).cloned()
    }

    fn thread_mut(&mut self) -> Option<&mut Thread> {
        self.threads.get_mut(self.active?)
    }

    /// Opens or folds a thought or tool call (entry `i` of the shown thread).
    fn toggle_open(&mut self, i: usize, cx: &mut Context<Self>) {
        if let Some(thread) = self.thread_mut()
            && !thread.open.remove(&i)
        {
            thread.open.insert(i);
        }
        cx.notify();
    }

    // MARK: Threads

    /// Starts a thread with `agent`, on the project's server.
    pub fn new_thread(&mut self, agent: AgentSpec, window: &mut Window, cx: &mut Context<Self>) {
        self.last_agent = Some(agent.name.clone());
        self.menu = None;
        let index = match self.backend.new_thread(self.cwd.clone(), &agent.name).and_then(|id| self.attach(id, window, cx)) {
            Ok(index) => index,
            Err(e) => {
                // It couldn't start: say why, in a thread of its own.
                let mut thread = Thread::new(self.next_local_id, agent.name.clone(), self.cwd.clone());
                self.next_local_id -= 1;
                thread.status = Status::Ended(e);
                self.threads.push(thread);
                self.threads.len() - 1
            }
        };
        self.active = Some(index);
        self.focus_prompt(window, cx);
        cx.notify();
    }

    /// Continue: an ended thread's agent starts again, in the same session when it can load it.
    fn continue_thread(&mut self, index: usize, cx: &mut Context<Self>) {
        let Some(id) = self.threads.get(index).map(|t| t.id) else { return };
        self.request(id, Request::ThreadStart { id }, cx);
    }

    fn index_of(&self, id: u64) -> Option<usize> {
        self.threads.iter().position(|t| t.id == id)
    }

    /// Sends a prompt; `after_turn` holds it until the running turn ends (an edited plan).
    fn send_to(&mut self, index: usize, text: String, after_turn: bool, cx: &mut Context<Self>) {
        let files = self.mentioned_files(&text);
        let id = self.threads[index].id;
        self.request(id, Request::ThreadPrompt { id, text, files, after_turn }, cx);
        self.scroll.scroll_to_bottom();
        cx.notify();
    }

    fn send(&mut self, _: &SendAgentPrompt, window: &mut Window, cx: &mut Context<Self>) {
        let text = self.prompt.read(cx).value().trim().to_string();
        if text.is_empty() {
            return;
        }
        let Some(index) = self.active else {
            // No thread yet: start one with the last (or first) agent, then send.
            let Some(agent) = self.default_agent() else { return };
            self.new_thread(agent, window, cx);
            return self.send(&SendAgentPrompt, window, cx);
        };
        let thread = &self.threads[index];
        if thread.lost {
            return;
        }
        match thread.status {
            Status::Working | Status::Ended(_) => return,
            // A kept thread: the server starts its agent (by name, among the agents found), in
            // its session, and the prompt goes once it's ready.
            Status::Saved if self.agents.is_none() => return,
            Status::Saved | Status::Starting | Status::Idle => {}
        }
        self.prompt.update(cx, |p, cx| p.set_value("", window, cx));
        self.send_to(index, text, false, cx);
    }

    // MARK: Completion (14.2)

    /// Shows, narrows or hides the `@` / `/` list for the text before the cursor.
    fn update_completion(&mut self, cx: &mut Context<Self>) {
        let (text, cursor) = {
            let prompt = self.prompt.read(cx);
            (prompt.value().to_string(), prompt.cursor())
        };
        let previous = self.completion.take();
        let Some((kind, start, query)) = completion_at(&text, cursor) else { return cx.notify() };
        let items: Vec<CompletionItem> = match kind {
            CompletionKind::File => {
                self.load_files(cx);
                crate::quick_open::rank_files(&self.files, query)
                    .into_iter()
                    .take(40)
                    .map(|m| CompletionItem { insert: format!("@{} ", m.path), label: m.path, detail: String::new() })
                    .collect()
            }
            CompletionKind::Command => {
                let query = query.to_ascii_lowercase();
                self.thread()
                    .map(|t| t.transcript.commands.as_slice())
                    .unwrap_or_default()
                    .iter()
                    .filter(|(name, _)| name.to_ascii_lowercase().contains(&query))
                    .map(|(name, description)| CompletionItem { label: format!("/{name}"), detail: description.clone(), insert: format!("/{name} ") })
                    .collect()
            }
        };
        if !items.is_empty() {
            let selected = previous.filter(|p| p.kind == kind && p.start == start).map_or(0, |p| p.selected.min(items.len() - 1));
            self.completion = Some(Completion { kind, start, items, selected });
        }
        cx.notify();
    }

    /// Lists the project's files for `@`, once (again after a minute).
    fn load_files(&mut self, cx: &mut Context<Self>) {
        if self._files.is_some() {
            return;
        }
        // The repository the folder is in (Source Control's, which follows it too), else the
        // folder's own files.
        let repo = self.project.upgrade().and_then(|p| p.read(cx).repo.clone()).filter(|r| self.cwd.starts_with(r.root()));
        let (base, task): (PathBuf, Task<Vec<String>>) = match repo {
            Some(repo) => {
                let files = repo.files();
                (repo.root().to_path_buf(), cx.background_spawn(async move {
                    files.await.map(|entries| entries.into_iter().filter(|e| !e.ignored && !e.is_dir).map(|e| e.path).collect()).unwrap_or_default()
                }))
            }
            None => (self.cwd.clone(), self.backend.at(self.cwd.clone()).walk(20_000)),
        };
        self._files = Some(cx.spawn(async move |this, cx| {
            let files = task.await;
            this.update(cx, |this, cx| {
                this.files = files;
                this.files_base = base;
                this.update_completion(cx);
            })
            .ok();
            cx.background_executor().timer(std::time::Duration::from_secs(60)).await;
            this.update(cx, |this, _| this._files = None).ok();
        }));
    }

    /// Takes an item: it replaces what was typed from the `@` or `/`.
    fn take_completion(&mut self, index: usize, window: &mut Window, cx: &mut Context<Self>) {
        let Some(completion) = self.completion.take() else { return };
        let Some(item) = completion.items.get(index) else { return };
        let (text, cursor) = {
            let prompt = self.prompt.read(cx);
            (prompt.value().to_string(), prompt.cursor())
        };
        let (text, cursor) = take(&text, completion.start, cursor, &item.insert);
        self.prompt.update(cx, |p, cx| {
            p.set_value(text, window, cx);
            p.set_selected_range(cursor..cursor, cx);
        });
        self.completion = None;
        cx.notify();
    }

    fn completion_next(&mut self, _: &CompletionNext, _: &mut Window, cx: &mut Context<Self>) {
        if let Some(c) = &mut self.completion {
            c.selected = (c.selected + 1) % c.items.len();
            cx.notify();
        }
    }

    fn completion_previous(&mut self, _: &CompletionPrevious, _: &mut Window, cx: &mut Context<Self>) {
        if let Some(c) = &mut self.completion {
            c.selected = (c.selected + c.items.len() - 1) % c.items.len();
            cx.notify();
        }
    }

    fn accept_completion(&mut self, _: &AcceptCompletion, window: &mut Window, cx: &mut Context<Self>) {
        let selected = self.completion.as_ref().map_or(0, |c| c.selected);
        self.take_completion(selected, window, cx);
    }

    fn dismiss_completion(&mut self, _: &DismissCompletion, _: &mut Window, cx: &mut Context<Self>) {
        self.completion = None;
        cx.notify();
    }

    /// The files a prompt mentions (`@path`), as paths on the project's machine.
    fn mentioned_files(&self, text: &str) -> Vec<PathBuf> {
        mentions(text)
            .into_iter()
            .filter_map(|m| {
                if self.files.iter().any(|f| f == m) {
                    return Some(self.files_base.join(m));
                }
                let path = if Path::new(m).is_absolute() { PathBuf::from(m) } else { self.cwd.join(m) };
                self.backend.is_file(&path).then_some(path)
            })
            .collect()
    }

    fn default_agent(&self) -> Option<AgentSpec> {
        let agents = self.agents.as_ref()?;
        self.last_agent.as_ref().and_then(|name| agents.iter().find(|a| &a.name == name)).or_else(|| agents.first()).cloned()
    }

    fn new_thread_action(&mut self, _: &NewAgentThread, window: &mut Window, cx: &mut Context<Self>) {
        match self.default_agent() {
            Some(agent) => self.new_thread(agent, window, cx),
            None => {
                self.menu = Some(Menu::Agents);
                cx.notify();
            }
        }
    }

    fn cancel(&mut self, _: &CancelAgentTurn, _: &mut Window, cx: &mut Context<Self>) {
        if let Some(thread) = self.thread()
            && thread.status == Status::Working
        {
            self.request(thread.id, Request::ThreadCancel { id: thread.id }, cx);
        }
        self.menu = None;
        cx.notify();
    }

    fn set_mode(&mut self, mode: String, cx: &mut Context<Self>) {
        if let Some(id) = self.thread().map(|t| t.id) {
            self.request(id, Request::ThreadSetMode { id, mode }, cx);
        }
        cx.notify();
    }

    // MARK: Permissions and plans (14.3)

    /// The thread's open plan request: its entry index.
    fn pending_plan(&self) -> Option<usize> {
        let thread = self.thread()?;
        thread.transcript.entries.iter().rposition(|e| matches!(e, Entry::Permission(p) if p.plan.is_some() && p.pending))
    }

    /// Answers a permission request; the server's change marks it answered (here and in every
    /// other window).
    fn answer(&mut self, entry: usize, option: usize, cx: &mut Context<Self>) {
        let Some(thread) = self.thread() else { return };
        let Some(Entry::Permission(permission)) = thread.transcript.entries.get(entry) else { return };
        if permission.pending {
            self.request(thread.id, Request::ThreadAnswer { id: thread.id, request: permission.request, option }, cx);
        }
    }

    fn option_of(&self, entry: usize, kinds: &[PermissionOptionKind]) -> Option<usize> {
        let Entry::Permission(permission) = self.thread()?.transcript.entries.get(entry)? else { return None };
        kinds.iter().find_map(|kind| permission.options.iter().position(|o| &o.kind == kind))
    }

    /// ⌘E: opens the plan in an editor pane beside the focused one.
    fn edit_plan(&mut self, _: &EditAgentPlan, window: &mut Window, cx: &mut Context<Self>) {
        let Some(entry) = self.pending_plan() else { return };
        let thread_id = self.thread().map(|t| t.id).unwrap_or_default();
        let plan = match self.thread().and_then(|t| t.transcript.entries.get(entry)) {
            Some(Entry::Permission(Permission { plan: Some(plan), .. })) => plan.clone(),
            _ => return,
        };
        let path = match (&plan.agent_file, &plan.scry_file) {
            (Some(file), _) | (None, Some(file)) => file.clone(),
            (None, None) => {
                let file = PathBuf::from(format!("/tmp/scry-plan-{}-{thread_id}.md", std::process::id()));
                let written = self.backend.write_atomic(&file, &plan.text);
                let Some(Entry::Permission(Permission { plan: Some(stored), .. })) = self.thread_mut().and_then(|t| t.transcript.entries.get_mut(entry)) else { return };
                if let Err(e) = written {
                    stored.text.push_str(&format!("\n\n(Couldn't write the plan for editing: {e})"));
                    return cx.notify();
                }
                stored.scry_file = Some(file.clone());
                file
            }
        };
        let path = path.to_string_lossy().into_owned();
        self.project.update(cx, |project, cx| project.open_beside(path, window, cx)).ok();
    }

    /// ⌘↵: approves the plan, saving its edits first.
    fn approve_plan(&mut self, _: &ApproveAgentPlan, _: &mut Window, cx: &mut Context<Self>) {
        let Some(entry) = self.pending_plan() else { return };
        let Some(option) = self.option_of(entry, &[PermissionOptionKind::AllowOnce, PermissionOptionKind::AllowAlways]) else { return };
        self.approve(entry, option, cx);
    }

    fn approve(&mut self, entry: usize, option: usize, cx: &mut Context<Self>) {
        let plan = match self.thread().and_then(|t| t.transcript.entries.get(entry)) {
            Some(Entry::Permission(Permission { plan: Some(plan), .. })) => Some(plan.clone()),
            _ => None,
        };
        let mut follow_up = None;
        if let Some(plan) = plan {
            let file = plan.agent_file.clone().or(plan.scry_file.clone());
            if let Some(file) = &file {
                self.project.update(cx, |project, cx| project.save_file_at(file, cx)).ok();
            }
            // A plan the agent won't read back: the edited one goes after its turn.
            if plan.agent_file.is_none()
                && let Some(file) = plan.scry_file
                && let Ok(edited) = self.backend.read_text(&file)
                && edited.trim() != plan.text.trim()
            {
                follow_up = Some(format!("I edited your plan. Follow this version of it:\n\n{edited}"));
            }
        }
        self.answer(entry, option, cx);
        if let (Some(text), Some(index)) = (follow_up, self.active) {
            self.send_to(index, text, true, cx);
        }
    }
}

/// What's being completed at `cursor`: a word starting with `@` (a file), or `/` starting the
/// prompt (a command); where it starts, and the query after the sign.
pub fn completion_at(text: &str, cursor: usize) -> Option<(CompletionKind, usize, &str)> {
    let before = text.get(..cursor)?;
    let start = before.char_indices().rev().find(|(_, c)| c.is_whitespace()).map_or(0, |(i, c)| i + c.len_utf8());
    let word = &before[start..];
    if let Some(query) = word.strip_prefix('@') {
        return Some((CompletionKind::File, start, query));
    }
    if start == 0
        && let Some(query) = word.strip_prefix('/')
    {
        return Some((CompletionKind::Command, 0, query));
    }
    None
}

/// The `@path` words of a prompt.
pub fn mentions(text: &str) -> Vec<&str> {
    text.split_whitespace().filter_map(|w| w.strip_prefix('@')).map(|w| w.trim_end_matches([',', '.', ';', ':', ')'])).filter(|w| !w.is_empty()).collect()
}

/// `text` with `start..cursor` replaced by `insert`, and the cursor after it.
pub fn take(text: &str, start: usize, cursor: usize, insert: &str) -> (String, usize) {
    let mut out = String::with_capacity(text.len() + insert.len());
    out.push_str(&text[..start]);
    out.push_str(insert);
    let at = out.len();
    out.push_str(&text[cursor..]);
    (out, at)
}

// MARK: Drawing

impl Focusable for AgentPanel {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

impl Render for AgentPanel {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.global::<Theme>().clone();
        self.make_previews(cx);
        div()
            .id("agent-panel")
            .key_context("AgentPanel")
            .track_focus(&self.focus_handle)
            .on_action(cx.listener(Self::send))
            .on_action(cx.listener(Self::new_thread_action))
            .on_action(cx.listener(Self::cancel))
            .on_action(cx.listener(Self::edit_plan))
            .on_action(cx.listener(Self::approve_plan))
            .on_action(cx.listener(Self::completion_next))
            .on_action(cx.listener(Self::completion_previous))
            .on_action(cx.listener(Self::accept_completion))
            .on_action(cx.listener(Self::dismiss_completion))
            .relative()
            .flex()
            .flex_col()
            .size_full()
            .min_h_0()
            .text_size(px(13.))
            .text_color(theme.foreground)
            // Lets the thread's text be selected with the mouse (GPUI Kit's `Root` would mount
            // this; Scry doesn't use it).
            .child(gpui_kit::base::TextSelectionLayer)
            .child(match self.active {
                Some(index) => self.render_thread(index, &theme, cx).into_any_element(),
                None => self.render_start(&theme, cx).into_any_element(),
            })
            .child(self.render_prompt(&theme, cx))
            .when_some(self.menu, |d, menu| d.child(self.render_menu(menu, &theme, cx)))
    }
}

impl AgentPanel {
    fn render_menu(&self, menu: Menu, theme: &Theme, cx: &mut Context<Self>) -> impl IntoElement {
        let row = |id: (&'static str, usize), cx: &mut Context<Self>| {
            let _ = cx;
            div().id(id).flex().items_center().gap_2().h(px(28.)).px_2().rounded(px(8.)).cursor_pointer().hover(|s| s.bg(theme.list_hover_bg))
        };
        let mut list = div()
            .id("agent-menu")
            .occlude()
            .absolute()
            .top(px(6.))
            .right(px(6.))
            .w(px(240.))
            .max_h(px(360.))
            .overflow_y_scroll()
            .p(px(6.))
            .rounded(px(crate::card_tabs::POPOVER_RADIUS))
            .border_1()
            .border_color(theme.card_border)
            .bg(theme.card_bg)
            .shadow_lg()
            .on_mouse_down_out(cx.listener(|this, _, _, cx| {
                this.menu = None;
                cx.notify();
            }));
        match menu {
            Menu::Agents => {
                list = list.child(div().px_2().pb_1().text_size(px(11.)).text_color(theme.description).child("New thread with"));
                match &self.agents {
                    None => list = list.child(div().px_2().text_color(theme.description).child("Looking for agents…")),
                    Some(agents) if agents.is_empty() => list = list.child(no_agents(theme)),
                    Some(agents) => {
                        for (i, agent) in agents.iter().enumerate() {
                            let spec = agent.clone();
                            list = list.child(
                                row(("agent-option", i), cx)
                                    .child(agent_logo(&agent.name, 14., theme))
                                    .child(agent.name.clone())
                                    .on_click(cx.listener(move |this, _, window, cx| this.new_thread(spec.clone(), window, cx))),
                            );
                        }
                    }
                }
            }
        }
        list
    }

    /// No thread yet: the agents to start one with.
    fn render_start(&self, theme: &Theme, cx: &mut Context<Self>) -> impl IntoElement {
        let mut body = div().id("agent-start").flex().flex_col().flex_1().min_h_0().overflow_y_scroll().gap_1().p_3();
        body = body.child(
            div()
                .flex()
                .flex_col()
                .gap_0p5()
                .pb_2()
                .text_color(theme.description)
                .child("Start a thread with an agent. It works in:")
                .child(div().font_family(cx.global::<Settings>().fonts.code.clone()).text_size(px(12.)).text_color(theme.foreground).truncate().child(crate::project::tilde(&self.cwd))),
        );
        match &self.agents {
            None => body = body.child(div().text_color(theme.description).child("Looking for agents…")),
            Some(agents) if agents.is_empty() => body = body.child(no_agents(theme)),
            Some(agents) => {
                for (i, agent) in agents.iter().enumerate() {
                    let spec = agent.clone();
                    body = body.child(
                        div()
                            .id(("agent-start", i))
                            .flex()
                            .items_center()
                            .gap_2()
                            .h(px(34.))
                            .px_2()
                            .rounded(px(10.))
                            .border_1()
                            .border_color(theme.card_border)
                            .cursor_pointer()
                            .hover(|s| s.bg(theme.list_hover_bg))
                            .child(agent_logo(&agent.name, 14., theme))
                            .child(div().flex_1().child(agent.name.clone()))
                            .child(div().text_size(px(11.)).text_color(theme.description).truncate().max_w(px(160.)).child(command_line(agent)))
                            .on_click(cx.listener(move |this, _, window, cx| this.new_thread(spec.clone(), window, cx))),
                    );
                }
            }
        }
        body
    }

    fn render_thread(&self, index: usize, theme: &Theme, cx: &mut Context<Self>) -> impl IntoElement {
        let thread = &self.threads[index];
        let style = crate::markdown_preview::markdown_style(cx);
        let code_font = cx.global::<Settings>().fonts.code.clone();
        let mut body = div()
            .id(("agent-thread", thread.id as usize))
            .key_context("AgentThread")
            .track_focus(&self.thread_focus)
            .on_mouse_down(
                gpui::MouseButton::Left,
                cx.listener(|this, _, window, cx| {
                    if !this.thread_focus.contains_focused(window, cx) {
                        window.focus(&this.thread_focus, cx);
                    }
                }),
            )
            .on_action(cx.listener(Self::copy_selection))
            .flex()
            .flex_col()
            .flex_1()
            .min_h_0()
            .overflow_y_scroll()
            .track_scroll(&self.scroll)
            .gap_2()
            .p_3();
        for (i, entry) in thread.transcript.entries.iter().enumerate() {
            body = body.child(match entry {
                Entry::User(text) => {
                    let group = SharedString::from(format!("user-{}-{i}", thread.id));
                    div()
                        .group(group.clone())
                        .flex()
                        .items_end()
                        .justify_end()
                        .gap_1()
                        .child(copy_button(entry_id("user-copy", thread.id, i, 0), text.clone(), Some(group), theme))
                        .child(
                            div()
                                .max_w(px(320.))
                                .min_w_0()
                                .px_3()
                                .py_1p5()
                                .rounded(px(12.))
                                .bg(theme.list_hover_bg)
                                .child(TextView::markdown(entry_id("user", thread.id, i, 0), SharedString::from(text.clone())).style(style.clone()).selectable(true)),
                        )
                        .into_any_element()
                }
                Entry::Agent(text) => self.render_reply(thread.id, i, text, &style, theme, cx),
                Entry::Thought(text) => self.render_thought(thread.id, i, text, thread.open.contains(&i), &style, theme, cx),
                Entry::Tool(tool) => self.render_tool(thread.id, i, tool, thread.open.contains(&i), &thread.cwd, &code_font, theme, cx),
                Entry::Plan(entries) => render_plan(entries, theme),
                Entry::Permission(permission) => self.render_permission(thread.id, i, permission, &style, theme, cx),
                Entry::Notice(text) => div().text_size(px(12.)).text_color(theme.git_deleted).child(text.clone()).into_any_element(),
            });
        }
        match &thread.status {
            Status::Starting => body = body.child(div().text_color(theme.description).child(format!("Starting {}…", thread.agent))),
            // What Claude Code shows while it works.
            Status::Working => {
                body = body.child(
                    div()
                        .flex()
                        .items_center()
                        .gap_1p5()
                        .text_size(px(12.))
                        .text_color(theme.description)
                        .child(icon(icons::LOADING, 12.).text_color(theme.focus_border))
                        .child("Working…")
                        .child(div().text_size(px(11.)).opacity(0.7).child("esc to interrupt")),
                )
            }
            Status::Ended(why) => {
                body = body.child(
                    div()
                        .flex()
                        .flex_col()
                        .gap_1()
                        .p_2()
                        .rounded(px(8.))
                        .bg(theme.input_bg)
                        .text_size(px(12.))
                        .child(div().text_color(theme.git_deleted).child(format!("{} ended", thread.agent)))
                        .child(div().font_family(code_font.clone()).text_color(theme.description).child(why.clone()))
                        .child(
                            div().flex().child(
                                pill_button(("agent-continue", thread.id as usize), "Continue", None, true, theme)
                                    .on_click(cx.listener(move |this, _, _, cx| this.continue_thread(index, cx))),
                            ),
                        ),
                )
            }
            Status::Saved => {
                let note = if thread.load_session {
                    format!("{} picks this conversation up again when you send a message.", thread.agent)
                } else {
                    format!("{} starts a new session when you send a message (it can't reload this one).", thread.agent)
                };
                body = body.child(div().text_size(px(12.)).text_color(theme.description).child(note))
            }
            Status::Idle => {}
        }
        // Its server's connection dropped: what it had stays until it's attached again (6A.3).
        if thread.lost {
            body = body.child(div().text_size(px(12.)).italic().text_color(theme.description).child("Reconnecting…"));
        }
        body
    }

    /// ⌘C in a thread: the text selected in it (across replies, messages and tool output).
    fn copy_selection(&mut self, _: &CopyAgentSelection, window: &mut Window, cx: &mut Context<Self>) {
        let text = gpui_kit::base::TextSelection::selected_text(window, cx);
        if !text.trim().is_empty() {
            cx.write_to_clipboard(ClipboardItem::new_string(text));
        }
    }

    /// A reply: its markdown, with each fenced code block drawn on its own so a long one folds
    /// (and copies) by itself; a copy button for the whole reply on hover.
    #[allow(clippy::too_many_arguments)]
    fn render_reply(&self, thread: u64, i: usize, text: &str, style: &TextViewStyle, theme: &Theme, cx: &mut Context<Self>) -> AnyElement {
        let group = SharedString::from(format!("reply-{thread}-{i}"));
        let mut column = div().flex().flex_col().gap_2().min_w_0();
        for (k, segment) in split_fences(text).into_iter().enumerate() {
            column = column.child(match segment {
                Segment::Markdown(md) => {
                    TextView::markdown(entry_id("agent-reply", thread, i, k), SharedString::from(md)).style(style.clone()).selectable(true).into_any_element()
                }
                Segment::Code { lang, code } => self.render_code_block(thread, i, k, &lang, &code, style, theme, cx),
            });
        }
        div()
            .group(group.clone())
            .debug_selector(move || format!("agent-reply-{i}"))
            .flex()
            .flex_col()
            .min_w_0()
            .child(column)
            .child(div().flex().justify_end().h(px(18.)).child(copy_button(entry_id("reply-copy", thread, i, 0), text.to_string(), Some(group), theme)))
            .into_any_element()
    }

    /// A fenced code block in a reply: GPUI Kit's own block, with its language, size, a fold
    /// toggle (past [`CODE_FOLD_LINES`] lines) and a copy button in its corner.
    #[allow(clippy::too_many_arguments)]
    fn render_code_block(&self, thread: u64, i: usize, k: usize, lang: &str, code: &str, style: &TextViewStyle, theme: &Theme, cx: &mut Context<Self>) -> AnyElement {
        let lines = code.lines().count();
        let long = lines > CODE_FOLD_LINES;
        let open = !long || self.expanded_code.contains(&(thread, i, k));
        let shown = if open { code.to_string() } else { code.lines().take(CODE_FOLD_LINES).collect::<Vec<_>>().join("\n") };
        let fence = fence_for(&shown);

        // The block's corner (drawn by the kit, so it can't take a listener): the panel by handle.
        let panel = cx.entity().downgrade();
        let (muted, hover_bg) = (theme.description, theme.button_hover_bg);
        let (label, code_text) = (if lang.is_empty() { "code".to_string() } else { lang.to_string() }, code.to_string());
        let size = format!("{lines} line{}", if lines == 1 { "" } else { "s" });
        let actions = move |_: &gpui_kit::base::text::CodeBlock, _: &mut Window, _: &mut App| {
            let panel = panel.clone();
            let code_text = code_text.clone();
            div()
                .flex()
                .items_center()
                .gap_1()
                .text_size(px(11.))
                .text_color(muted)
                .child(label.clone())
                .child(div().opacity(0.7).child(size.clone()))
                .when(long, |d| {
                    d.child(
                        div()
                            .id(entry_id("code-fold", thread, i, k))
                            .flex()
                            .items_center()
                            .justify_center()
                            .size(px(18.))
                            .rounded(px(4.))
                            .cursor_pointer()
                            .hover(move |s| s.bg(hover_bg))
                            .child(icon(if open { icons::CHEVRON_DOWN } else { icons::CHEVRON_RIGHT }, 12.).text_color(muted))
                            .on_click(move |_, _, cx| {
                                cx.stop_propagation();
                                panel.update(cx, |this, cx| this.toggle_code(thread, i, k, cx)).ok();
                            }),
                    )
                })
                .child(
                    div()
                        .id(entry_id("code-copy", thread, i, k))
                        .flex()
                        .items_center()
                        .justify_center()
                        .size(px(18.))
                        .rounded(px(4.))
                        .cursor_pointer()
                        .hover(move |s| s.bg(hover_bg))
                        .child(icon(icons::COPY, 12.).text_color(muted))
                        .on_click(move |_, _, cx| {
                            cx.stop_propagation();
                            cx.write_to_clipboard(ClipboardItem::new_string(code_text.clone()));
                        }),
                )
        };
        let block = TextView::markdown(entry_id("code-body", thread, i, k), SharedString::from(format!("{fence}{lang}\n{shown}\n{fence}")))
            .style(style.clone())
            .selectable(true)
            .code_block_actions(actions);
        div()
            .flex()
            .flex_col()
            .gap_0p5()
            .min_w_0()
            .child(block)
            .when(long && !open, |d| {
                d.child(
                    div()
                        .id(entry_id("code-more", thread, i, k))
                        .text_size(px(11.))
                        .text_color(theme.description)
                        .cursor_pointer()
                        .hover(|s| s.text_color(theme.foreground))
                        .child(format!("… +{} lines (click to expand)", lines - CODE_FOLD_LINES))
                        .on_click(cx.listener(move |this, _, _, cx| this.toggle_code(thread, i, k, cx))),
                )
            })
            .into_any_element()
    }

    /// Opens or folds a long code block in a reply.
    fn toggle_code(&mut self, thread: u64, i: usize, k: usize, cx: &mut Context<Self>) {
        if !self.expanded_code.remove(&(thread, i, k)) {
            self.expanded_code.insert((thread, i, k));
        }
        cx.notify();
    }

    #[allow(clippy::too_many_arguments)]
    fn render_thought(&self, thread: u64, i: usize, text: &str, open: bool, style: &TextViewStyle, theme: &Theme, cx: &mut Context<Self>) -> AnyElement {
        div()
            .flex()
            .flex_col()
            .gap_1()
            .text_size(px(12.))
            .text_color(theme.description)
            .child(
                div()
                    .id(("thought", i))
                    .flex()
                    .items_center()
                    .gap_1()
                    .cursor_pointer()
                    .child(icon(if open { icons::CHEVRON_DOWN } else { icons::CHEVRON_RIGHT }, 12.).text_color(theme.description))
                    .child(div().italic().child("✻ Thinking"))
                    .on_click(cx.listener(move |this, _, _, cx| this.toggle_open(i, cx))),
            )
            .when(open, |d| {
                d.child(
                    div()
                        .ml(px(5.))
                        .pl_3()
                        .border_l_1()
                        .border_color(theme.card_border)
                        .text_color(theme.description)
                        .child(TextView::markdown(entry_id("thought-text", thread, i, 0), SharedString::from(text.to_string())).style(style.clone()).selectable(true)),
                )
            })
            .into_any_element()
    }

    /// A tool call the way Claude Code prints one: `● Bash(git status)`, and under it `⎿` and the
    /// output, folded to a few lines until clicked. Edits show their diff the same way.
    #[allow(clippy::too_many_arguments)]
    /// A preview for each terminal the shown thread's commands run in, made once (spec 14.2).
    fn make_previews(&mut self, cx: &mut Context<Self>) {
        let Some(thread) = self.active.and_then(|i| self.threads.get(i)) else { return };
        let ids: Vec<u64> = thread
            .transcript
            .entries
            .iter()
            .filter_map(|e| if let Entry::Tool(tool) = e { Some(tool.terminals.iter().copied()) } else { None })
            .flatten()
            .filter(|id| !self.terminals.contains_key(id))
            .collect();
        for id in ids {
            let backend = self.backend.clone();
            self.terminals.insert(id, cx.new(|cx| TerminalView::agent(backend, id, true, cx)));
        }
    }

    fn render_tool(&self, thread: u64, i: usize, tool: &Tool, open: bool, cwd: &Path, code_font: &SharedString, theme: &Theme, cx: &mut Context<Self>) -> AnyElement {
        let dot: Hsla = match tool.status {
            ToolCallStatus::Completed => theme.git_added.into(),
            ToolCallStatus::Failed => theme.git_deleted.into(),
            _ => theme.description.into(),
        };
        let running = matches!(tool.status, ToolCallStatus::InProgress | ToolCallStatus::Pending);
        let (name, arg) = tool_summary(tool, cwd);
        let group = SharedString::from(format!("tool-{thread}-{i}"));
        let toggle = move |this: &mut Self, cx: &mut Context<Self>| this.toggle_open(i, cx);

        let output_lines = tool.text.lines().count();
        let diff_lines: usize = tool.diffs.iter().map(|(_, old, new)| diff_lines(old.as_deref(), new).len()).sum();
        let foldable = output_lines > TOOL_FOLD_LINES || diff_lines > DIFF_FOLD_LINES;
        let header = div()
            .id(entry_id("tool-head", thread, i, 0))
            .flex()
            .items_center()
            .gap_1p5()
            .min_h(px(20.))
            .when(foldable, |d| d.cursor_pointer())
            .child(
                div().flex_none().w(px(12.)).flex().justify_center().child(if running {
                    icon(icons::LOADING, 11.).text_color(theme.description).into_any_element()
                } else {
                    icon(icons::CIRCLE_FILLED, 9.).text_color(dot).into_any_element()
                }),
            )
            .child(
                div()
                    .flex()
                    .flex_1()
                    .min_w_0()
                    .items_baseline()
                    .child(div().flex_none().font_weight(FontWeight::SEMIBOLD).child(name))
                    .when(!arg.is_empty(), |d| {
                        d.child(div().min_w_0().truncate().font_family(code_font.clone()).text_size(px(12.)).text_color(theme.description).child(format!("({arg})")))
                    }),
            )
            .child(copy_button(entry_id("tool-copy", thread, i, 0), if tool.text.is_empty() { arg.clone() } else { tool.text.clone() }, Some(group.clone()), theme))
            .on_click(cx.listener(move |this, _, _, cx| toggle(this, cx)));

        let mut result = div().flex().flex_col().gap_1().min_w_0();
        if !tool.diffs.is_empty() {
            let mut budget = if open { usize::MAX } else { DIFF_FOLD_LINES };
            for (path, old, new) in &tool.diffs {
                let (element, used) = render_diff(path, old.as_deref(), new, budget, code_font, theme);
                result = result.child(element);
                budget = budget.saturating_sub(used);
            }
        }
        // A command running in a terminal: its last lines, live, and Open in Pane (spec 14.2).
        for (k, &id) in tool.terminals.iter().enumerate() {
            let Some(preview) = self.terminals.get(&id) else { continue };
            let open_pane = div()
                .id(entry_id("tool-terminal", thread, i, k))
                .flex()
                .flex_none()
                .items_center()
                .gap_1()
                .text_size(px(11.))
                .text_color(theme.description)
                .cursor_pointer()
                .hover(|s| s.text_color(theme.foreground))
                .child(icon(icons::TERMINAL, 12.))
                .child("Open in Pane")
                .on_click(cx.listener(move |this, _, window, cx| {
                    this.project.update(cx, |project, cx| project.open_agent_terminal(id, window, cx)).ok();
                }));
            result = result.child(div().flex().flex_col().gap_1().min_w_0().child(preview.clone()).child(open_pane));
        }
        if !tool.text.is_empty() {
            let text: String = if open {
                tool.text.chars().take(TOOL_MAX_CHARS).collect()
            } else {
                tool.text.lines().take(TOOL_FOLD_LINES).collect::<Vec<_>>().join("\n")
            };
            result = result.child(
                div()
                    .font_family(code_font.clone())
                    .text_size(px(11.))
                    .text_color(theme.description)
                    .child(TextView::markdown(entry_id("tool-out", thread, i, 0), SharedString::from(plain_markdown(&text))).selectable(true)),
            );
        }
        if foldable {
            let hidden = if open { 0 } else { output_lines.saturating_sub(TOOL_FOLD_LINES) + diff_lines.saturating_sub(DIFF_FOLD_LINES) };
            result = result.child(
                div()
                    .id(entry_id("tool-more", thread, i, 0))
                    .text_size(px(11.))
                    .text_color(theme.description)
                    .cursor_pointer()
                    .hover(|s| s.text_color(theme.foreground))
                    .child(if open { "(click to collapse)".to_string() } else { format!("… +{hidden} lines (click to expand)") })
                    .on_click(cx.listener(move |this, _, _, cx| toggle(this, cx))),
            );
        }
        let has_result = !tool.text.is_empty() || !tool.diffs.is_empty() || !tool.terminals.is_empty();

        div()
            .group(group)
            .flex()
            .flex_col()
            .text_size(px(13.))
            .child(header)
            .when(has_result, |d| {
                d.child(
                    div()
                        .flex()
                        .min_w_0()
                        .child(div().flex_none().w(px(24.)).pl(px(4.)).font_family(code_font.clone()).text_size(px(12.)).text_color(theme.description).child("⎿"))
                        .child(div().flex_1().min_w_0().child(result)),
                )
            })
            .into_any_element()
    }

    fn render_permission(&self, thread: u64, i: usize, permission: &Permission, style: &TextViewStyle, theme: &Theme, cx: &mut Context<Self>) -> AnyElement {
        let waiting = permission.pending;
        let mut card = div().flex().flex_col().gap_2().p_2().rounded(px(10.)).border_1().border_color(if waiting { theme.focus_border } else { theme.card_border });
        match &permission.plan {
            Some(plan) => {
                card = card
                    .child(div().flex().items_center().gap_1p5().font_weight(FontWeight::MEDIUM).child(icon(icons::BOOK, 14.).text_color(theme.description)).child("Plan"))
                    .child(TextView::markdown(entry_id("agent-plan", thread, i, 0), SharedString::from(plan.text.clone())).style(style.clone()).selectable(true));
                if waiting {
                    let approve = self.option_of(i, &[PermissionOptionKind::AllowOnce, PermissionOptionKind::AllowAlways]);
                    let keep = self.option_of(i, &[PermissionOptionKind::RejectOnce, PermissionOptionKind::RejectAlways]);
                    let mut buttons = div().flex().flex_wrap().gap_1();
                    if let Some(option) = approve {
                        buttons = buttons.child(pill_button(("plan-approve", i), "Approve", Some("⌘↵"), true, theme).on_click(cx.listener(move |this, _, _, cx| this.approve(i, option, cx))));
                    }
                    buttons = buttons.child(pill_button(("plan-edit", i), "Edit plan", Some("⌘E"), false, theme).on_click(cx.listener(|this, _, window, cx| this.edit_plan(&EditAgentPlan, window, cx))));
                    if let Some(option) = keep {
                        buttons = buttons.child(pill_button(("plan-keep", i), "Keep planning", None, false, theme).on_click(cx.listener(move |this, _, _, cx| this.answer(i, option, cx))));
                    }
                    card = card.child(buttons);
                }
            }
            None => {
                card = card.child(div().flex().items_center().gap_1p5().child(icon(icons::TOOLS, 14.).text_color(theme.description)).child(permission.title.clone()));
                if waiting {
                    let mut buttons = div().flex().flex_wrap().gap_1();
                    for (o, option) in permission.options.iter().enumerate() {
                        let primary = matches!(option.kind, PermissionOptionKind::AllowOnce);
                        buttons = buttons.child(pill_button(("permission", i * 16 + o), option.name.clone(), None, primary, theme).on_click(cx.listener(move |this, _, _, cx| this.answer(i, o, cx))));
                    }
                    card = card.child(buttons);
                }
            }
        }
        if let Some(chosen) = &permission.chosen {
            card = card.child(div().text_size(px(11.)).text_color(theme.description).child(chosen.clone()));
        }
        card.into_any_element()
    }

    fn render_prompt(&self, theme: &Theme, cx: &mut Context<Self>) -> impl IntoElement {
        let working = self.thread().is_some_and(|t| t.status == Status::Working);
        let modes = self.thread().and_then(|t| t.transcript.modes.clone());
        div()
            .relative()
            .when_some(self.completion.as_ref(), |d, completion| d.child(self.render_completion(completion, theme, cx)))
            .flex()
            .flex_col()
            .flex_none()
            .gap_1()
            .p_2()
            .border_t_1()
            .border_color(theme.card_border)
            .child(
                div()
                    .key_context(if self.completion.is_some() { "AgentCompleting" } else { "AgentPrompt" })
                    .flex()
                    .items_end()
                    .gap_1()
                    .min_h(px(34.))
                    .py(px(3.))
                    .pl_3()
                    .pr_1()
                    .rounded(px(10.))
                    .bg(theme.input_bg)
                    .border_1()
                    .border_color(theme.input_border)
                    .child(div().flex_1().min_w_0().py(px(4.)).child(Textarea::new(&self.prompt)))
                    .child(
                        div()
                            .id("agent-send")
                            .flex()
                            .flex_none()
                            .items_center()
                            .justify_center()
                            .size(px(26.))
                            .rounded_full()
                            .cursor_pointer()
                            .hover(|s| s.bg(theme.button_hover_bg))
                            .child(icon(if working { icons::STOP } else { icons::SEND }, 14.).text_color(theme.description))
                            .on_click(cx.listener(move |this, _, window, cx| {
                                if working {
                                    this.cancel(&CancelAgentTurn, window, cx)
                                } else {
                                    this.send(&SendAgentPrompt, window, cx)
                                }
                            })),
                    ),
            )
            .when_some(modes.filter(|m| m.available_modes.len() > 1), |d, modes| {
                let mut row = div().flex().flex_wrap().gap_1().text_size(px(11.));
                for (i, mode) in modes.available_modes.iter().enumerate() {
                    let id = mode.id.0.to_string();
                    let current = mode.id == modes.current_mode_id;
                    row = row.child(
                        div()
                            .id(("agent-mode", i))
                            .px_2()
                            .h(px(20.))
                            .flex()
                            .items_center()
                            .rounded_full()
                            .cursor_pointer()
                            .text_color(if current { theme.foreground } else { theme.description })
                            .when(current, |d| d.bg(theme.list_active_bg))
                            .hover(|s| s.bg(theme.list_hover_bg))
                            .child(mode.name.clone())
                            .on_click(cx.listener(move |this, _, _, cx| this.set_mode(id.clone(), cx))),
                    );
                }
                d.child(row)
            })
    }
}

impl AgentPanel {
    /// The `@` / `/` list, above the prompt box.
    fn render_completion(&self, completion: &Completion, theme: &Theme, cx: &mut Context<Self>) -> impl IntoElement {
        let code_font = cx.global::<Settings>().fonts.code.clone();
        let mut list = div()
            .id("agent-completion")
            .occlude()
            .absolute()
            .bottom_full()
            .left(px(8.))
            .right(px(8.))
            .mb(px(-4.))
            .max_h(px(260.))
            .overflow_y_scroll()
            .p(px(4.))
            .rounded(px(12.))
            .border_1()
            .border_color(theme.card_border)
            .bg(theme.card_bg)
            .shadow_lg()
            .text_size(px(12.));
        for (i, item) in completion.items.iter().enumerate() {
            let glyph = match completion.kind {
                CompletionKind::File => icons::GO_TO_FILE,
                CompletionKind::Command => icons::TOOLS,
            };
            list = list.child(
                div()
                    .id(("completion", i))
                    .flex()
                    .items_center()
                    .gap_1p5()
                    .h(px(24.))
                    .px_2()
                    .rounded(px(8.))
                    .cursor_pointer()
                    .when(i == completion.selected, |d| d.bg(theme.list_active_bg))
                    .hover(|s| s.bg(theme.list_hover_bg))
                    .child(icon(glyph, 13.).text_color(theme.description))
                    .child(div().flex_none().max_w(px(220.)).truncate().font_family(code_font.clone()).child(item.label.clone()))
                    .child(div().flex_1().min_w_0().truncate().text_color(theme.description).child(item.detail.clone()))
                    .on_click(cx.listener(move |this, _, window, cx| this.take_completion(i, window, cx))),
            );
        }
        list
    }
}

fn render_plan(entries: &[(String, PlanEntryStatus)], theme: &Theme) -> AnyElement {
    let mut list = div().flex().flex_col().gap_0p5().p_2().rounded(px(8.)).bg(theme.input_bg).text_size(px(12.));
    for (text, status) in entries {
        let (glyph, color): (&'static str, Hsla) = match status {
            PlanEntryStatus::Completed => (icons::PASS, theme.git_added.into()),
            PlanEntryStatus::InProgress => (icons::ARROW_RIGHT, theme.focus_border.into()),
            _ => (icons::CIRCLE, theme.description.into()),
        };
        let done = matches!(status, PlanEntryStatus::Completed);
        list = list.child(
            div()
                .flex()
                .items_start()
                .gap_1p5()
                .child(div().pt(px(2.)).child(icon(glyph, 12.).text_color(color)))
                .child(div().flex_1().min_w_0().when(done, |d| d.text_color(theme.description).line_through()).child(text.clone())),
        );
    }
    list.into_any_element()
}

/// The lines an edit changes: removed ones (`-`), then added ones (`+`). A short line diff:
/// lines only in the old text are removed, only in the new are added.
fn diff_lines<'a>(old: Option<&'a str>, new: &'a str) -> Vec<(bool, &'a str)> {
    let old_lines: Vec<&str> = old.unwrap_or("").lines().collect();
    let new_lines: Vec<&str> = new.lines().collect();
    let removed = old_lines.iter().filter(|l| !new_lines.contains(l)).map(|l| (false, *l));
    let added = new_lines.iter().filter(|l| !old_lines.contains(l)).map(|l| (true, *l));
    removed.chain(added).collect()
}

/// An edit's diff, at most `limit` lines; and how many lines it drew.
fn render_diff(path: &Path, old: Option<&str>, new: &str, limit: usize, code_font: &SharedString, theme: &Theme) -> (AnyElement, usize) {
    let name = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
    let changed = diff_lines(old, new);
    let mut lines = div().flex().flex_col().font_family(code_font.clone()).text_size(px(11.));
    let drawn = changed.len().min(limit);
    for (added, line) in changed.into_iter().take(drawn) {
        lines = lines.child(if added {
            div().px_2().bg(theme.diff_inserted_line).child(format!("+ {line}"))
        } else {
            div().px_2().bg(theme.diff_removed_line).child(format!("- {line}"))
        });
    }
    let element = div()
        .flex()
        .flex_col()
        .rounded(px(6.))
        .overflow_hidden()
        .border_1()
        .border_color(theme.card_border)
        .child(div().px_2().py_0p5().text_size(px(11.)).text_color(theme.description).child(name))
        .when(drawn > 0, |d| d.child(lines))
        .into_any_element();
    (element, drawn)
}

/// A copy button: puts `text` on the clipboard. With a `group`, it shows only while that group is
/// hovered.
fn copy_button(id: ElementId, text: String, group: Option<SharedString>, theme: &Theme) -> gpui::Stateful<gpui::Div> {
    div()
        .id(id)
        .flex()
        .flex_none()
        .items_center()
        .justify_center()
        .size(px(18.))
        .rounded(px(4.))
        .cursor_pointer()
        .hover(|s| s.bg(theme.button_hover_bg))
        .when_some(group, |d, group| d.invisible().group_hover(group, |s| s.visible()))
        .child(icon(icons::COPY, 12.).text_color(theme.description))
        .on_click(move |_, _, cx| {
            cx.stop_propagation();
            cx.write_to_clipboard(ClipboardItem::new_string(text.clone()));
        })
}

/// An element id for a part of a thread's entry: `(thread, entry, part)`.
fn entry_id(kind: &str, thread: u64, entry: usize, part: usize) -> ElementId {
    ElementId::Name(format!("{kind}-{thread}-{entry}-{part}").into())
}

/// A reply's code blocks fold past this many lines.
const CODE_FOLD_LINES: usize = 12;
/// A tool's output shows this many lines until opened (as Claude Code does).
const TOOL_FOLD_LINES: usize = 3;
/// An edit shows this many changed lines until opened.
const DIFF_FOLD_LINES: usize = 8;
/// The most of a tool's output drawn.
const TOOL_MAX_CHARS: usize = 8000;

/// Part of a reply: markdown, or a fenced code block on its own.
#[derive(Debug, PartialEq, Eq)]
pub enum Segment {
    Markdown(String),
    Code { lang: String, code: String },
}

/// Splits markdown at its fenced code blocks (``` or ~~~, indented at most 3 spaces). A block
/// still streaming (no closing fence yet) runs to the end.
pub fn split_fences(text: &str) -> Vec<Segment> {
    let mut segments = Vec::new();
    let mut markdown = String::new();
    let mut lines = text.split_inclusive('\n');
    while let Some(line) = lines.next() {
        let Some((fence_char, fence_len, info)) = fence_open(line) else {
            markdown.push_str(line);
            continue;
        };
        if !markdown.trim().is_empty() {
            segments.push(Segment::Markdown(std::mem::take(&mut markdown)));
        }
        markdown.clear();
        let mut code = String::new();
        for line in lines.by_ref() {
            let trimmed = line.trim_start_matches(' ');
            let closing = line.len() - trimmed.len() <= 3 && {
                let run = trimmed.chars().take_while(|c| *c == fence_char).count();
                run >= fence_len && trimmed[run..].trim().is_empty()
            };
            if closing {
                break;
            }
            code.push_str(line);
        }
        let lang = info.split_whitespace().next().unwrap_or_default().to_string();
        segments.push(Segment::Code { lang, code: code.trim_end_matches('\n').to_string() });
    }
    if !markdown.trim().is_empty() {
        segments.push(Segment::Markdown(markdown));
    }
    segments
}

/// An opening fence: its character, length and info string.
fn fence_open(line: &str) -> Option<(char, usize, &str)> {
    let trimmed = line.trim_start_matches(' ');
    if line.len() - trimmed.len() > 3 {
        return None;
    }
    let fence_char = trimmed.chars().next().filter(|c| *c == '`' || *c == '~')?;
    let run = trimmed.chars().take_while(|c| *c == fence_char).count();
    if run < 3 {
        return None;
    }
    let info = trimmed[run..].trim();
    // A backtick fence's info string has no backticks.
    if fence_char == '`' && info.contains('`') {
        return None;
    }
    Some((fence_char, run, info))
}

/// A fence longer than any backtick run in `text`.
fn fence_for(text: &str) -> String {
    let longest = text.split(|c| c != '`').map(str::len).max().unwrap_or(0);
    "`".repeat(longest.max(2) + 1)
}

/// `text` as a markdown code block, so it's drawn verbatim (and can be selected).
fn plain_markdown(text: &str) -> String {
    let fence = fence_for(text);
    format!("{fence}\n{text}\n{fence}")
}

/// How Claude Code names a tool call: the tool, and its main argument (the command, the file
/// relative to the thread's folder, the pattern, the URL); else the agent's title.
pub fn tool_summary(tool: &Tool, cwd: &Path) -> (String, String) {
    let raw = tool.raw_input.as_ref();
    let field = |keys: &[&str]| raw.and_then(|r| keys.iter().find_map(|k| r.get(*k)?.as_str().map(str::to_string)));
    let path = || {
        field(&["file_path", "filePath", "path", "notebook_path"]).map(|p| match Path::new(&p).strip_prefix(cwd) {
            Ok(rel) if !rel.as_os_str().is_empty() => rel.display().to_string(),
            _ => p,
        })
    };
    let title = tool.title.trim().trim_matches('`').to_string();
    let (name, arg) = match tool.kind {
        ToolKind::Execute => ("Bash", field(&["command", "cmd"]).unwrap_or(title)),
        ToolKind::Read => ("Read", path().unwrap_or(title)),
        ToolKind::Edit => {
            let write = raw.is_some_and(|r| r.get("content").is_some() && r.get("old_string").is_none());
            (if write { "Write" } else { "Edit" }, path().unwrap_or(title))
        }
        ToolKind::Delete => ("Delete", path().unwrap_or(title)),
        ToolKind::Move => ("Move", path().unwrap_or(title)),
        ToolKind::Search => match (field(&["pattern"]), field(&["query"])) {
            // Claude's Glob and Grep both take a `pattern`; its titles tell them apart ("Find …").
            (Some(pattern), _) => (if title.to_lowercase().starts_with("find") { "Glob" } else { "Grep" }, pattern),
            (None, Some(query)) => ("Search", query),
            (None, None) => ("Search", title),
        },
        ToolKind::Fetch => ("Fetch", field(&["url", "query"]).unwrap_or(title)),
        ToolKind::Think => ("Think", String::new()),
        ToolKind::SwitchMode => ("Plan", String::new()),
        _ => return (if title.is_empty() { "Tool".into() } else { title }, String::new()),
    };
    (name.to_string(), arg.lines().next().unwrap_or_default().to_string())
}

fn pill_button(id: impl Into<gpui::ElementId>, label: impl Into<SharedString>, key: Option<&'static str>, primary: bool, theme: &Theme) -> gpui::Stateful<gpui::Div> {
    div()
        .id(id)
        .flex()
        .items_center()
        .gap_1()
        .h(px(24.))
        .px_2p5()
        .rounded_full()
        .text_size(px(12.))
        .cursor_pointer()
        .map(|d| if primary { d.bg(theme.button_bg).text_color(theme.button_fg).hover(|s| s.bg(theme.button_hover)) } else { d.border_1().border_color(theme.card_border).hover(|s| s.bg(theme.list_hover_bg)) })
        .child(label.into())
        .when_some(key, |d, key| d.child(div().text_size(px(10.)).opacity(0.7).child(key)))
}

/// The agent's logo (spec 14.2).
pub fn agent_logo(name: &str, size: f32, theme: &Theme) -> AnyElement {
    crate::process_icons::render(crate::process_icons::for_agent(name), size, theme.foreground)
}

fn command_line(agent: &AgentSpec) -> String {
    let program = Path::new(&agent.command).file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_else(|| agent.command.clone());
    std::iter::once(program).chain(agent.args.iter().cloned()).collect::<Vec<_>>().join(" ")
}

fn no_agents(theme: &Theme) -> impl IntoElement {
    div()
        .flex()
        .flex_col()
        .gap_1()
        .px_2()
        .text_size(px(12.))
        .text_color(theme.description)
        .child("No agents found on this machine.")
        .child("Install one (claude-agent-acp, codex-acp, opencode, copilot, pi-acp), or Node for npx, or add [[agents]] to config.toml.")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mentions_and_commands_complete_where_typed() {
        assert_eq!(completion_at("look at @src/ma", 15), Some((CompletionKind::File, 8, "src/ma")));
        assert_eq!(completion_at("@", 1), Some((CompletionKind::File, 0, "")));
        assert_eq!(completion_at("/rev", 4), Some((CompletionKind::Command, 0, "rev")));
        assert_eq!(completion_at("why /rev", 8), None, "a command only starts the prompt");
        assert_eq!(completion_at("look at @src done", 17), None, "past the word");
        assert_eq!(completion_at("café @x", "café @x".len()), Some((CompletionKind::File, 6, "x")));

        assert_eq!(take("look at @src/ma please", 8, 15, "@src/main.rs "), ("look at @src/main.rs  please".to_string(), 21));
        assert_eq!(take("/rev", 0, 4, "/review "), ("/review ".to_string(), 8));
        assert_eq!(mentions("fix @src/a.rs, and @b.md. ok @"), ["src/a.rs", "b.md"]);
    }

    #[test]
    fn replies_split_at_their_code_blocks() {
        let text = "Run this:\n\n```sh\nls -la\ncd x\n```\nThen ~~~\n````md\n```inner```\n````\nend";
        assert_eq!(
            split_fences(text),
            vec![
                Segment::Markdown("Run this:\n\n".into()),
                Segment::Code { lang: "sh".into(), code: "ls -la\ncd x".into() },
                Segment::Markdown("Then ~~~\n".into()),
                Segment::Code { lang: "md".into(), code: "```inner```".into() },
                Segment::Markdown("end".into()),
            ]
        );
        // Still streaming: the open block runs to the end.
        assert_eq!(split_fences("```rust\nfn main"), vec![Segment::Code { lang: "rust".into(), code: "fn main".into() }]);
        assert_eq!(split_fences("no code"), vec![Segment::Markdown("no code".into())]);
    }

    #[test]
    fn tool_calls_are_named_as_claude_code_names_them() {
        let tool = |kind: ToolKind, title: &str, raw: serde_json::Value| Tool {
            id: "t".into(),
            title: title.into(),
            kind,
            status: ToolCallStatus::Completed,
            text: String::new(),
            diffs: Vec::new(),
            terminals: Vec::new(),
            raw_input: Some(raw),
        };
        let cwd = Path::new("/p");
        let summary = |t: Tool| tool_summary(&t, cwd);
        assert_eq!(summary(tool(ToolKind::Execute, "`git status`", serde_json::json!({"command": "git status\necho"}))), ("Bash".into(), "git status".into()));
        assert_eq!(summary(tool(ToolKind::Read, "Read", serde_json::json!({"file_path": "/p/src/main.rs"}))), ("Read".into(), "src/main.rs".into()));
        assert_eq!(summary(tool(ToolKind::Edit, "Write", serde_json::json!({"file_path": "/q/a.md", "content": "x"}))), ("Write".into(), "/q/a.md".into()));
        assert_eq!(summary(tool(ToolKind::Edit, "Edit", serde_json::json!({"file_path": "/p/a", "old_string": "x", "new_string": "y"}))), ("Edit".into(), "a".into()));
        assert_eq!(summary(tool(ToolKind::Search, "Find `*.rs`", serde_json::json!({"pattern": "*.rs"}))), ("Glob".into(), "*.rs".into()));
        assert_eq!(summary(tool(ToolKind::Search, "grep foo", serde_json::json!({"pattern": "foo"}))), ("Grep".into(), "foo".into()));
        assert_eq!(summary(tool(ToolKind::Other, "TodoWrite", serde_json::json!({}))), ("TodoWrite".into(), String::new()));
    }
}
