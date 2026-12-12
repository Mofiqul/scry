//! The agent panel (spec Article 14): threads with ACP agents, in the right card. Each thread runs
//! its agent through [`crate::acp_client`]; this file keeps what the agent said (as entries) and
//! draws it: replies as markdown, thinking, tool calls, plans, permission requests, and plans to
//! approve or edit (14.3).

use std::collections::HashSet;
use std::path::{Path, PathBuf};

use agent_client_protocol::v1::Responder;
use agent_client_protocol::v1::schema::{
    ContentBlock, PermissionOption, PermissionOptionKind, PlanEntryStatus, ReadTextFileResponse, RequestPermissionOutcome, RequestPermissionResponse,
    SelectedPermissionOutcome, SessionModeState, SessionUpdate, ToolCallContent, ToolCallStatus, ToolKind, WriteTextFileResponse,
};
use futures::StreamExt as _;
use futures::channel::mpsc::UnboundedSender;
use gpui::{
    AnyElement, App, ClipboardItem, Context, ElementId, Entity, FocusHandle, Focusable, FontWeight, Hsla, IntoElement, Render, ScrollHandle, SharedString, Task, WeakEntity, Window,
    div, prelude::*, px,
};
use gpui_kit::base::input::{InputEvent, Textarea, TextareaState};
use gpui_kit::component::text::{TextView, TextViewStyle};
use scry_core::agents::AgentSpec;
use scry_core::session::{AgentThreadState, SavedEntry};

use crate::acp_client::{self, AgentCommand, AgentEvent};
use crate::actions::{
    AcceptCompletion, ApproveAgentPlan, CancelAgentTurn, CopyAgentSelection, CompletionNext, CompletionPrevious, DismissCompletion, EditAgentPlan, NewAgentThread,
    SendAgentPrompt,
};
use crate::backend::Backend;
use crate::icons::{self, icon};
use crate::project::Project;
use crate::settings::Settings;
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
    next_id: u64,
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
    id: u64,
    agent: AgentSpec,
    /// The folder its session works in (a session can't move).
    cwd: PathBuf,
    title: String,
    pub entries: Vec<Entry>,
    pub status: Status,
    commands: Option<UnboundedSender<AgentCommand>>,
    modes: Option<SessionModeState>,
    /// Plan files the agent wrote (Claude Code's `~/.claude/plans/*.md`), newest last.
    plan_files: Vec<PathBuf>,
    /// A prompt to send when the turn ends (an edited plan the agent won't read itself).
    follow_up: Option<String>,
    /// The agent's `/` commands: name and description.
    pub slash_commands: Vec<(String, String)>,
    /// The agent's session, and whether the agent can load it again (Continue, 14.1).
    session_id: Option<String>,
    load_session: bool,
    /// Loading an earlier session: the agent replays it, which the thread already shows.
    replaying: bool,
    _events: Option<Task<()>>,
}

/// A thread as a title bar tab.
pub struct ThreadTab {
    pub agent: String,
    pub title: String,
    pub working: bool,
    pub active: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Status {
    /// Kept from an earlier launch: no agent yet; it starts (in its session) on the next prompt.
    Saved,
    Starting,
    Idle,
    Working,
    Ended(String),
}

pub enum Entry {
    User(String),
    Agent(String),
    Thought { text: String, open: bool },
    Tool(Tool),
    Plan(Vec<(String, PlanEntryStatus)>),
    Permission(Permission),
    Notice(String),
}

pub struct Tool {
    pub id: String,
    pub title: String,
    pub kind: ToolKind,
    pub status: ToolCallStatus,
    pub text: String,
    pub diffs: Vec<(PathBuf, Option<String>, String)>,
    pub raw_input: Option<serde_json::Value>,
    open: bool,
}

pub struct Permission {
    pub title: String,
    pub options: Vec<PermissionOption>,
    responder: Option<Responder<RequestPermissionResponse>>,
    /// The option chosen (its name), once answered.
    pub chosen: Option<String>,
    /// When this asks to leave planning: the plan.
    pub plan: Option<PlanRequest>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PlanRequest {
    pub text: String,
    /// The agent's own plan file, which it reads back when approved.
    pub agent_file: Option<PathBuf>,
    /// Where Scry wrote the plan for editing, once opened.
    pub scry_file: Option<PathBuf>,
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
            next_id: 1,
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
        };
        panel.resolve_agents(cx);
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

    // MARK: Kept across launches (14.1)

    /// The threads to keep, and the shown one.
    pub fn saved_threads(&self) -> (Vec<AgentThreadState>, Option<usize>) {
        let threads = self
            .threads
            .iter()
            .map(|t| AgentThreadState {
                agent: t.agent.name.clone(),
                cwd: t.cwd.clone(),
                title: t.title.clone(),
                session_id: t.session_id.clone(),
                load_session: t.load_session,
                entries: saved_entries(&t.entries),
            })
            .collect();
        (threads, self.active)
    }

    /// Shows threads kept from before; each agent starts again when its thread is next used.
    pub fn restore_threads(&mut self, saved: &[AgentThreadState], active: Option<usize>, cx: &mut Context<Self>) {
        if !self.threads.is_empty() || saved.is_empty() {
            return;
        }
        for state in saved {
            let id = self.next_id;
            self.next_id += 1;
            self.threads.push(Thread {
                id,
                agent: AgentSpec { name: state.agent.clone(), command: String::new(), args: Vec::new(), env: Vec::new() },
                cwd: state.cwd.clone(),
                title: state.title.clone(),
                entries: state.entries.iter().map(restored_entry).collect(),
                status: Status::Saved,
                commands: None,
                modes: None,
                plan_files: Vec::new(),
                follow_up: None,
                slash_commands: Vec::new(),
                session_id: state.session_id.clone(),
                load_session: state.load_session,
                replaying: false,
                _events: None,
            });
        }
        self.active = Some(active.filter(|a| *a < self.threads.len()).unwrap_or(self.threads.len() - 1));
        cx.notify();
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
                agent: t.agent.name.clone(),
                title: t.title.clone(),
                working: matches!(t.status, Status::Working | Status::Starting),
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

    /// Ends a thread: its agent stops.
    pub fn close_thread(&mut self, index: usize, cx: &mut Context<Self>) {
        if index >= self.threads.len() {
            return;
        }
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

    /// A thread showing `entries`, with no agent behind it.
    #[cfg(test)]
    pub fn show_entries(&mut self, entries: Vec<Entry>, cx: &mut Context<Self>) {
        let agent = AgentSpec { name: "Test".into(), command: "x".into(), args: vec![], env: vec![] };
        let mut thread = placeholder(&Thread { id: self.next_id, agent, cwd: self.cwd.clone(), title: String::new(), entries: Vec::new(), status: Status::Idle, commands: None, modes: None, plan_files: Vec::new(), follow_up: None, slash_commands: Vec::new(), session_id: None, load_session: false, replaying: false, _events: None });
        self.next_id += 1;
        thread.entries = entries;
        thread.status = Status::Idle;
        self.threads.push(thread);
        self.active = Some(self.threads.len() - 1);
        cx.notify();
    }

    pub fn thread(&self) -> Option<&Thread> {
        self.threads.get(self.active?)
    }

    fn thread_mut(&mut self) -> Option<&mut Thread> {
        self.threads.get_mut(self.active?)
    }

    // MARK: Threads

    /// Starts a thread with `agent`.
    pub fn new_thread(&mut self, agent: AgentSpec, window: &mut Window, cx: &mut Context<Self>) {
        let id = self.next_id;
        self.next_id += 1;
        self.last_agent = Some(agent.name.clone());
        self.menu = None;
        let mut thread = Thread {
            id,
            title: format!("New thread with {}", agent.name),
            agent: agent.clone(),
            cwd: self.cwd.clone(),
            entries: Vec::new(),
            status: Status::Starting,
            commands: None,
            modes: None,
            plan_files: Vec::new(),
            follow_up: None,
            slash_commands: Vec::new(),
            session_id: None,
            load_session: false,
            replaying: false,
            _events: None,
        };
        self.connect(&mut thread, None, window, cx);
        self.threads.push(thread);
        self.active = Some(self.threads.len() - 1);
        self.focus_prompt(window, cx);
        cx.notify();
    }

    /// Starts the thread's agent and listens to it; `resume` loads its earlier session.
    fn connect(&self, thread: &mut Thread, resume: Option<String>, window: &mut Window, cx: &mut Context<Self>) {
        let id = thread.id;
        // A kept thread names its agent: the one found by that name now.
        if let Some(found) = self.agents.as_ref().and_then(|agents| agents.iter().find(|a| a.name == thread.agent.name)) {
            thread.agent = found.clone();
        }
        if thread.agent.command.is_empty() {
            thread.status = Status::Ended(format!("{} isn't installed on this machine any more.", thread.agent.name));
            return;
        }
        thread.replaying = resume.is_some();
        match self.backend.at(thread.cwd.clone()).start_agent(&thread.agent) {
            Err(e) => thread.status = Status::Ended(e),
            Ok(process) => {
                thread.status = Status::Starting;
                let (commands, mut events) = acp_client::start(process, thread.cwd.clone(), resume);
                thread.commands = Some(commands);
                thread._events = Some(cx.spawn_in(window, async move |this, cx| {
                    while let Some(event) = events.next().await {
                        if this.update_in(cx, |this, window, cx| this.on_event(id, event, window, cx)).is_err() {
                            break;
                        }
                    }
                }));
            }
        }
    }

    /// Continue: an ended thread's agent starts again, in the same session when it can load it.
    fn continue_thread(&mut self, index: usize, window: &mut Window, cx: &mut Context<Self>) {
        let Some(mut thread) = self.threads.get_mut(index).map(|t| std::mem::replace(t, placeholder(t))) else { return };
        let resume = thread.session_id.clone().filter(|_| thread.load_session);
        if resume.is_none() {
            thread.entries.push(Entry::Notice(format!("{} can't continue its earlier session: this is a new one.", thread.agent.name)));
        }
        self.connect(&mut thread, resume, window, cx);
        self.threads[index] = thread;
        cx.notify();
    }

    fn index_of(&self, id: u64) -> Option<usize> {
        self.threads.iter().position(|t| t.id == id)
    }

    fn on_event(&mut self, id: u64, event: AgentEvent, window: &mut Window, cx: &mut Context<Self>) {
        let Some(index) = self.index_of(id) else { return };
        match event {
            AgentEvent::Ready { agent, modes, load_session, session_id } => {
                let thread = &mut self.threads[index];
                // A prompt sent while it started is already running.
                if thread.status == Status::Starting {
                    thread.status = Status::Idle;
                }
                thread.replaying = false;
                thread.modes = modes;
                thread.load_session = load_session;
                thread.session_id = Some(session_id);
                if let Some(name) = agent {
                    thread.title = format!("New thread with {name}");
                }
            }
            // What an agent replays while loading an earlier session, the thread already shows.
            AgentEvent::Update(update) if self.threads[index].replaying && is_transcript(&update) => {}
            AgentEvent::Update(update) => apply_update(&mut self.threads[index], update),
            AgentEvent::Permission { request, responder } => {
                let thread = &mut self.threads[index];
                let fields = &request.tool_call.fields;
                let title = fields.title.clone().or_else(|| thread_tool_title(thread, &request.tool_call.tool_call_id.0)).unwrap_or_else(|| "Permission".into());
                let content_text = fields.content.as_deref().map(content_text).unwrap_or_default();
                let raw = fields.raw_input.clone().or_else(|| thread_tool_raw(thread, &request.tool_call.tool_call_id.0));
                let plan = plan_request(fields.kind.as_ref(), raw.as_ref(), &content_text, &thread.plan_files);
                thread.entries.push(Entry::Permission(Permission { title, options: request.options, responder: Some(responder), chosen: None, plan }));
            }
            AgentEvent::ReadFile { request, responder } => {
                let text = self.read_for_agent(&request.path, cx);
                let _ = match text {
                    Ok(text) => responder.respond(ReadTextFileResponse::new(slice_lines(&text, request.line, request.limit))),
                    Err(e) => responder.respond_with_error(agent_client_protocol::Error::internal_error().data(e)),
                };
            }
            AgentEvent::WriteFile { request, responder } => {
                let result = self.write_for_agent(&request.path, &request.content, window, cx);
                let _ = match result {
                    Ok(()) => responder.respond(WriteTextFileResponse::new()),
                    Err(e) => responder.respond_with_error(agent_client_protocol::Error::internal_error().data(e)),
                };
            }
            AgentEvent::TurnEnded(result) => {
                let thread = &mut self.threads[index];
                if let Err(e) = result {
                    thread.entries.push(Entry::Notice(e));
                }
                thread.status = Status::Idle;
                if let Some(follow_up) = thread.follow_up.take() {
                    self.send_to(index, follow_up, cx);
                }
            }
            AgentEvent::Ended(why) => {
                let thread = &mut self.threads[index];
                thread.status = Status::Ended(why);
                thread.commands = None;
                for entry in &mut thread.entries {
                    if let Entry::Permission(permission) = entry {
                        permission.responder = None;
                    }
                }
            }
        }
        self.scroll.scroll_to_bottom();
        cx.notify();
    }

    fn send_to(&mut self, index: usize, text: String, cx: &mut Context<Self>) {
        let files = self.mentioned_files(&text);
        let thread = &mut self.threads[index];
        let Some(commands) = &thread.commands else { return };
        if thread.entries.iter().all(|e| !matches!(e, Entry::User(_))) {
            thread.title = text.lines().next().unwrap_or_default().chars().take(60).collect();
        }
        thread.entries.push(Entry::User(text.clone()));
        thread.status = Status::Working;
        let _ = commands.unbounded_send(AgentCommand::Prompt { text, files });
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
        match self.threads[index].status {
            Status::Working | Status::Ended(_) => return,
            // A kept thread: its agent starts, in its session, and takes the prompt once ready.
            Status::Saved => {
                if self.agents.is_none() {
                    return;
                }
                self.continue_thread(index, window, cx);
            }
            Status::Starting | Status::Idle => {}
        }
        self.prompt.update(cx, |p, cx| p.set_value("", window, cx));
        self.send_to(index, text, cx);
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
                    .map(|t| t.slash_commands.as_slice())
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
        if let Some(thread) = self.thread_mut()
            && thread.status == Status::Working
            && let Some(commands) = &thread.commands
        {
            let _ = commands.unbounded_send(AgentCommand::Cancel);
        }
        self.menu = None;
        cx.notify();
    }

    fn set_mode(&mut self, mode: String, cx: &mut Context<Self>) {
        if let Some(thread) = self.thread_mut() {
            if let Some(commands) = &thread.commands {
                let _ = commands.unbounded_send(AgentCommand::SetMode(mode.clone()));
            }
            if let Some(modes) = &mut thread.modes {
                modes.current_mode_id = mode.into();
            }
        }
        cx.notify();
    }

    // MARK: Permissions and plans (14.3)

    /// The thread's open plan request: its entry index.
    fn pending_plan(&self) -> Option<usize> {
        let thread = self.thread()?;
        thread.entries.iter().rposition(|e| matches!(e, Entry::Permission(p) if p.plan.is_some() && p.responder.is_some()))
    }

    fn answer(&mut self, entry: usize, option: usize, cx: &mut Context<Self>) {
        let Some(thread) = self.thread_mut() else { return };
        let Some(Entry::Permission(permission)) = thread.entries.get_mut(entry) else { return };
        let Some(responder) = permission.responder.take() else { return };
        let Some(chosen) = permission.options.get(option) else { return };
        permission.chosen = Some(chosen.name.clone());
        let outcome = RequestPermissionOutcome::Selected(SelectedPermissionOutcome::new(chosen.option_id.clone()));
        let _ = responder.respond(RequestPermissionResponse::new(outcome));
        thread.status = Status::Working;
        cx.notify();
    }

    fn option_of(&self, entry: usize, kinds: &[PermissionOptionKind]) -> Option<usize> {
        let Entry::Permission(permission) = self.thread()?.entries.get(entry)? else { return None };
        kinds.iter().find_map(|kind| permission.options.iter().position(|o| &o.kind == kind))
    }

    /// ⌘E: opens the plan in an editor pane beside the focused one.
    fn edit_plan(&mut self, _: &EditAgentPlan, window: &mut Window, cx: &mut Context<Self>) {
        let Some(entry) = self.pending_plan() else { return };
        let thread_id = self.thread().map(|t| t.id).unwrap_or_default();
        let plan = match self.thread().and_then(|t| t.entries.get(entry)) {
            Some(Entry::Permission(Permission { plan: Some(plan), .. })) => plan.clone(),
            _ => return,
        };
        let path = match (&plan.agent_file, &plan.scry_file) {
            (Some(file), _) | (None, Some(file)) => file.clone(),
            (None, None) => {
                let file = PathBuf::from(format!("/tmp/scry-plan-{}-{thread_id}.md", std::process::id()));
                let written = self.backend.write_atomic(&file, &plan.text);
                let Some(Entry::Permission(Permission { plan: Some(stored), .. })) = self.thread_mut().and_then(|t| t.entries.get_mut(entry)) else { return };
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
        let plan = match self.thread().and_then(|t| t.entries.get(entry)) {
            Some(Entry::Permission(Permission { plan: Some(plan), .. })) => Some(plan.clone()),
            _ => None,
        };
        if let Some(plan) = plan {
            let file = plan.agent_file.clone().or(plan.scry_file.clone());
            if let Some(file) = &file {
                self.project.update(cx, |project, cx| project.save_file_at(file, cx)).ok();
            }
            // A plan the agent won't read back: send the edited one after its turn.
            if plan.agent_file.is_none()
                && let Some(file) = plan.scry_file
                && let Ok(edited) = self.backend.read_text(&file)
                && edited.trim() != plan.text.trim()
                && let Some(thread) = self.thread_mut()
            {
                thread.follow_up = Some(format!("I edited your plan. Follow this version of it:\n\n{edited}"));
            }
        }
        self.answer(entry, option, cx);
    }

    // MARK: Files for the agent (14.2)

    fn read_for_agent(&self, path: &Path, cx: &App) -> Result<String, String> {
        if let Some(text) = self.project.upgrade().and_then(|p| p.read(cx).open_text_at(path, cx)) {
            return Ok(text);
        }
        self.backend.read_text(path).map_err(|e| format!("{e:?}"))
    }

    fn write_for_agent(&self, path: &Path, text: &str, window: &mut Window, cx: &mut App) -> Result<(), String> {
        self.backend.write_atomic(path, text).map_err(|e| e.to_string())?;
        if let Some(project) = self.project.upgrade() {
            project.update(cx, |project, cx| project.reload_file_at(path, window, cx));
        }
        Ok(())
    }
}

// MARK: Applying the agent's updates

/// Folds a session update into the thread: chunks extend the last reply or thought, tool calls
/// are added and updated in place, the plan replaces the last one.
pub fn apply_update(thread: &mut Thread, update: SessionUpdate) {
    match update {
        SessionUpdate::AgentMessageChunk(chunk) => {
            let text = block_text(&chunk.content);
            match thread.entries.last_mut() {
                Some(Entry::Agent(existing)) => existing.push_str(&text),
                _ => thread.entries.push(Entry::Agent(text)),
            }
        }
        SessionUpdate::AgentThoughtChunk(chunk) => {
            let text = block_text(&chunk.content);
            match thread.entries.last_mut() {
                Some(Entry::Thought { text: existing, .. }) => existing.push_str(&text),
                _ => thread.entries.push(Entry::Thought { text, open: false }),
            }
        }
        SessionUpdate::UserMessageChunk(chunk) => {
            let text = block_text(&chunk.content);
            match thread.entries.last_mut() {
                Some(Entry::User(existing)) => existing.push_str(&text),
                _ => thread.entries.push(Entry::User(text)),
            }
        }
        SessionUpdate::ToolCall(call) => {
            let mut tool = Tool {
                id: call.tool_call_id.0.to_string(),
                title: call.title,
                kind: call.kind,
                status: call.status,
                text: String::new(),
                diffs: Vec::new(),
                raw_input: call.raw_input,
                open: false,
            };
            set_content(&mut tool, &call.content);
            note_plan_file(thread, &tool);
            thread.entries.push(Entry::Tool(tool));
        }
        SessionUpdate::ToolCallUpdate(update) => {
            let id = update.tool_call_id.0.to_string();
            let fields = update.fields;
            let Some(tool) = thread.entries.iter_mut().rev().find_map(|e| match e {
                Entry::Tool(tool) if tool.id == id => Some(tool),
                _ => None,
            }) else {
                return;
            };
            if let Some(title) = fields.title {
                tool.title = title;
            }
            if let Some(kind) = fields.kind {
                tool.kind = kind;
            }
            if let Some(status) = fields.status {
                tool.status = status;
            }
            if let Some(raw) = fields.raw_input {
                tool.raw_input = Some(raw);
            }
            if let Some(content) = fields.content {
                set_content(tool, &content);
            }
            let snapshot = Tool { id: tool.id.clone(), title: String::new(), kind: tool.kind.clone(), status: tool.status.clone(), text: String::new(), diffs: Vec::new(), raw_input: tool.raw_input.clone(), open: false };
            note_plan_file(thread, &snapshot);
        }
        SessionUpdate::Plan(plan) => {
            let entries = plan.entries.into_iter().map(|e| (e.content, e.status)).collect();
            match thread.entries.last_mut() {
                Some(Entry::Plan(existing)) => *existing = entries,
                _ => thread.entries.push(Entry::Plan(entries)),
            }
        }
        SessionUpdate::AvailableCommandsUpdate(update) => {
            thread.slash_commands = update.available_commands.into_iter().map(|c| (c.name, c.description)).collect();
        }
        SessionUpdate::CurrentModeUpdate(update) => {
            if let Some(modes) = &mut thread.modes {
                modes.current_mode_id = update.current_mode_id;
            }
        }
        SessionUpdate::SessionInfoUpdate(info) => {
            if let Some(Some(title)) = serde_json::to_value(&info).ok().map(|v| v.get("title").and_then(|t| t.as_str()).map(str::to_string)) {
                thread.title = title;
            }
        }
        _ => {}
    }
}

/// Whether an update is part of the conversation (what a loaded session replays), rather than
/// the agent's commands or mode.
fn is_transcript(update: &SessionUpdate) -> bool {
    matches!(
        update,
        SessionUpdate::UserMessageChunk(_) | SessionUpdate::AgentMessageChunk(_) | SessionUpdate::AgentThoughtChunk(_) | SessionUpdate::ToolCall(_) | SessionUpdate::ToolCallUpdate(_) | SessionUpdate::Plan(_)
    )
}

/// A kept thread keeps its last this-many entries, each cut to this many characters.
const SAVED_ENTRIES: usize = 300;
const SAVED_CHARS: usize = 20_000;

/// A transcript as kept: what was said and the tool calls; plans and answered questions are left
/// out (they were for then).
pub fn saved_entries(entries: &[Entry]) -> Vec<SavedEntry> {
    let cut = |text: &str| text.chars().take(SAVED_CHARS).collect::<String>();
    let name = |value: serde_json::Result<serde_json::Value>| value.ok().and_then(|v| v.as_str().map(str::to_string)).unwrap_or_default();
    let saved: Vec<SavedEntry> = entries
        .iter()
        .filter_map(|entry| {
            Some(match entry {
                Entry::User(text) => SavedEntry::User { text: cut(text) },
                Entry::Agent(text) => SavedEntry::Agent { text: cut(text) },
                Entry::Thought { text, .. } => SavedEntry::Thought { text: cut(text) },
                Entry::Tool(tool) => SavedEntry::Tool {
                    title: tool.title.clone(),
                    kind: name(serde_json::to_value(tool.kind)),
                    status: name(serde_json::to_value(tool.status)),
                    text: cut(&tool.text),
                    raw_input: tool.raw_input.as_ref().map(|raw| raw.to_string()),
                },
                Entry::Notice(text) => SavedEntry::Notice { text: cut(text) },
                Entry::Plan(_) | Entry::Permission(_) => return None,
            })
        })
        .collect();
    let skip = saved.len().saturating_sub(SAVED_ENTRIES);
    saved.into_iter().skip(skip).collect()
}

pub fn restored_entry(saved: &SavedEntry) -> Entry {
    match saved {
        SavedEntry::User { text } => Entry::User(text.clone()),
        SavedEntry::Agent { text } => Entry::Agent(text.clone()),
        SavedEntry::Thought { text } => Entry::Thought { text: text.clone(), open: false },
        SavedEntry::Tool { title, kind, status, text, raw_input } => Entry::Tool(Tool {
            id: String::new(),
            title: title.clone(),
            kind: serde_json::from_value(serde_json::Value::String(kind.clone())).unwrap_or(ToolKind::Other),
            status: serde_json::from_value(serde_json::Value::String(status.clone())).unwrap_or(ToolCallStatus::Completed),
            text: text.clone(),
            diffs: Vec::new(),
            raw_input: raw_input.as_deref().and_then(|raw| serde_json::from_str(raw).ok()),
            open: false,
        }),
        SavedEntry::Notice { text } => Entry::Notice(text.clone()),
    }
}

fn set_content(tool: &mut Tool, content: &[ToolCallContent]) {
    tool.text = content_text(content);
    tool.diffs = content
        .iter()
        .filter_map(|c| match c {
            ToolCallContent::Diff(diff) => Some((diff.path.clone(), diff.old_text.clone(), diff.new_text.clone())),
            _ => None,
        })
        .collect();
}

fn content_text(content: &[ToolCallContent]) -> String {
    content
        .iter()
        .filter_map(|c| match c {
            ToolCallContent::Content(content) => Some(block_text(&content.content)),
            _ => None,
        })
        .collect::<Vec<_>>()
        .join("\n")
}

fn block_text(block: &ContentBlock) -> String {
    match block {
        ContentBlock::Text(text) => text.text.clone(),
        ContentBlock::ResourceLink(link) => format!("[{}]({})", link.name, link.uri),
        ContentBlock::Image(_) => "[image]".into(),
        _ => String::new(),
    }
}

/// Remembers a markdown file the agent writes under a `plans` folder (Claude Code's plan file).
fn note_plan_file(thread: &mut Thread, tool: &Tool) {
    if !matches!(tool.kind, ToolKind::Edit) {
        return;
    }
    let Some(path) = tool.raw_input.as_ref().and_then(|raw| ["file_path", "filePath", "path"].iter().find_map(|k| raw.get(k)?.as_str())) else { return };
    if is_plan_path(path) {
        let path = PathBuf::from(path);
        thread.plan_files.retain(|p| p != &path);
        thread.plan_files.push(path);
    }
}

fn is_plan_path(path: &str) -> bool {
    path.ends_with(".md") && path.contains("/plans/")
}

fn thread_tool_title(thread: &Thread, id: &str) -> Option<String> {
    thread.entries.iter().rev().find_map(|e| match e {
        Entry::Tool(tool) if tool.id == id => Some(tool.title.clone()),
        _ => None,
    })
}

fn thread_tool_raw(thread: &Thread, id: &str) -> Option<serde_json::Value> {
    thread.entries.iter().rev().find_map(|e| match e {
        Entry::Tool(tool) if tool.id == id => tool.raw_input.clone(),
        _ => None,
    })
}

/// Whether a permission request asks to leave planning, and its plan (14.3): a `plan` in the
/// tool's input (Claude's `ExitPlanMode`), or a mode switch carrying text. The agent's own plan
/// file is the one named in the input, else the last one it wrote.
pub fn plan_request(kind: Option<&ToolKind>, raw: Option<&serde_json::Value>, content_text: &str, plan_files: &[PathBuf]) -> Option<PlanRequest> {
    let named = raw.and_then(|raw| ["planFilePath", "plan_file_path", "planFile"].iter().find_map(|k| raw.get(k)?.as_str())).map(PathBuf::from);
    let text = raw.and_then(|raw| raw.get("plan")?.as_str().map(str::to_string)).or_else(|| {
        (matches!(kind, Some(ToolKind::SwitchMode)) && !content_text.trim().is_empty()).then(|| content_text.to_string())
    })?;
    let agent_file = named.or_else(|| plan_files.last().cloned());
    Some(PlanRequest { text, agent_file, scry_file: None })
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

/// `limit` lines from 1-based `line` (ACP's `fs/read_text_file`).
pub fn slice_lines(text: &str, line: Option<u32>, limit: Option<u32>) -> String {
    if line.is_none() && limit.is_none() {
        return text.to_string();
    }
    let skip = line.map_or(0, |l| l.saturating_sub(1) as usize);
    let lines = text.split_inclusive('\n').skip(skip);
    match limit {
        Some(limit) => lines.take(limit as usize).collect(),
        None => lines.collect(),
    }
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
        for (i, entry) in thread.entries.iter().enumerate() {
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
                Entry::Thought { text, open } => self.render_thought(thread.id, i, text, *open, &style, theme, cx),
                Entry::Tool(tool) => self.render_tool(thread.id, i, tool, &thread.cwd, &code_font, theme, cx),
                Entry::Plan(entries) => render_plan(entries, theme),
                Entry::Permission(permission) => self.render_permission(thread.id, i, permission, &style, theme, cx),
                Entry::Notice(text) => div().text_size(px(12.)).text_color(theme.git_deleted).child(text.clone()).into_any_element(),
            });
        }
        match &thread.status {
            Status::Starting => body = body.child(div().text_color(theme.description).child(format!("Starting {}…", thread.agent.name))),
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
                        .child(div().text_color(theme.git_deleted).child(format!("{} ended", thread.agent.name)))
                        .child(div().font_family(code_font.clone()).text_color(theme.description).child(why.clone()))
                        .child(
                            div().flex().child(
                                pill_button(("agent-continue", thread.id as usize), "Continue", None, true, theme)
                                    .on_click(cx.listener(move |this, _, window, cx| this.continue_thread(index, window, cx))),
                            ),
                        ),
                )
            }
            Status::Saved => {
                let note = if thread.load_session && thread.session_id.is_some() {
                    format!("{} picks this conversation up again when you send a message.", thread.agent.name)
                } else {
                    format!("{} starts a new session when you send a message (it can't reload this one).", thread.agent.name)
                };
                body = body.child(div().text_size(px(12.)).text_color(theme.description).child(note))
            }
            Status::Idle => {}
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
                    .on_click(cx.listener(move |this, _, _, cx| {
                        if let Some(Entry::Thought { open, .. }) = this.thread_mut().and_then(|t| t.entries.get_mut(i)) {
                            *open = !*open;
                        }
                        cx.notify();
                    })),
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
    fn render_tool(&self, thread: u64, i: usize, tool: &Tool, cwd: &Path, code_font: &SharedString, theme: &Theme, cx: &mut Context<Self>) -> AnyElement {
        let dot: Hsla = match tool.status {
            ToolCallStatus::Completed => theme.git_added.into(),
            ToolCallStatus::Failed => theme.git_deleted.into(),
            _ => theme.description.into(),
        };
        let running = matches!(tool.status, ToolCallStatus::InProgress | ToolCallStatus::Pending);
        let (name, arg) = tool_summary(tool, cwd);
        let open = tool.open;
        let group = SharedString::from(format!("tool-{thread}-{i}"));
        let toggle = move |this: &mut Self, cx: &mut Context<Self>| {
            if let Some(Entry::Tool(tool)) = this.thread_mut().and_then(|t| t.entries.get_mut(i)) {
                tool.open = !tool.open;
            }
            cx.notify();
        };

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
        let has_result = !tool.text.is_empty() || !tool.diffs.is_empty();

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
        let waiting = permission.responder.is_some();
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
        let modes = self.thread().and_then(|t| t.modes.clone());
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

/// An empty stand-in while a thread is taken out to restart it.
fn placeholder(thread: &Thread) -> Thread {
    Thread {
        id: thread.id,
        agent: thread.agent.clone(),
        cwd: thread.cwd.clone(),
        title: String::new(),
        entries: Vec::new(),
        status: Status::Starting,
        commands: None,
        modes: None,
        plan_files: Vec::new(),
        follow_up: None,
        slash_commands: Vec::new(),
        session_id: None,
        load_session: false,
        replaying: false,
        _events: None,
    }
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
    use agent_client_protocol::v1::schema::{ContentChunk, Plan, PlanEntry, PlanEntryPriority, TextContent, ToolCall, ToolCallUpdate, ToolCallUpdateFields};

    fn thread() -> Thread {
        Thread {
            id: 1,
            agent: AgentSpec { name: "Claude".into(), command: "x".into(), args: vec![], env: vec![] },
            cwd: PathBuf::from("/p"),
            title: String::new(),
            entries: Vec::new(),
            status: Status::Idle,
            commands: None,
            modes: None,
            plan_files: Vec::new(),
            follow_up: None,
            slash_commands: Vec::new(),
            session_id: None,
            load_session: false,
            replaying: false,
            _events: None,
        }
    }

    fn chunk(text: &str) -> ContentChunk {
        ContentChunk::new(ContentBlock::Text(TextContent::new(text)))
    }

    #[test]
    fn replies_stream_into_one_entry_and_tools_update_in_place() {
        let mut t = thread();
        apply_update(&mut t, SessionUpdate::AgentThoughtChunk(chunk("hmm ")));
        apply_update(&mut t, SessionUpdate::AgentThoughtChunk(chunk("ok")));
        apply_update(&mut t, SessionUpdate::AgentMessageChunk(chunk("# Hi\n")));
        apply_update(&mut t, SessionUpdate::AgentMessageChunk(chunk("there")));
        assert!(matches!(&t.entries[0], Entry::Thought { text, .. } if text == "hmm ok"));
        assert!(matches!(&t.entries[1], Entry::Agent(text) if text == "# Hi\nthere"));

        apply_update(&mut t, SessionUpdate::ToolCall(ToolCall::new("t1", "Read file").kind(ToolKind::Read)));
        apply_update(&mut t, SessionUpdate::ToolCallUpdate(ToolCallUpdate::new("t1", ToolCallUpdateFields::new().status(ToolCallStatus::Completed))));
        assert!(matches!(&t.entries[2], Entry::Tool(tool) if tool.status == ToolCallStatus::Completed && tool.title == "Read file"));

        // A new reply after a tool call starts a new entry; plans replace the latest one.
        apply_update(&mut t, SessionUpdate::AgentMessageChunk(chunk("done")));
        assert_eq!(t.entries.len(), 4);
        let plan = |status| Plan::new(vec![PlanEntry::new("step", PlanEntryPriority::Medium, status)]);
        apply_update(&mut t, SessionUpdate::Plan(plan(PlanEntryStatus::Pending)));
        apply_update(&mut t, SessionUpdate::Plan(plan(PlanEntryStatus::Completed)));
        assert_eq!(t.entries.len(), 5);
        assert!(matches!(&t.entries[4], Entry::Plan(entries) if entries[0].1 == PlanEntryStatus::Completed));
    }

    #[test]
    fn plans_are_found_with_the_agents_own_file() {
        let mut t = thread();
        // Claude Code writes its plan file, then asks to leave planning with the plan.
        let write = ToolCall::new("w", "Write").kind(ToolKind::Edit).raw_input(serde_json::json!({"file_path": "/Users/me/.claude/plans/plan.md", "content": "x"}));
        apply_update(&mut t, SessionUpdate::ToolCall(write));
        assert_eq!(t.plan_files, [PathBuf::from("/Users/me/.claude/plans/plan.md")]);

        let raw = serde_json::json!({"plan": "# Plan\n1. do it"});
        let plan = plan_request(Some(&ToolKind::SwitchMode), Some(&raw), "", &t.plan_files).unwrap();
        assert_eq!(plan.text, "# Plan\n1. do it");
        assert_eq!(plan.agent_file, Some(PathBuf::from("/Users/me/.claude/plans/plan.md")));

        // A file named in the request wins; an agent with no file gets Scry's.
        let raw = serde_json::json!({"plan": "p", "planFilePath": "/tmp/p.md"});
        assert_eq!(plan_request(None, Some(&raw), "", &t.plan_files).unwrap().agent_file, Some(PathBuf::from("/tmp/p.md")));
        assert_eq!(plan_request(Some(&ToolKind::SwitchMode), None, "the plan", &[]).unwrap(), PlanRequest { text: "the plan".into(), agent_file: None, scry_file: None });

        // Not a plan: an ordinary permission.
        assert!(plan_request(Some(&ToolKind::Execute), Some(&serde_json::json!({"command": "ls"})), "", &[]).is_none());
    }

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
    fn file_reads_take_line_and_limit() {
        let text = "a\nb\nc\nd\n";
        assert_eq!(slice_lines(text, None, None), text);
        assert_eq!(slice_lines(text, Some(2), Some(2)), "b\nc\n");
        assert_eq!(slice_lines(text, Some(3), None), "c\nd\n");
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
            raw_input: Some(raw),
            open: false,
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

    #[test]
    fn a_kept_transcript_reads_back_as_it_was() {
        let tool = Tool {
            id: "t".into(),
            title: "Run".into(),
            kind: ToolKind::Execute,
            status: ToolCallStatus::Failed,
            text: "out".into(),
            diffs: Vec::new(),
            raw_input: Some(serde_json::json!({"command": "ls"})),
            open: true,
        };
        let entries = vec![Entry::User("u".into()), Entry::Agent("a".into()), Entry::Thought { text: "t".into(), open: true }, Entry::Tool(tool), Entry::Plan(Vec::new()), Entry::Notice("n".into())];
        let saved = saved_entries(&entries);
        assert_eq!(saved.len(), 5, "plans are left out");
        let back: Vec<Entry> = saved.iter().map(restored_entry).collect();
        assert!(matches!(&back[3], Entry::Tool(t) if t.kind == ToolKind::Execute && t.status == ToolCallStatus::Failed && t.text == "out" && t.raw_input == Some(serde_json::json!({"command": "ls"}))));
        assert!(matches!(&back[4], Entry::Notice(n) if n == "n"));
        // Only the last ones are kept.
        let many: Vec<Entry> = (0..SAVED_ENTRIES + 5).map(|i| Entry::User(i.to_string())).collect();
        let kept = saved_entries(&many);
        assert_eq!((kept.len(), &kept[0]), (SAVED_ENTRIES, &SavedEntry::User { text: "5".into() }));
    }
}
