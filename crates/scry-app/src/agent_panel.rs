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
use scry_core::transcript::{DiffLine, diff_hunks, diff_stats, now_ms, snippet_line};
use scry_proto::{Request, ThreadSnapshot};

use crate::actions::{
    AcceptCompletion, ApproveAgentPlan, CancelAgentTurn, CopyAgentSelection, CompletionNext, CompletionPrevious, DismissCompletion, EditAgentPlan, NewAgentThread,
    SendAgentPrompt,
};
use crate::backend::Backend;
use crate::code_highlight::{SnippetCache, code_block_language};
use crate::connection::{ThreadNotice, ThreadUpdate};
use crate::icons::{self, icon};
use crate::project::Project;
use crate::settings::Settings;
use crate::terminal::TerminalView;
use crate::theme::Theme;

/// Whether the panel can be opened. It's set aside (spec Article 14) while agents run in terminals
/// (12.7), to come back as an extension: off, nothing opens it and no agents are looked for.
pub const AGENT_PANEL: bool = false;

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
    /// Edits' snippets highlighted, so a streaming thread doesn't parse them every frame.
    snippets: SnippetCache,
    /// Previews of the terminals agents' commands run in (spec 14.2), by server terminal id.
    terminals: HashMap<u64, Entity<TerminalView>>,
    /// Where finished edits sit in their files (the line their snippet starts on, `None` when it
    /// isn't there), by `edit_key`; an edit missing here hasn't been looked up yet (14.2).
    edit_lines: HashMap<u64, Option<usize>>,
    /// Redraws once a second while a thread works, for the running card's timer.
    ticking: bool,
    _tick: Option<Task<()>>,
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
    /// The agent's modes, from the prompt's toolbar.
    Modes,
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
        // Grows with what's typed (3 to 8 lines); Enter sends, ⇧Enter a new line (14.2).
        let prompt = cx.new(|cx| TextareaState::new(window, cx).auto_grow(3, 8).submit_on_enter(true).placeholder("Ask the agent…"));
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
            snippets: SnippetCache::default(),
            terminals: HashMap::new(),
            edit_lines: HashMap::new(),
            ticking: false,
            _tick: None,
        };
        if AGENT_PANEL {
            panel.resolve_agents(cx);
        }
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

    /// The shown thread as working, its turn started `ago_ms` before now (the running card).
    #[cfg(test)]
    pub fn show_working(&mut self, ago_ms: u64, cx: &mut Context<Self>) {
        if let Some(thread) = self.thread_mut() {
            thread.status = Status::Working;
            thread.transcript.turn_started = Some(now_ms() - ago_ms);
        }
        cx.notify();
    }

    #[cfg(test)]
    pub fn set_prompt_text(&mut self, text: &str, window: &mut Window, cx: &mut Context<Self>) {
        self.prompt.update(cx, |p, cx| p.set_value(text.to_string(), window, cx));
    }

    /// A context chip's `×`, without the mouse.
    #[cfg(test)]
    pub fn remove_chip(&mut self, mention: &str, window: &mut Window, cx: &mut Context<Self>) {
        self.remove_mention(mention, window, cx);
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

/// `text` without the word `@mention` (each time it's there), and a space after it.
pub fn without_mention(text: &str, mention: &str) -> String {
    let word = format!("@{mention}");
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(at) = rest.find(&word) {
        let after = &rest[at + word.len()..];
        let starts_word = rest[..at].chars().next_back().is_none_or(char::is_whitespace);
        let ends_word = after.chars().next().is_none_or(|c| c.is_whitespace() || matches!(c, ',' | '.' | ';' | ':' | ')'));
        if starts_word && ends_word {
            out.push_str(&rest[..at]);
            rest = after.strip_prefix(' ').unwrap_or(after);
        } else {
            out.push_str(&rest[..at + word.len()]);
            rest = after;
        }
    }
    out.push_str(rest);
    out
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
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        crate::frame_counter::rendered("AgentPanel");
        let theme = cx.global::<Theme>().clone();
        self.make_previews(cx);
        self.locate_edits(cx);
        self.keep_ticking(cx);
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
                Some(index) => div()
                    .flex()
                    .flex_col()
                    .flex_1()
                    .min_h_0()
                    .child(self.render_thread(index, &theme, cx))
                    .into_any_element(),
                None => self.render_start(&theme, cx).into_any_element(),
            })
            .child(self.render_prompt(&theme, window, cx))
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
            .map(|d| match menu {
                Menu::Agents => d.top(px(6.)).right(px(6.)),
                // Above the prompt box's toolbar.
                Menu::Modes => d.bottom(px(52.)).left(px(44.)),
            })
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
            Menu::Modes => {
                if let Some(modes) = self.thread().and_then(|t| t.transcript.modes.clone()) {
                    for (i, mode) in modes.available_modes.iter().enumerate() {
                        let id = mode.id.0.to_string();
                        let current = mode.id == modes.current_mode_id;
                        list = list.child(
                            row(("agent-mode", i), cx)
                                .child(div().w(px(14.)).child(if current { icon(icons::CHECK, 14.).text_color(theme.foreground).into_any_element() } else { div().into_any_element() }))
                                .child(div().flex_1().child(mode.name.clone()))
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    this.menu = None;
                                    this.set_mode(id.clone(), cx);
                                })),
                        );
                    }
                }
            }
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
        let style = agent_markdown_style(cx);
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
            .gap_3()
            .p_3();
        for (i, entry) in thread.transcript.entries.iter().enumerate() {
            body = body.child(match entry {
                Entry::User(text) => {
                    // "> fix the build", full width on a soft tint, as Claude Code echoes a prompt.
                    let group = SharedString::from(format!("user-{}-{i}", thread.id));
                    div()
                        .group(group.clone())
                        .flex()
                        .items_start()
                        .gap(px(MARKER_GAP))
                        .px_2()
                        .py_1p5()
                        .rounded(px(6.))
                        .bg(theme.list_hover_bg)
                        .child(marker(">", theme.description, &code_font))
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .text_size(px(14.))
                                .child(TextView::markdown(entry_id("user", thread.id, i, 0), SharedString::from(text.clone())).style(style.clone()).selectable(true)),
                        )
                        .child(copy_button(entry_id("user-copy", thread.id, i, 0), text.clone(), Some(group), theme))
                        .into_any_element()
                }
                Entry::Agent(text) => self.render_reply(thread.id, i, text, &style, &code_font, theme, cx),
                Entry::Thought(text) => self.render_thought(thread.id, i, text, thread.open.contains(&i), &style, &code_font, theme, cx),
                Entry::Tool(tool) => self.render_tool(thread.id, i, tool, thread.open.contains(&i), &thread.cwd, &code_font, theme, cx),
                Entry::Plan(entries) => render_plan(entries, theme),
                Entry::Permission(permission) => self.render_permission(thread.id, i, permission, &style, theme, cx),
                Entry::Notice(text) => div().text_size(px(12.)).text_color(theme.git_deleted).child(text.clone()).into_any_element(),
            });
        }
        match &thread.status {
            Status::Starting => body = body.child(div().text_color(theme.description).child(format!("Starting {}…", thread.agent))),
            // What Claude Code shows while it works.
            Status::Working => body = body.child(self.render_running(thread, theme, &code_font, cx)),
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

    /// A reply, after a `⏺` as Claude Code marks one: its markdown, with each fenced code block
    /// drawn on its own so a long one folds (and copies) by itself; a copy button on hover.
    #[allow(clippy::too_many_arguments)]
    fn render_reply(&self, thread: u64, i: usize, text: &str, style: &TextViewStyle, code_font: &SharedString, theme: &Theme, cx: &mut Context<Self>) -> AnyElement {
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
            .flex()
            .items_start()
            .gap(px(MARKER_GAP))
            .px_2()
            .min_w_0()
            .child(marker("⏺", theme.foreground, code_font))
            .child(
                div()
                    .debug_selector(move || format!("agent-reply-{i}"))
                    .flex()
                    .flex_col()
                    .flex_1()
                    .min_w_0()
                    // Readable lines: 14 px, kept to about 75 characters (spec 14.2).
                    .max_w(px(REPLY_MAX_WIDTH))
                    .text_size(px(14.))
                    .child(column)
                    .child(div().flex().justify_end().h(px(18.)).child(copy_button(entry_id("reply-copy", thread, i, 0), text.to_string(), Some(group), theme))),
            )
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
        // The fence names the editor's grammar, so `zsh`, `jsx` or `src/main.rs` are highlighted too.
        let grammar = code_block_language(lang);
        let block = TextView::markdown(entry_id("code-body", thread, i, k), SharedString::from(format!("{fence}{grammar}\n{shown}\n{fence}")))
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

    /// Its thinking: `✻ Thinking…` dim, as Claude Code shows it; a click opens what it thought.
    #[allow(clippy::too_many_arguments)]
    fn render_thought(&self, thread: u64, i: usize, text: &str, open: bool, style: &TextViewStyle, code_font: &SharedString, theme: &Theme, cx: &mut Context<Self>) -> AnyElement {
        div()
            .flex()
            .flex_col()
            .gap_1()
            .px_2()
            .text_size(px(13.))
            .text_color(theme.description)
            .child(
                div()
                    .id(entry_id("thought", thread, i, 0))
                    .flex()
                    .items_start()
                    .gap(px(MARKER_GAP))
                    .cursor_pointer()
                    .hover(|s| s.text_color(theme.foreground))
                    .child(marker("✻", theme.description, code_font))
                    .child(div().italic().line_height(px(LINE_HEIGHT)).child(if open { "Thinking" } else { "Thinking…" }))
                    .on_click(cx.listener(move |this, _, _, cx| this.toggle_open(i, cx))),
            )
            .when(open, |d| {
                d.child(
                    div()
                        .pl(px(MARKER_W + MARKER_GAP))
                        .italic()
                        .text_color(theme.description)
                        .child(TextView::markdown(entry_id("thought-text", thread, i, 0), SharedString::from(text.to_string())).style(style.clone()).selectable(true)),
                )
            })
            .into_any_element()
    }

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

    /// Finds where the shown thread's finished edits sit in their files, once each, for their
    /// line numbers (spec 14.2): agents send the edited snippet, so it's looked for on disk.
    fn locate_edits(&mut self, cx: &mut Context<Self>) {
        let Some(thread) = self.active.and_then(|i| self.threads.get(i)) else { return };
        let mut wanted = Vec::new();
        for entry in &thread.transcript.entries {
            let Entry::Tool(tool) = entry else { continue };
            if tool.status != ToolCallStatus::Completed {
                continue;
            }
            for (path, old, new) in &tool.diffs {
                let key = edit_key(path, old.as_deref(), new);
                if old.is_some() && !self.edit_lines.contains_key(&key) {
                    wanted.push((key, self.backend.root().join(path), new.clone()));
                }
            }
        }
        for (key, path, new) in wanted {
            self.edit_lines.insert(key, None);
            let read = self.backend.read_disk(&path);
            cx.spawn(async move |this, cx| {
                let Some(Ok(text)) = read.await else { return };
                let Some(line) = snippet_line(&text, &new) else { return };
                this.update(cx, |this, cx| {
                    this.edit_lines.insert(key, Some(line));
                    cx.notify();
                })
                .ok();
            })
            .detach();
        }
    }

    /// The line an edit's snippet starts on in its file, for its line numbers: 1 for a new file,
    /// `None` while not found (no numbers).
    fn edit_start(&self, path: &Path, old: Option<&str>, new: &str) -> Option<usize> {
        match old {
            None => Some(1),
            Some(old) => self.edit_lines.get(&edit_key(path, Some(old), new)).copied().flatten(),
        }
    }

    /// A tool call as Claude Code writes it (spec 14.2): `⏺ Update(src/main.rs)` in its status
    /// colour, then after `⎿` what came of it; a click opens it onto its diff, terminal or output.
    #[allow(clippy::too_many_arguments)]
    fn render_tool(&self, thread: u64, i: usize, tool: &Tool, open: bool, cwd: &Path, code_font: &SharedString, theme: &Theme, cx: &mut Context<Self>) -> AnyElement {
        let (name, arg) = tool_label(tool, cwd);
        let running = matches!(tool.status, ToolCallStatus::InProgress | ToolCallStatus::Pending);
        let dot = match tool.status {
            ToolCallStatus::Completed => theme.git_added,
            ToolCallStatus::Failed => theme.git_deleted,
            _ => theme.description,
        };
        // Each file's diff, its first line in the file (for line numbers), and what it adds and removes.
        let diffs: Vec<EditView> = tool
            .diffs
            .iter()
            .map(|(path, old, new)| {
                let (added, removed) = diff_stats(old.as_deref(), new);
                EditView {
                    path,
                    old: old.as_deref(),
                    new,
                    rows: diff_hunks(old.as_deref(), new, DIFF_CONTEXT),
                    start: self.edit_start(path, old.as_deref(), new),
                    new_file: old.is_none(),
                    added,
                    removed,
                }
            })
            .collect();
        let changed: usize = diffs.iter().map(|e| e.added + e.removed).sum();
        let output_lines = tool.text.trim_end().lines().count();
        let has_body = !diffs.is_empty() || !tool.terminals.is_empty() || output_lines > 1;
        // Commands' terminals and short edits show at first; a click turns that over (14.2).
        let at_first = !tool.terminals.is_empty() || (!diffs.is_empty() && changed <= DIFF_FOLD_LINES);
        let shown = has_body && (at_first != open);
        let group = SharedString::from(format!("tool-{thread}-{i}"));
        let toggle = move |this: &mut Self, _: &gpui::ClickEvent, _: &mut Window, cx: &mut Context<Self>| this.toggle_open(i, cx);

        // `⏺ Update(src/main.rs)`.
        let header = div()
            .id(entry_id("tool-head", thread, i, 0))
            .flex()
            .items_start()
            .gap(px(MARKER_GAP))
            .when(has_body, |d| d.cursor_pointer())
            .child(marker("⏺", dot, code_font))
            .child(
                div()
                    .flex()
                    .flex_1()
                    .min_w_0()
                    .overflow_hidden()
                    .line_height(px(LINE_HEIGHT))
                    .child(div().flex_none().font_weight(FontWeight::BOLD).text_color(theme.foreground).child(name))
                    .when(!arg.is_empty(), |d| d.child(div().min_w_0().truncate().text_color(theme.description).child(format!("({arg})")))),
            )
            .child(copy_button(entry_id("tool-copy", thread, i, 0), if tool.text.is_empty() { arg.clone() } else { tool.text.clone() }, Some(group.clone()), theme))
            .when(has_body, |d| d.on_click(cx.listener(toggle)));

        let mut column = div().flex().flex_col().min_w_0().pl(px(MARKER_W + MARKER_GAP));
        if diffs.is_empty() {
            // `⎿ first line of its output`, else what it's doing.
            let first = tool.text.lines().map(str::trim_end).find(|l| !l.trim().is_empty()).map(str::to_string);
            let line = match (first, &tool.status) {
                (Some(first), _) if !shown && output_lines > 1 => Some(format!("{first} … +{} lines", output_lines - 1)),
                (Some(first), _) if !shown || !tool.terminals.is_empty() => Some(first),
                (Some(_), _) => None,
                (None, _) if running => Some("Running…".to_string()),
                (None, ToolCallStatus::Failed) => Some("Failed".to_string()),
                (None, _) => None,
            };
            if let Some(line) = line {
                let failed = tool.status == ToolCallStatus::Failed;
                column = column.child(
                    div()
                        .id(entry_id("tool-result", thread, i, 0))
                        .when(has_body, |d| d.cursor_pointer().on_click(cx.listener(toggle)))
                        .child(result_line(div().min_w_0().truncate().when(failed, |d| d.text_color(theme.git_deleted)).child(line), theme)),
                );
            }
        } else if running && changed == 0 {
            column = column.child(result_line(div().child("Running…"), theme));
        }
        for (k, edit) in diffs.iter().enumerate() {
            column = column.child(self.render_edit(thread, i, k, edit, shown, code_font, theme, cx));
        }
        if shown {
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
                column = column.child(div().flex().flex_col().gap_1().min_w_0().pl(px(RESULT_INDENT)).py(px(4.)).child(preview.clone()).child(open_pane));
            }
            // Any other tool's whole output, under its `⎿`.
            if tool.terminals.is_empty() && diffs.is_empty() && !tool.text.is_empty() {
                let text: String = tool.text.chars().take(TOOL_MAX_CHARS).collect();
                column = column.child(result_line(
                    div()
                        .id(entry_id("tool-out-box", thread, i, 0))
                        .flex_1()
                        .min_w_0()
                        .cursor_pointer()
                        .on_click(cx.listener(toggle))
                        .child(TextView::markdown(entry_id("tool-out", thread, i, 0), SharedString::from(plain_markdown(&text))).selectable(true)),
                    theme,
                ));
            }
        }

        div()
            .group(group)
            .debug_selector(move || format!("agent-tool-{i}"))
            .flex()
            .flex_col()
            .gap(px(2.))
            .px_2()
            .min_w_0()
            .font_family(code_font.clone())
            .text_size(px(13.))
            .child(header)
            .child(column)
            .into_any_element()
    }

    /// One file of an edit, as Claude Code's terminal draws it (spec 14.2): `⎿ Updated main.rs
    /// with 2 additions and 1 removal` and Open, then (when shown) its changed lines with
    /// context, each with its line number in the file, highlighted like the file.
    #[allow(clippy::too_many_arguments)]
    fn render_edit(&self, thread: u64, i: usize, k: usize, edit: &EditView, shown: bool, code_font: &SharedString, theme: &Theme, cx: &mut Context<Self>) -> AnyElement {
        let path = edit.path;
        let name = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
        let summary = edit_summary(&name, edit.new_file, edit.added, edit.removed);
        let target = match path.strip_prefix(self.backend.root()) {
            Ok(rel) => rel.display().to_string(),
            Err(_) => path.display().to_string(),
        };
        let open_file = div()
            .id(entry_id("tool-open", thread, i, k))
            .flex()
            .flex_none()
            .items_center()
            .justify_center()
            .size(px(18.))
            .rounded(px(4.))
            .cursor_pointer()
            .hover(|s| s.bg(theme.button_hover_bg))
            .child(icon(icons::LINK_EXTERNAL, 12.).text_color(theme.description))
            .on_click(cx.listener(move |this, _, window, cx| {
                cx.stop_propagation();
                let target = target.clone();
                this.project.update(cx, |project, cx| project.open_file_tab(target, false, None, true, window, cx)).ok();
            }));
        let summary = div()
            .id(entry_id("tool-summary", thread, i, k))
            .cursor_pointer()
            .on_click(cx.listener(move |this, _, _, cx| this.toggle_open(i, cx)))
            .child(result_line(div().flex().items_center().gap_1().min_w_0().child(div().min_w_0().truncate().child(summary)).child(open_file), theme));
        if !shown {
            return summary.into_any_element();
        }

        // The old and new text highlighted whole (so a string or comment over several lines is
        // right), then picked by line: rows count from the snippet's first line.
        let grammar = path.to_string_lossy();
        let new_spans = self.snippets.get(&grammar, edit.new);
        let old_spans = edit.old.map(|old| self.snippets.get(&grammar, old));
        let spans_of = |row: &DiffLine| -> Vec<(std::ops::Range<usize>, gpui::HighlightStyle)> {
            let (spans, n, text) = match row {
                DiffLine::Context(n, text) | DiffLine::Added(n, text) => (Some(&new_spans), *n, text),
                DiffLine::Removed(n, text) => (old_spans.as_ref(), *n, text),
                DiffLine::Gap => return Vec::new(),
            };
            let Some(line) = spans.and_then(|s| s.as_ref().as_ref()).and_then(|lines| lines.get(n.wrapping_sub(1))) else { return Vec::new() };
            line.iter()
                .filter(|(r, _)| r.end <= text.len() && text.is_char_boundary(r.start) && text.is_char_boundary(r.end))
                .map(|(r, token)| (r.clone(), gpui::HighlightStyle { color: Some(theme.token_color(*token).into()), ..Default::default() }))
                .collect()
        };

        // Line numbers right-aligned in a column as wide as the largest (spec 14.2).
        let rows = &edit.rows;
        let number = |row: &DiffLine| match row {
            DiffLine::Context(n, _) | DiffLine::Added(n, _) | DiffLine::Removed(n, _) => edit.start.map(|start| start + n - 1),
            DiffLine::Gap => None,
        };
        let digits = rows.iter().take(DIFF_MAX_ROWS).filter_map(number).max().map(|n| n.to_string().len());
        let mut lines = div().flex().flex_col().ml(px(RESULT_INDENT)).py(px(2.)).font_family(code_font.clone()).text_size(px(12.)).text_color(theme.foreground);
        for row in rows.iter().take(DIFF_MAX_ROWS) {
            let (sign, text, bg, sign_color): (&str, &str, Option<gpui::Rgba>, gpui::Rgba) = match row {
                DiffLine::Context(_, text) => (" ", text, None, theme.description),
                DiffLine::Added(_, text) => ("+", text, Some(theme.diff_inserted_line), theme.badge_added_fg),
                DiffLine::Removed(_, text) => ("-", text, Some(theme.diff_removed_line), theme.badge_removed_fg),
                DiffLine::Gap => ("", "⋯", None, theme.description),
            };
            let code = gpui::StyledText::new(SharedString::from(text.to_string())).with_highlights(spans_of(row));
            lines = lines.child(
                div()
                    .flex()
                    .pr(px(8.))
                    .whitespace_nowrap()
                    .overflow_hidden()
                    .when_some(bg, |d, bg| d.bg(bg))
                    .when(matches!(row, DiffLine::Gap), |d| d.text_color(theme.description))
                    .when_some(digits, |d, digits| {
                        d.child(
                            div()
                                .flex_none()
                                .w(px(digits as f32 * DIGIT_WIDTH))
                                .ml(px(4.))
                                .mr(px(8.))
                                .flex()
                                .justify_end()
                                .text_color(theme.description)
                                .children(number(row).map(|n| n.to_string())),
                        )
                    })
                    .child(div().flex_none().w(px(16.)).pl(px(if digits.is_some() { 0. } else { 4. })).text_color(sign_color).child(sign.to_string()))
                    .child(div().min_w_0().truncate().child(code)),
            );
        }
        if rows.len() > DIFF_MAX_ROWS {
            lines = lines.child(div().px(px(10.)).text_color(theme.description).child(format!("… {} more lines", rows.len() - DIFF_MAX_ROWS)));
        }
        div().flex().flex_col().min_w_0().child(summary).child(lines).into_any_element()
    }

    /// While the agent works: what it's doing, the plan's current task, the time since the
    /// prompt, Stop, and the plan's progress along the bottom (spec 14.2).
    fn render_running(&self, thread: &Thread, theme: &Theme, code_font: &SharedString, cx: &mut Context<Self>) -> AnyElement {
        let transcript = &thread.transcript;
        let doing = transcript
            .running_tool()
            .map(|tool| {
                let card = tool_card(tool, &thread.cwd);
                format!("{} {}", card.running, card.name).trim().to_string()
            })
            .unwrap_or_else(|| "Thinking…".to_string());
        let tasks = transcript.tasks();
        let task = tasks.as_ref().and_then(|t| t.current.as_ref().map(|(n, text)| format!("Task {n} of {} · {text}", t.total)));
        let elapsed = transcript.turn_started.map(|started| elapsed_label(now_ms().saturating_sub(started)));
        let progress = tasks.as_ref().filter(|t| t.total > 0).map(|t| t.done as f32 / t.total as f32);
        div()
            .debug_selector(|| "agent-running".to_string())
            .flex()
            .flex_col()
            .rounded(px(CARD_RADIUS))
            .border_1()
            .border_color(theme.agent_running_border)
            .bg(theme.agent_running_bg)
            .overflow_hidden()
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(10.))
                    .px(px(12.))
                    .py(px(10.))
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .flex_1()
                            .min_w_0()
                            .gap_0p5()
                            .child(div().truncate().font_weight(FontWeight::MEDIUM).child(doing))
                            .when_some(task, |d, task| d.child(div().truncate().text_size(px(12.)).text_color(theme.description).child(task))),
                    )
                    .when_some(elapsed, |d, elapsed| d.child(div().flex_none().font_family(code_font.clone()).text_size(px(12.)).text_color(theme.description).child(elapsed)))
                    .child(
                        div()
                            .id("agent-stop")
                            .flex()
                            .flex_none()
                            .items_center()
                            .h(px(26.))
                            .px_2p5()
                            .rounded(px(8.))
                            .border_1()
                            .border_color(theme.card_border)
                            .bg(theme.card_bg)
                            .text_size(px(12.))
                            .cursor_pointer()
                            .hover(|s| s.bg(theme.list_hover_bg))
                            .child("Stop")
                            .on_click(cx.listener(|this, _, window, cx| this.cancel(&CancelAgentTurn, window, cx))),
                    ),
            )
            .when_some(progress, |d, done| d.child(div().h(px(2.)).w_full().child(div().h_full().w(gpui::relative(done)).bg(theme.agent_accent))))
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

    /// Once a second while a thread works, redraw: the running card's timer (14.2).
    fn keep_ticking(&mut self, cx: &mut Context<Self>) {
        if self.ticking || !self.threads.iter().any(|t| t.status == Status::Working) {
            return;
        }
        self.ticking = true;
        self._tick = Some(cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor().timer(std::time::Duration::from_secs(1)).await;
                let working = this
                    .update(cx, |this, cx| {
                        let working = this.threads.iter().any(|t| t.status == Status::Working);
                        if working {
                            cx.notify();
                        } else {
                            this.ticking = false;
                        }
                        working
                    })
                    .unwrap_or(false);
                if !working {
                    break;
                }
            }
        }));
    }

    /// Above the prompt box, when the thread edited files: how many and how much (spec 14.2).
    fn render_change_bar(&self, theme: &Theme) -> Option<AnyElement> {
        let thread = self.thread()?;
        let edits = thread.transcript.edits();
        if edits.is_empty() {
            return None;
        }
        let added: usize = edits.iter().map(|e| e.added).sum();
        let removed: usize = edits.iter().map(|e| e.removed).sum();
        let running = edits.iter().filter(|e| e.running).count();
        let files = match edits.len() {
            1 => "1 file changed".to_string(),
            n => format!("{n} files changed"),
        };
        let bar = div()
            .debug_selector(|| "agent-change-bar".to_string())
            .flex()
            .flex_col()
            .flex_none()
            .border_t_1()
            .border_color(theme.card_border)
            .bg(theme.input_bg)
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(8.))
                    .h(px(36.))
                    .px_3()
                    .child(icon(icons::FILES, 14.).text_color(theme.description))
                    .child(div().flex_none().font_weight(FontWeight::MEDIUM).child(files))
                    .when(added > 0, |d| d.child(count_badge(format!("+{added}"), theme.badge_added_fg, theme.badge_added_bg)))
                    .when(removed > 0, |d| d.child(count_badge(format!("−{removed}"), theme.badge_removed_fg, theme.badge_removed_bg)))
                    .when(running > 0, |d| d.child(div().min_w_0().truncate().text_color(theme.description).child(format!("· {running} in progress")))),
            );
        Some(bar.into_any_element())
    }

    /// The `@path`s in the prompt as chips, `×` taking one out (spec 14.2).
    fn render_context_chips(&self, text: &str, theme: &Theme, cx: &mut Context<Self>) -> impl IntoElement {
        let mut seen: Vec<String> = Vec::new();
        for mention in mentions(text) {
            if !seen.iter().any(|m| m == mention) {
                seen.push(mention.to_string());
            }
        }
        let mut row = div().flex().flex_wrap().items_center().gap_1p5().px_3().pt_2().text_size(px(12.));
        if seen.is_empty() {
            return row.child(div().text_color(theme.description).child("@ to add context"));
        }
        for (k, mention) in seen.into_iter().enumerate() {
            let name = Path::new(&mention).file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_else(|| mention.clone());
            row = row.child(
                div()
                    .flex()
                    .items_center()
                    .gap_1()
                    .h(px(24.))
                    .pl_2()
                    .pr_1()
                    .rounded(px(6.))
                    .border_1()
                    .border_color(theme.card_border)
                    .bg(theme.card_bg)
                    .child(icon(icons::for_file(&name), 12.).text_color(theme.description))
                    .child(name)
                    .child(
                        div()
                            .id(("agent-chip-remove", k))
                            .flex()
                            .items_center()
                            .justify_center()
                            .size(px(16.))
                            .rounded(px(4.))
                            .cursor_pointer()
                            .hover(|s| s.bg(theme.button_hover_bg))
                            .child(icon(icons::CLOSE, 11.).text_color(theme.description))
                            .on_click(cx.listener(move |this, _, window, cx| this.remove_mention(&mention, window, cx))),
                    ),
            );
        }
        row
    }

    fn render_prompt(&self, theme: &Theme, window: &Window, cx: &mut Context<Self>) -> impl IntoElement {
        let working = self.thread().is_some_and(|t| t.status == Status::Working);
        let modes = self.thread().and_then(|t| t.transcript.modes.clone());
        let text = self.prompt.read(cx).value().to_string();
        let has_text = !text.trim().is_empty();
        let focused = self.prompt.focus_handle(cx).is_focused(window);
        let send_on = working || has_text;
        div()
            .relative()
            .when_some(self.completion.as_ref(), |d, completion| d.child(self.render_completion(completion, theme, cx)))
            .flex()
            .flex_col()
            .flex_none()
            .children(self.render_change_bar(theme))
            .child(self.render_context_chips(&text, theme, cx))
            .child(
                div()
                    .key_context(if self.completion.is_some() { "AgentCompleting" } else { "AgentPrompt" })
                    .flex()
                    .flex_col()
                    .gap_1()
                    .m_2()
                    .pt_3()
                    .pb_2()
                    .px_2()
                    .rounded(px(16.))
                    .bg(theme.input_bg)
                    .border_1()
                    .border_color(if focused { theme.focus_border } else { theme.input_border })
                    .child(div().px_1p5().min_w_0().child(Textarea::new(&self.prompt)))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap_1()
                            .child(
                                div()
                                    .id("agent-add-context")
                                    .flex()
                                    .flex_none()
                                    .items_center()
                                    .justify_center()
                                    .size(px(28.))
                                    .rounded(px(8.))
                                    .cursor_pointer()
                                    .hover(|s| s.bg(theme.button_hover_bg))
                                    .child(icon(icons::ADD, 15.).text_color(theme.description))
                                    .on_click(cx.listener(|this, _, window, cx| this.add_context(window, cx))),
                            )
                            // The agent's modes: the current one, a click lists them.
                            .when_some(modes.filter(|m| m.available_modes.len() > 1), |d, modes| {
                                let current = modes.available_modes.iter().find(|m| m.id == modes.current_mode_id).map(|m| m.name.clone()).unwrap_or_default();
                                let open = self.menu == Some(Menu::Modes);
                                d.child(div().w(px(1.)).h(px(16.)).mx_1().bg(theme.card_border)).child(
                                    div()
                                        .id("agent-mode-menu")
                                        .flex()
                                        .items_center()
                                        .gap_1()
                                        .h(px(28.))
                                        .px_2()
                                        .rounded(px(8.))
                                        .text_size(px(12.))
                                        .text_color(theme.description)
                                        .cursor_pointer()
                                        .when(open, |d| d.bg(theme.button_hover_bg))
                                        .hover(|s| s.bg(theme.button_hover_bg).text_color(theme.foreground))
                                        .child(current)
                                        .child(icon(icons::CHEVRON_DOWN, 12.))
                                        .on_click(cx.listener(|this, _, _, cx| {
                                            // (A click outside closes it, this one included.)
                                            this.menu = Some(Menu::Modes);
                                            cx.notify();
                                        })),
                                )
                            })
                            .child(div().flex_1())
                            .child(
                                div()
                                    .id("agent-send")
                                    .flex()
                                    .flex_none()
                                    .items_center()
                                    .justify_center()
                                    .size(px(34.))
                                    .rounded_full()
                                    // Light on dark (dark on light): the strongest thing in the box.
                                    .map(|d| if send_on { d.bg(theme.foreground).cursor_pointer().hover(|s| s.opacity(0.9)) } else { d.bg(theme.button_hover_bg) })
                                    .child(icon(if working { icons::STOP } else { icons::ARROW_UP }, 16.).text_color(if send_on { theme.editor } else { theme.description }))
                                    .on_click(cx.listener(move |this, _, window, cx| {
                                        if working {
                                            this.cancel(&CancelAgentTurn, window, cx)
                                        } else {
                                            this.send(&SendAgentPrompt, window, cx)
                                        }
                                    })),
                            ),
                    ),
            )
    }

    /// `+` in the prompt's toolbar: writes `@` and lists the files (14.2).
    fn add_context(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let text = self.prompt.read(cx).value().to_string();
        let text = if text.is_empty() || text.ends_with(char::is_whitespace) { format!("{text}@") } else { format!("{text} @") };
        let end = text.len();
        self.prompt.update(cx, |p, cx| {
            p.set_value(text, window, cx);
            p.set_selected_range(end..end, cx);
        });
        self.focus_prompt(window, cx);
        self.update_completion(cx);
    }

    /// A chip's `×`: the prompt without that `@path`.
    fn remove_mention(&mut self, mention: &str, window: &mut Window, cx: &mut Context<Self>) {
        let text = without_mention(&self.prompt.read(cx).value(), mention);
        let end = text.len();
        self.prompt.update(cx, |p, cx| {
            p.set_value(text, window, cx);
            p.set_selected_range(end..end, cx);
        });
        cx.notify();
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
    let done = entries.iter().filter(|(_, s)| *s == PlanEntryStatus::Completed).count();
    let mut list = div()
        .flex()
        .flex_col()
        .gap_1()
        .px(px(12.))
        .py(px(10.))
        .rounded(px(CARD_RADIUS))
        .border_1()
        .border_color(theme.card_border)
        .bg(theme.card_bg)
        .text_size(px(13.))
        .child(
            div()
                .flex()
                .items_center()
                .gap_1p5()
                .pb_1()
                .child(icon(icons::LIST_FLAT, 14.).text_color(theme.description))
                .child(div().flex_1().font_weight(FontWeight::SEMIBOLD).child("Plan"))
                .child(div().text_size(px(12.)).text_color(theme.description).child(format!("{done}/{}", entries.len()))),
        );
    for (text, status) in entries {
        let (glyph, color): (&'static str, Hsla) = match status {
            PlanEntryStatus::Completed => (icons::PASS, theme.git_added.into()),
            PlanEntryStatus::InProgress => (icons::ARROW_RIGHT, theme.agent_accent.into()),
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

/// A `+n` / `−n` count on an edit (spec 14.2).
fn count_badge(text: String, fg: gpui::Rgba, bg: gpui::Rgba) -> impl IntoElement {
    div().flex_none().px(px(6.)).h(px(20.)).flex().items_center().rounded(px(6.)).border_1().border_color(Hsla::from(fg).opacity(0.35)).bg(bg).text_color(fg).text_size(px(12.)).child(text)
}

/// The markdown style of replies: the preview's, with inline code in `ui.inline_code` and no
/// background (spec 14.2).
fn agent_markdown_style(cx: &App) -> TextViewStyle {
    let mut style = crate::markdown_preview::markdown_style(cx);
    let theme = cx.global::<Theme>();
    style.inline_code = gpui::HighlightStyle { color: Some(theme.inline_code.into()), background_color: Some(gpui::transparent_black()), ..style.inline_code };
    style
}


/// `0:18`, `12:05`, `1:02:03`.
pub fn elapsed_label(ms: u64) -> String {
    let s = ms / 1000;
    match s / 3600 {
        0 => format!("{}:{:02}", s / 60, s % 60),
        h => format!("{h}:{:02}:{:02}", s / 60 % 60, s % 60),
    }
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

/// A line's mark in the thread's left column (`>`, `⏺`, `✻`), as Claude Code draws it.
fn marker(glyph: &'static str, color: gpui::Rgba, code_font: &SharedString) -> impl IntoElement {
    div()
        .flex_none()
        .w(px(MARKER_W))
        .h(px(LINE_HEIGHT))
        .flex()
        .items_center()
        .justify_center()
        .font_family(code_font.clone())
        .text_size(px(11.))
        .text_color(color)
        .child(glyph)
}

/// What came of a tool call, after a dim `⎿`.
fn result_line(content: impl IntoElement, theme: &Theme) -> impl IntoElement {
    div()
        .flex()
        .items_start()
        .min_w_0()
        .line_height(px(LINE_HEIGHT))
        .text_color(theme.description)
        .child(div().flex_none().w(px(RESULT_INDENT)).child("⎿"))
        .child(div().flex().flex_1().min_w_0().child(content))
}

/// A tool call's name and argument as Claude Code writes them: `Update(src/main.rs)`,
/// `Bash(cargo test)`, `Search(useSearch()`.
pub fn tool_label(tool: &Tool, cwd: &Path) -> (String, String) {
    let (name, arg) = tool_summary(tool, cwd);
    let name = match name.as_str() {
        "Edit" => "Update".to_string(),
        "Glob" | "Grep" => "Search".to_string(),
        _ => name,
    };
    (name, arg)
}

/// An edit's key in `AgentPanel::edit_lines`.
fn edit_key(path: &Path, old: Option<&str>, new: &str) -> u64 {
    use std::hash::{Hash, Hasher};
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    (path, old, new).hash(&mut hasher);
    hasher.finish()
}

/// Claude Code's summary of an edit: "Updated main.rs with 2 additions and 1 removal", or
/// "Wrote 20 lines to main.rs" for a new file.
pub fn edit_summary(name: &str, new_file: bool, added: usize, removed: usize) -> String {
    let plural = |n: usize, one: &str, many: &str| format!("{n} {}", if n == 1 { one } else { many });
    if new_file {
        return format!("Wrote {} to {name}", plural(added, "line", "lines"));
    }
    let mut parts = Vec::new();
    if added > 0 {
        parts.push(plural(added, "addition", "additions"));
    }
    if removed > 0 {
        parts.push(plural(removed, "removal", "removals"));
    }
    if parts.is_empty() {
        format!("Updated {name}")
    } else {
        format!("Updated {name} with {}", parts.join(" and "))
    }
}

/// An element id for a part of a thread's entry: `(thread, entry, part)`.
fn entry_id(kind: &str, thread: u64, entry: usize, part: usize) -> ElementId {
    ElementId::Name(format!("{kind}-{thread}-{entry}-{part}").into())
}

/// A reply's code blocks fold past this many lines.
const CODE_FOLD_LINES: usize = 12;
/// An edit changing up to this many lines shows at first; a larger one opens with a click.
const DIFF_FOLD_LINES: usize = 12;
/// Unchanged lines shown around an edit's changes, as Claude Code's terminal shows.
const DIFF_CONTEXT: usize = 3;
/// About one digit of the 12 px code font, for the line number column.
const DIGIT_WIDTH: f32 = 7.5;

/// One file of a tool call's edit, ready to draw.
struct EditView<'a> {
    path: &'a Path,
    old: Option<&'a str>,
    new: &'a str,
    rows: Vec<DiffLine>,
    /// The line its first row is on in the file; `None` while not known (no numbers).
    start: Option<usize>,
    new_file: bool,
    added: usize,
    removed: usize,
}
/// The width of the thread's left column of marks, and the gap after it.
const MARKER_W: f32 = 12.0;
const MARKER_GAP: f32 = 8.0;
/// A tool call's line height, which its marks are centred on.
const LINE_HEIGHT: f32 = 20.0;
/// Where a tool's result starts after its `⎿`.
const RESULT_INDENT: f32 = 22.0;
/// The most diff lines drawn for one file.
const DIFF_MAX_ROWS: usize = 400;
/// About 75 characters of 14 px text.
const REPLY_MAX_WIDTH: f32 = 640.0;
/// Corner radius of the thread's cards (tool calls, plan, running card).
const CARD_RADIUS: f32 = 10.0;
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

/// What a tool card says (spec 14.2): what was done (and, while running, being done), and the
/// file as name and folder, or the command or pattern.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CardText {
    pub verb: String,
    pub running: String,
    pub name: String,
    pub dir: String,
    /// `name` is a file (else a command, pattern or the like, drawn as code).
    pub file: bool,
}

pub fn tool_card(tool: &Tool, cwd: &Path) -> CardText {
    let (name, arg) = tool_summary(tool, cwd);
    let created = tool.diffs.first().is_some_and(|(_, old, _)| old.is_none());
    let (verb, running, file) = match name.as_str() {
        "Bash" => ("Ran", "Running", false),
        "Read" => ("Read file", "Reading", true),
        "Write" if created => ("Created file", "Creating", true),
        "Write" => ("Wrote file", "Writing", true),
        "Edit" if created => ("Created file", "Creating", true),
        "Edit" => ("Edited file", "Updating", true),
        "Delete" => ("Deleted", "Deleting", true),
        "Move" => ("Moved", "Moving", true),
        "Glob" => ("Found files", "Finding files", false),
        "Grep" => ("Grep search", "Searching", false),
        "Search" => ("Searched", "Searching", false),
        "Fetch" => ("Fetched", "Fetching", false),
        "Think" => ("Thought", "Thinking", false),
        "Plan" => ("Plan", "Planning", false),
        _ => return CardText { verb: name.clone(), running: name, name: arg, dir: String::new(), file: false },
    };
    let (name, dir) = if file && !arg.is_empty() { split_file(&arg) } else { (arg, String::new()) };
    let file = file && !name.is_empty();
    CardText { verb: verb.into(), running: running.into(), name, dir, file }
}

/// A path as its file name and its folder, the folder shortened from the left to its last two
/// parts (`…/search/components`).
fn split_file(path: &str) -> (String, String) {
    let path = Path::new(path);
    let name = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_else(|| path.display().to_string());
    let parts: Vec<String> = path.parent().into_iter().flat_map(|p| p.components()).map(|c| c.as_os_str().to_string_lossy().into_owned()).filter(|c| c != "/").collect();
    let dir = match parts.len() {
        0 => String::new(),
        1 | 2 => path.parent().map(|p| p.display().to_string()).unwrap_or_default(),
        n => format!("…/{}", parts[n - 2..].join("/")),
    };
    (name, dir)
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
    fn edits_are_summed_up_like_claude_code() {
        assert_eq!(edit_summary("main.rs", false, 2, 1), "Updated main.rs with 2 additions and 1 removal");
        assert_eq!(edit_summary("main.rs", false, 1, 0), "Updated main.rs with 1 addition");
        assert_eq!(edit_summary("main.rs", false, 0, 3), "Updated main.rs with 3 removals");
        assert_eq!(edit_summary("main.rs", true, 20, 0), "Wrote 20 lines to main.rs");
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

        // Drawn as Claude Code writes them: `Update(a)`, `Search(foo)`.
        let label = |t: Tool| tool_label(&t, cwd);
        assert_eq!(label(tool(ToolKind::Edit, "Edit", serde_json::json!({"file_path": "/p/a", "old_string": "x", "new_string": "y"}))), ("Update".into(), "a".into()));
        assert_eq!(label(tool(ToolKind::Search, "grep foo", serde_json::json!({"pattern": "foo"}))), ("Search".into(), "foo".into()));
        assert_eq!(label(tool(ToolKind::Execute, "cargo test", serde_json::json!({"command": "cargo test"}))), ("Bash".into(), "cargo test".into()));

        // The cards say what was done, the file as name and folder (spec 14.2).
        let card = |t: Tool| {
            let c = tool_card(&t, cwd);
            (c.verb, c.running, c.name, c.dir, c.file)
        };
        let deep = tool(ToolKind::Read, "Read", serde_json::json!({"file_path": "/p/src/features/search/components/SearchResults.tsx"}));
        assert_eq!(card(deep), ("Read file".into(), "Reading".into(), "SearchResults.tsx".into(), "…/search/components".into(), true));
        let mut new_file = tool(ToolKind::Edit, "Write", serde_json::json!({"file_path": "/p/src/hooks/use.ts", "content": "x"}));
        new_file.diffs = vec![(PathBuf::from("/p/src/hooks/use.ts"), None, "x".into())];
        assert_eq!(card(new_file), ("Created file".into(), "Creating".into(), "use.ts".into(), "src/hooks".into(), true));
        let edit = tool(ToolKind::Edit, "Edit", serde_json::json!({"file_path": "/p/a.rs", "old_string": "x", "new_string": "y"}));
        assert_eq!(card(edit), ("Edited file".into(), "Updating".into(), "a.rs".into(), String::new(), true));
        let grep = tool(ToolKind::Search, "grep", serde_json::json!({"pattern": "useSearch("}));
        assert_eq!(card(grep), ("Grep search".into(), "Searching".into(), "useSearch(".into(), String::new(), false));
        let other = tool(ToolKind::Other, "TodoWrite", serde_json::json!({}));
        assert_eq!(card(other).0, "TodoWrite");
    }

    #[test]
    fn chips_take_their_mention_out_and_the_timer_reads_as_minutes() {
        assert_eq!(without_mention("fix @src/a.rs and @b.md please", "src/a.rs"), "fix and @b.md please");
        assert_eq!(without_mention("@a.rs, then @a.rs", "a.rs"), ", then ");
        assert_eq!(without_mention("x@a.rs @a.rsx", "a.rs"), "x@a.rs @a.rsx", "only whole words");
        assert_eq!(elapsed_label(18_400), "0:18");
        assert_eq!(elapsed_label(725_000), "12:05");
        assert_eq!(elapsed_label(3_723_000), "1:02:03");
    }
}
