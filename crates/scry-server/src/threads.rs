//! Agent threads on the server (client-server.md 4.9): each thread's ACP agent, its transcript,
//! and the clients attached to it. Every change to a transcript is made here as a [`Change`],
//! applied, and sent to the attached clients, which apply the same change; so a client that
//! attaches later gets the transcript as it is, and then each change after it.
//!
//! Threads belong to the server, like terminals: a client going away leaves them working. They're
//! kept in `threads/<id>.json` (written half a second after a change) and come back, saved,
//! after the server restarts.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, Weak, mpsc};
use std::time::Duration;

use agent_client_protocol::v1::Responder;
use agent_client_protocol::v1::schema::{
    CreateTerminalResponse, KillTerminalResponse, ReadTextFileResponse, ReleaseTerminalResponse, RequestPermissionOutcome, RequestPermissionResponse,
    SelectedPermissionOutcome, TerminalExitStatus, TerminalId, TerminalOutputResponse, WaitForTerminalExitResponse, WriteTextFileResponse,
};
use futures::StreamExt as _;
use futures::channel::mpsc::{UnboundedReceiver, UnboundedSender};
use scry_core::agents::AgentSpec;
use scry_core::file_ops;
use scry_core::session::AgentThreadState;
use scry_core::transcript::{Change, ThreadStatus, Transcript, is_replayed, slice_lines};
use scry_proto::{Event, Frame, ServerMessage, ThreadInfo, ThreadSnapshot};
use serde::{Deserialize, Serialize};

use crate::acp::{AgentCommand, AgentEvent, Process, Session, TerminalCall};
use crate::terminal::{AgentRun, ExitStatus, TerminalHandle};
use crate::{Outbox, Shared};

/// How long after a change a thread is written.
const SAVE_DELAY: Duration = Duration::from_millis(500);
/// The size an agent's terminal starts at, until a client shows it and resizes it.
const AGENT_TERMINAL_SIZE: (u16, u16) = (120, 30);

pub(crate) struct Threads {
    /// Where threads are kept (none: in memory only, for tests).
    dir: Option<PathBuf>,
    map: Mutex<HashMap<u64, Arc<Thread>>>,
    /// The agents `resolve_agents` last found; threads start theirs by name.
    agents: Mutex<Option<Vec<AgentSpec>>>,
    /// Thread ids to write, to the keeper thread.
    save: Mutex<Option<mpsc::Sender<u64>>>,
    /// Held while a thread's file is written or removed.
    files: Mutex<()>,
    /// Each agent's process, by name, while a thread holds it (one per agent, 4.9).
    processes: Mutex<HashMap<String, Weak<Process>>>,
}

struct Thread {
    id: u64,
    root: PathBuf,
    cwd: PathBuf,
    /// Its agent, by name.
    agent: String,
    state: Mutex<State>,
}

struct State {
    transcript: Transcript,
    status: ThreadStatus,
    session_id: Option<String>,
    load_session: bool,
    /// Loading an earlier session: the agent replays it, which the transcript already has.
    replaying: bool,
    /// Counts the agent's runs; events from an earlier run (stopped, or restarted) are ignored.
    run: u64,
    commands: Option<UnboundedSender<AgentCommand>>,
    /// Its agent's process, shared with the agent's other threads.
    process: Option<Arc<Process>>,
    /// The agent's permission requests still waiting, by request id.
    responders: HashMap<u64, Responder<RequestPermissionResponse>>,
    next_request: u64,
    /// A prompt to send when the turn ends (`after_turn`).
    follow_up: Option<(String, Vec<PathBuf>)>,
    /// Attached clients, by connection id.
    subscribers: HashMap<u64, Outbox>,
    /// The terminals its agent made (`terminal/create`), kept until the thread closes.
    terminals: Vec<u64>,
}

/// A thread as kept on disk.
#[derive(Serialize, Deserialize)]
struct Kept {
    id: u64,
    root: PathBuf,
    #[serde(flatten)]
    thread: AgentThreadState,
}

impl Threads {
    /// The threads kept in `dir`, and the highest id among them.
    pub(crate) fn load(dir: Option<PathBuf>) -> (Threads, u64) {
        let mut map = HashMap::new();
        let mut max_id = 0;
        if let Some(read) = dir.as_ref().and_then(|dir| std::fs::read_dir(dir).ok()) {
            for entry in read.flatten() {
                let path = entry.path();
                if path.extension().is_none_or(|e| e != "json") {
                    continue;
                }
                let Some(kept) = std::fs::read_to_string(&path).ok().and_then(|text| serde_json::from_str::<Kept>(&text).ok()) else { continue };
                max_id = max_id.max(kept.id);
                let mut state = State::new(Transcript::restored(&kept.thread.title, &kept.thread.entries));
                state.status = ThreadStatus::Saved;
                state.session_id = kept.thread.session_id;
                state.load_session = kept.thread.load_session;
                map.insert(kept.id, Arc::new(Thread { id: kept.id, root: kept.root, cwd: kept.thread.cwd, agent: kept.thread.agent, state: Mutex::new(state) }));
            }
        }
        let threads = Threads { dir, map: Mutex::new(map), agents: Mutex::default(), save: Mutex::default(), files: Mutex::default(), processes: Mutex::default() };
        (threads, max_id)
    }

    /// Starts the thread that writes threads after a change.
    pub(crate) fn start_keeper(shared: &Arc<Shared>) {
        if shared.threads.dir.is_none() {
            return;
        }
        let (tx, rx) = mpsc::channel::<u64>();
        *shared.threads.save.lock().unwrap() = Some(tx);
        let shared = Arc::downgrade(shared);
        let _ = std::thread::Builder::new().name("scry-server-threads".into()).spawn(move || {
            while let Ok(first) = rx.recv() {
                std::thread::sleep(SAVE_DELAY);
                let mut ids = vec![first];
                ids.extend(rx.try_iter());
                ids.sort_unstable();
                ids.dedup();
                let Some(shared) = shared.upgrade() else { return };
                for id in ids {
                    shared.threads.write(id);
                }
            }
        });
    }

    /// Keeps the agents a client found, by name: a newer one of a name replaces the older, and
    /// agents another client found stay startable (clients' configs can differ).
    pub(crate) fn remember_agents(&self, agents: &[AgentSpec]) {
        let mut known = self.agents.lock().unwrap();
        let known = known.get_or_insert_with(Vec::new);
        for agent in agents {
            known.retain(|a| a.name != agent.name);
            known.push(agent.clone());
        }
    }

    /// The agent named `name`, among those last found (looked for now if never).
    fn agent(&self, name: &str) -> Option<AgentSpec> {
        let mut agents = self.agents.lock().unwrap();
        let agents = agents.get_or_insert_with(|| scry_core::agents::resolve_here(&[]));
        agents.iter().find(|a| a.name == name && !a.command.is_empty()).cloned()
    }

    fn get(&self, id: u64) -> Result<Arc<Thread>, String> {
        self.map.lock().unwrap().get(&id).cloned().ok_or_else(|| format!("no thread {id}"))
    }

    /// Every thread, for `Welcome`.
    pub(crate) fn list(&self) -> Vec<ThreadInfo> {
        let threads: Vec<Arc<Thread>> = self.map.lock().unwrap().values().cloned().collect();
        let mut list: Vec<ThreadInfo> = threads.iter().map(|t| t.info(&t.state.lock().unwrap())).collect();
        list.sort_by_key(|t| t.id);
        list
    }

    /// Whether an agent is working (the server doesn't idle out then, 5.2).
    pub(crate) fn busy(&self) -> bool {
        let threads: Vec<Arc<Thread>> = self.map.lock().unwrap().values().cloned().collect();
        threads.iter().any(|t| t.state.lock().unwrap().status.is_busy())
    }

    /// A client went away: it's no longer attached to anything.
    pub(crate) fn detach(&self, connection: u64) {
        let threads: Vec<Arc<Thread>> = self.map.lock().unwrap().values().cloned().collect();
        for thread in threads {
            thread.state.lock().unwrap().subscribers.remove(&connection);
        }
    }

    /// The server is stopping: every thread is written, and every agent stopped.
    pub(crate) fn shut_down(&self) {
        let threads: Vec<Arc<Thread>> = self.map.lock().unwrap().values().cloned().collect();
        for thread in &threads {
            self.write(thread.id);
            let mut state = thread.state.lock().unwrap();
            state.run += 1;
            state.commands = None;
            state.responders.clear();
            if let Some(process) = state.process.take() {
                process.kill();
            }
        }
    }

    /// Opens a session for a thread on the agent's process, started if none runs (or its spec
    /// changed since: new threads get the new one).
    fn open(&self, spec: &AgentSpec, cwd: &Path, resume: Option<String>) -> Result<(Arc<Process>, Session), String> {
        let mut processes = self.processes.lock().unwrap();
        processes.retain(|_, p| p.strong_count() > 0);
        if let Some(process) = processes.get(&spec.name).and_then(Weak::upgrade).filter(|p| p.spec() == spec)
            && let Some(session) = process.open(cwd, resume.clone())
        {
            return Ok((process, session));
        }
        let process = Process::spawn(spec, cwd)?;
        let session = process.open(cwd, resume).ok_or_else(|| "The agent exited as it started.".to_string())?;
        processes.insert(spec.name.clone(), Arc::downgrade(&process));
        Ok((process, session))
    }

    fn saved_later(&self, id: u64) {
        if let Some(save) = &*self.save.lock().unwrap() {
            let _ = save.send(id);
        }
    }

    fn write(&self, id: u64) {
        let Some(dir) = &self.dir else { return };
        let _files = self.files.lock().unwrap();
        let Ok(thread) = self.get(id) else { return };
        let kept = {
            let state = thread.state.lock().unwrap();
            Kept {
                id,
                root: thread.root.clone(),
                thread: AgentThreadState {
                    agent: thread.agent.clone(),
                    cwd: thread.cwd.clone(),
                    title: state.transcript.title.clone(),
                    session_id: state.session_id.clone(),
                    load_session: state.load_session,
                    entries: state.transcript.saved(),
                },
            }
        };
        if let Ok(text) = serde_json::to_string(&kept) {
            let _ = crate::write_file(&dir.join(format!("{id}.json")), &text);
        }
    }

    fn forget(&self, id: u64) {
        self.map.lock().unwrap().remove(&id);
        if let Some(dir) = &self.dir {
            let _files = self.files.lock().unwrap();
            let _ = std::fs::remove_file(dir.join(format!("{id}.json")));
        }
    }
}

impl Thread {
    fn info(&self, state: &State) -> ThreadInfo {
        ThreadInfo { id: self.id, root: self.root.clone(), agent: self.agent.clone(), title: state.transcript.title.clone(), status: state.status.clone() }
    }
}

impl State {
    fn new(transcript: Transcript) -> State {
        State {
            transcript,
            status: ThreadStatus::Starting,
            session_id: None,
            load_session: false,
            replaying: false,
            run: 0,
            commands: None,
            process: None,
            responders: HashMap::new(),
            next_request: 1,
            follow_up: None,
            subscribers: HashMap::new(),
            terminals: Vec::new(),
        }
    }

    /// Makes a change and sends it to the attached clients.
    fn emit(&mut self, id: u64, change: Change) {
        self.transcript.change(&change);
        self.subscribers.retain(|_, outbox| outbox.event(Event::ThreadChanged { id, change: Box::new(change.clone()) }));
    }

    fn set_status(&mut self, id: u64, status: ThreadStatus) {
        self.status = status;
        let event = Event::ThreadStatus { id, status: self.status.clone(), load_session: self.load_session };
        self.subscribers.retain(|_, outbox| outbox.event(event.clone()));
    }

    fn send_prompt(&mut self, id: u64, text: String, files: Vec<PathBuf>) {
        self.emit(id, Change::Prompt { text: text.clone(), at: Some(scry_core::transcript::now_ms()) });
        if let Some(commands) = &self.commands {
            let _ = commands.unbounded_send(AgentCommand::Prompt { text, files });
        }
        self.set_status(id, ThreadStatus::Working);
    }

    /// Ends the thread's session: a turn running is cancelled, and what it asked is answered
    /// cancelled. Its agent's process ends if no other thread holds it.
    fn stop_agent(&mut self, id: u64) {
        self.run += 1;
        self.commands = None;
        self.follow_up = None;
        for (_, responder) in self.responders.drain() {
            let _ = responder.respond(RequestPermissionResponse::new(RequestPermissionOutcome::Cancelled));
        }
        self.process = None;
        self.emit(id, Change::End);
    }
}

// MARK: Requests (4.9)

/// `thread_new`: a thread with the agent named `agent`, started.
pub(crate) fn new_thread(shared: &Arc<Shared>, root: PathBuf, cwd: PathBuf, agent: String) -> Result<u64, String> {
    let id = shared.next_id();
    let state = State::new(Transcript { title: format!("New thread with {agent}"), ..Transcript::default() });
    let thread = Arc::new(Thread { id, root, cwd, agent, state: Mutex::new(state) });
    shared.threads.map.lock().unwrap().insert(id, thread.clone());
    {
        let mut state = thread.state.lock().unwrap();
        connect(shared, &thread, &mut state, false);
        shared.broadcast(Event::ThreadOpened { thread: thread.info(&state) });
    }
    shared.threads.saved_later(id);
    shared.notify();
    Ok(id)
}

/// `thread_attach`: answers with the snapshot itself, then the thread's events follow, with
/// nothing lost between (the snapshot and the subscription happen under one lock).
pub(crate) fn attach(shared: &Shared, connection: u64, outbox: &Outbox, request_id: u64, id: u64) -> Result<(), String> {
    let thread = shared.threads.get(id)?;
    let mut state = thread.state.lock().unwrap();
    let snapshot = ThreadSnapshot { info: thread.info(&state), cwd: thread.cwd.clone(), load_session: state.load_session, transcript: state.transcript.clone() };
    let result = serde_json::to_value(&snapshot).map_err(|e| e.to_string());
    outbox.send(Frame::message(&ServerMessage::Response { id: request_id, result }));
    state.subscribers.insert(connection, outbox.clone());
    Ok(())
}

/// `thread_prompt`.
pub(crate) fn prompt(shared: &Arc<Shared>, id: u64, text: String, files: Vec<PathBuf>, after_turn: bool) -> Result<(), String> {
    let thread = shared.threads.get(id)?;
    let mut state = thread.state.lock().unwrap();
    match state.status {
        ThreadStatus::Working if after_turn => state.follow_up = Some((text, files)),
        ThreadStatus::Working => return Err("The agent is still working on the last prompt.".into()),
        ThreadStatus::Starting | ThreadStatus::Idle => state.send_prompt(id, text, files),
        // A kept or ended thread: its agent starts (in its session when it can), and the prompt
        // goes once it's ready.
        ThreadStatus::Saved | ThreadStatus::Ended(_) => {
            connect(shared, &thread, &mut state, true);
            if state.status == ThreadStatus::Starting {
                state.send_prompt(id, text, files);
            }
        }
    }
    drop(state);
    shared.threads.saved_later(id);
    shared.notify();
    Ok(())
}

/// `thread_start`: Continue.
pub(crate) fn start(shared: &Arc<Shared>, id: u64) -> Result<(), String> {
    let thread = shared.threads.get(id)?;
    let mut state = thread.state.lock().unwrap();
    if matches!(state.status, ThreadStatus::Saved | ThreadStatus::Ended(_)) {
        connect(shared, &thread, &mut state, true);
    }
    drop(state);
    shared.notify();
    Ok(())
}

pub(crate) fn cancel(shared: &Shared, id: u64) -> Result<(), String> {
    let thread = shared.threads.get(id)?;
    let state = thread.state.lock().unwrap();
    if state.status == ThreadStatus::Working
        && let Some(commands) = &state.commands
    {
        let _ = commands.unbounded_send(AgentCommand::Cancel);
    }
    Ok(())
}

pub(crate) fn set_mode(shared: &Shared, id: u64, mode: String) -> Result<(), String> {
    let thread = shared.threads.get(id)?;
    let mut state = thread.state.lock().unwrap();
    if let Some(commands) = &state.commands {
        let _ = commands.unbounded_send(AgentCommand::SetMode(mode.clone()));
    }
    state.emit(id, Change::SetMode { mode });
    Ok(())
}

/// `thread_answer`: the first answer to a request wins.
pub(crate) fn answer(shared: &Shared, id: u64, request: u64, option: usize) -> Result<(), String> {
    let thread = shared.threads.get(id)?;
    let mut state = thread.state.lock().unwrap();
    let option_id = match state.transcript.permission(request) {
        Some(permission) if permission.pending => permission.options.get(option).map(|o| o.option_id.clone()).ok_or("no such option")?,
        Some(_) => return Err("That was answered already.".into()),
        None => return Err(format!("no request {request}")),
    };
    state.emit(id, Change::Answer { request, option });
    if let Some(responder) = state.responders.remove(&request) {
        let outcome = RequestPermissionOutcome::Selected(SelectedPermissionOutcome::new(option_id));
        let _ = responder.respond(RequestPermissionResponse::new(outcome));
    }
    if state.status == ThreadStatus::Idle {
        state.set_status(id, ThreadStatus::Working);
    }
    drop(state);
    shared.threads.saved_later(id);
    Ok(())
}

/// `thread_stop`: its agent ends; the thread is kept, saved.
pub(crate) fn stop(shared: &Shared, id: u64) -> Result<(), String> {
    let thread = shared.threads.get(id)?;
    let mut state = thread.state.lock().unwrap();
    state.stop_agent(id);
    state.set_status(id, ThreadStatus::Saved);
    kill_terminals(shared, &state.terminals, false);
    drop(state);
    shared.threads.saved_later(id);
    shared.notify();
    Ok(())
}

/// `thread_close`: its agent ends and the thread is forgotten.
pub(crate) fn close(shared: &Shared, id: u64) -> Result<(), String> {
    let thread = shared.threads.get(id)?;
    shared.threads.forget(id);
    let mut state = thread.state.lock().unwrap();
    state.stop_agent(id);
    kill_terminals(shared, &std::mem::take(&mut state.terminals), true);
    drop(state);
    shared.broadcast(Event::ThreadClosed { id });
    shared.notify();
    Ok(())
}

/// `thread_import`: threads a client kept from before (saved; their agents start on the next
/// prompt).
pub(crate) fn import(shared: &Arc<Shared>, root: PathBuf, threads: Vec<AgentThreadState>) -> Vec<u64> {
    threads
        .into_iter()
        .map(|kept| {
            let id = shared.next_id();
            let mut state = State::new(Transcript::restored(&kept.title, &kept.entries));
            state.status = ThreadStatus::Saved;
            state.session_id = kept.session_id;
            state.load_session = kept.load_session;
            // Layouts older than a thread's folder being kept have none: the project's then.
            let cwd = if kept.cwd.as_os_str().is_empty() { root.clone() } else { kept.cwd };
            let thread = Arc::new(Thread { id, root: root.clone(), cwd, agent: kept.agent, state: Mutex::new(state) });
            let info = thread.info(&thread.state.lock().unwrap());
            shared.threads.map.lock().unwrap().insert(id, thread);
            shared.broadcast(Event::ThreadOpened { thread: info });
            shared.threads.saved_later(id);
            id
        })
        .collect()
}

// MARK: The agent

/// Starts the thread's agent; `continuing` a kept or ended thread loads its session when the
/// agent can (else says it's a new one).
fn connect(shared: &Arc<Shared>, thread: &Arc<Thread>, state: &mut State, continuing: bool) {
    let id = thread.id;
    let resume = continuing.then(|| state.session_id.clone().filter(|_| state.load_session)).flatten();
    if continuing && resume.is_none() && !state.transcript.entries.is_empty() {
        state.emit(id, Change::Notice { text: format!("{} can't continue its earlier session: this is a new one.", thread.agent) });
    }
    let Some(spec) = shared.threads.agent(&thread.agent) else {
        state.set_status(id, ThreadStatus::Ended(format!("{} isn't installed on this machine any more.", thread.agent)));
        return;
    };
    state.run += 1;
    match shared.threads.open(&spec, &thread.cwd, resume.clone()) {
        Err(e) => state.set_status(id, ThreadStatus::Ended(e)),
        Ok((process, session)) => {
            state.commands = Some(session.commands);
            state.process = Some(process);
            state.replaying = resume.is_some();
            state.set_status(id, ThreadStatus::Starting);
            let (shared, thread, run) = (Arc::downgrade(shared), thread.clone(), state.run);
            let mut events = session.events;
            let _ = std::thread::Builder::new().name(format!("scry-server-thread-{id}")).spawn(move || pump(shared, thread, run, &mut events));
        }
    }
}

/// Applies what the agent does, until it ends.
fn pump(shared: Weak<Shared>, thread: Arc<Thread>, run: u64, events: &mut UnboundedReceiver<AgentEvent>) {
    while let Some(event) = futures::executor::block_on(events.next()) {
        let Some(shared) = shared.upgrade() else { return };
        on_event(&shared, &thread, run, event);
        shared.threads.saved_later(thread.id);
    }
}

fn on_event(shared: &Arc<Shared>, thread: &Thread, run: u64, event: AgentEvent) {
    let id = thread.id;
    // Files are answered from the server's buffers and disk, whatever the thread's state.
    let event = match event {
        AgentEvent::ReadFile { request, responder } => {
            let _ = match read_for_agent(shared, &request.path) {
                Ok(text) => responder.respond(ReadTextFileResponse::new(slice_lines(&text, request.line, request.limit))),
                Err(e) => responder.respond_with_error(agent_client_protocol::Error::internal_error().data(e)),
            };
            return;
        }
        AgentEvent::WriteFile { request, responder } => {
            let _ = match write_for_agent(shared, &request.path, &request.content) {
                Ok(()) => responder.respond(WriteTextFileResponse::new()),
                Err(e) => responder.respond_with_error(agent_client_protocol::Error::internal_error().data(e)),
            };
            return;
        }
        AgentEvent::Terminal(call) => return terminal_call(shared, thread, call),
        event => event,
    };
    let mut state = thread.state.lock().unwrap();
    if state.run != run {
        return;
    }
    match event {
        AgentEvent::Ready { agent, load_session, session_id, modes } => {
            state.replaying = false;
            state.load_session = load_session;
            state.session_id = Some(session_id);
            state.emit(id, Change::Ready { agent, modes });
            // A prompt sent while it started is already running.
            let status = if state.status == ThreadStatus::Starting { ThreadStatus::Idle } else { state.status.clone() };
            state.set_status(id, status);
        }
        // What an agent replays while loading an earlier session, the transcript already has.
        AgentEvent::Update(update) if state.replaying && is_replayed(&update) => {}
        AgentEvent::Update(update) => state.emit(id, Change::Update { update }),
        AgentEvent::Permission { request, responder } => {
            let number = state.next_request;
            state.next_request += 1;
            state.responders.insert(number, responder);
            state.emit(id, Change::Ask { request: number, asked: request });
        }
        AgentEvent::TurnEnded(result) => {
            if let Err(text) = result {
                state.emit(id, Change::Notice { text });
            }
            state.set_status(id, ThreadStatus::Idle);
            if let Some((text, files)) = state.follow_up.take() {
                state.send_prompt(id, text, files);
            }
        }
        AgentEvent::Ended(why) => {
            state.commands = None;
            state.process = None;
            state.responders.clear();
            state.emit(id, Change::End);
            state.set_status(id, ThreadStatus::Ended(why));
            kill_terminals(shared, &state.terminals, false);
            drop(state);
            shared.notify();
        }
        AgentEvent::ReadFile { .. } | AgentEvent::WriteFile { .. } | AgentEvent::Terminal(_) => unreachable!("answered above"),
    }
}

/// `fs/read_text_file`: the unsaved text when there is some (4.6), else the file.
fn read_for_agent(shared: &Shared, path: &Path) -> Result<String, String> {
    if let Some(text) = shared.buffers.lock().unwrap().get(path) {
        return Ok(text.clone());
    }
    file_ops::read_text(path).map_err(|e| format!("{e:?}"))
}

/// `fs/write_text_file`: the file is written and its unsaved text dropped; every client hears,
/// so open tabs reload.
fn write_for_agent(shared: &Shared, path: &Path, text: &str) -> Result<(), String> {
    file_ops::write_atomic(path, text).map_err(|e| e.to_string())?;
    shared.buffers.lock().unwrap().remove(path);
    shared.notify();
    shared.broadcast(Event::FileWritten { path: path.to_path_buf() });
    Ok(())
}

// MARK: Terminals (`terminal/*`, 4.9)

/// Answers an agent's terminal request. Waiting for an exit gets its own thread, so the agent's
/// other events go on meanwhile.
fn terminal_call(shared: &Arc<Shared>, thread: &Thread, call: TerminalCall) {
    let error = |e: String| agent_client_protocol::Error::internal_error().data(e);
    let _ = match call {
        TerminalCall::Create(request, responder) => {
            let env: Vec<(String, String)> = request.env.into_iter().map(|v| (v.name, v.value)).collect();
            let cwd = request.cwd.unwrap_or_else(|| thread.cwd.clone());
            let run = AgentRun { thread: thread.id, program: &request.command, args: &request.args, env: &env, output_limit: request.output_byte_limit };
            match create_terminal(shared, thread, &cwd, run) {
                Ok(id) => responder.respond(CreateTerminalResponse::new(TerminalId::new(id.to_string()))),
                Err(e) => responder.respond_with_error(error(e)),
            }
        }
        TerminalCall::Output(request, responder) => match terminal_of(shared, thread, &request.terminal_id).and_then(|t| t.output()) {
            Ok(output) => responder.respond(TerminalOutputResponse::new(output.text, output.truncated).exit_status(output.exit.map(exit_status))),
            Err(e) => responder.respond_with_error(error(e)),
        },
        TerminalCall::WaitForExit(request, responder) => match terminal_of(shared, thread, &request.terminal_id) {
            Ok(terminal) => {
                std::thread::spawn(move || {
                    let _ = match terminal.wait_for_exit() {
                        Ok(status) => responder.respond(WaitForTerminalExitResponse::new(exit_status(status))),
                        Err(e) => responder.respond_with_error(error(e)),
                    };
                });
                Ok(())
            }
            Err(e) => responder.respond_with_error(error(e)),
        },
        // Killed, it stays (ended) for the thread to show; released, too, until the thread closes.
        TerminalCall::Kill(request, responder) => match terminal_of(shared, thread, &request.terminal_id) {
            Ok(terminal) => {
                terminal.kill();
                responder.respond(KillTerminalResponse::new())
            }
            Err(e) => responder.respond_with_error(error(e)),
        },
        TerminalCall::Release(request, responder) => match terminal_of(shared, thread, &request.terminal_id) {
            Ok(terminal) => {
                terminal.kill();
                responder.respond(ReleaseTerminalResponse::new())
            }
            Err(e) => responder.respond_with_error(error(e)),
        },
    };
}

/// Starts an agent's command in a server terminal under the thread's project (4.7), the thread's.
fn create_terminal(shared: &Arc<Shared>, thread: &Thread, cwd: &Path, run: AgentRun) -> Result<u64, String> {
    let id = shared.next_id();
    let weak = Arc::downgrade(shared);
    let on_exit = move || {
        if let Some(shared) = weak.upgrade() {
            shared.notify();
        }
    };
    let terminal = TerminalHandle::run(id, &thread.root, cwd, AGENT_TERMINAL_SIZE, run, on_exit)?;
    shared.terminals.lock().unwrap().insert(id, Arc::new(terminal));
    thread.state.lock().unwrap().terminals.push(id);
    shared.notify();
    Ok(id)
}

/// The thread's terminal of that id (an agent only reaches its own thread's).
fn terminal_of(shared: &Shared, thread: &Thread, id: &TerminalId) -> Result<Arc<TerminalHandle>, String> {
    let missing = || format!("no terminal {}", id.0);
    let id: u64 = id.0.parse().map_err(|_| missing())?;
    if !thread.state.lock().unwrap().terminals.contains(&id) {
        return Err(missing());
    }
    shared.terminals.lock().unwrap().get(&id).cloned().ok_or_else(missing)
}

/// Stops a thread's terminals that still run; `forget` lets go of them too (the thread closed).
fn kill_terminals(shared: &Shared, ids: &[u64], forget: bool) {
    let mut terminals = shared.terminals.lock().unwrap();
    for id in ids {
        let terminal = if forget { terminals.remove(id) } else { terminals.get(id).cloned() };
        if let Some(terminal) = terminal.filter(|t| t.running()) {
            terminal.kill();
        }
    }
    drop(terminals);
    shared.notify();
}

fn exit_status(status: ExitStatus) -> TerminalExitStatus {
    TerminalExitStatus::new().exit_code(status.code).signal(status.signal)
}
