//! ACP agent processes on the server (client-server.md 4.9). One process per agent serves all its
//! threads, each an ACP session on it: the process is started once, initialized, and each thread
//! opens a [`Session`] on it, whose events come out on the session's own channel (routed by ACP
//! session id) and which takes [`AgentCommand`]s. Requests the agent makes of us (permissions,
//! files) carry their `Responder`. The process ends when the last thread holding it lets go, and
//! when it exits every session on it hears why.

use std::collections::HashMap;
use std::io::{BufRead as _, Read as _, Write as _};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use agent_client_protocol::schema::ProtocolVersion;
use agent_client_protocol::v1::schema::{
    CancelNotification, ClientCapabilities, ContentBlock, CreateTerminalRequest, CreateTerminalResponse, FileSystemCapabilities, InitializeRequest, KillTerminalRequest,
    KillTerminalResponse, LoadSessionRequest, NewSessionRequest, PromptRequest, ReadTextFileRequest, ReadTextFileResponse, ReleaseTerminalRequest, ReleaseTerminalResponse,
    RequestPermissionRequest, RequestPermissionResponse, ResourceLink, SessionId, SessionModeState, SessionNotification, SessionUpdate, SetSessionModeRequest, StopReason,
    TerminalOutputRequest, TerminalOutputResponse, TextContent, WaitForTerminalExitRequest, WaitForTerminalExitResponse, WriteTextFileRequest, WriteTextFileResponse,
};
use agent_client_protocol::v1::{ConnectionTo, Responder};
use agent_client_protocol::{Agent, Client, Lines};
use futures::channel::mpsc::{UnboundedReceiver, UnboundedSender, unbounded};
use futures::channel::oneshot;
use futures::FutureExt as _;
use futures::{SinkExt as _, StreamExt as _};
use scry_core::agents::AgentSpec;

/// What the agent did in a session.
pub enum AgentEvent {
    /// In a session: the agent's own name, whether it can load sessions later, the session, and
    /// its modes.
    Ready { agent: Option<String>, load_session: bool, session_id: String, modes: Option<SessionModeState> },
    Update(SessionUpdate),
    Permission { request: RequestPermissionRequest, responder: Responder<RequestPermissionResponse> },
    ReadFile { request: ReadTextFileRequest, responder: Responder<ReadTextFileResponse> },
    WriteFile { request: WriteTextFileRequest, responder: Responder<WriteTextFileResponse> },
    Terminal(TerminalCall),
    /// A prompt's turn ended: why, or the error.
    TurnEnded(Result<StopReason, String>),
    /// The session can't go on: the process exited or failed (with the last lines of its
    /// stderr), or the session couldn't be made.
    Ended(String),
}

/// The agent's `terminal/*` requests (4.9).
pub enum TerminalCall {
    Create(CreateTerminalRequest, Responder<CreateTerminalResponse>),
    Output(TerminalOutputRequest, Responder<TerminalOutputResponse>),
    WaitForExit(WaitForTerminalExitRequest, Responder<WaitForTerminalExitResponse>),
    Kill(KillTerminalRequest, Responder<KillTerminalResponse>),
    Release(ReleaseTerminalRequest, Responder<ReleaseTerminalResponse>),
}

/// What a thread asks of its session. Dropping the sender lets the session go (a turn still
/// running is cancelled).
pub enum AgentCommand {
    /// The text, and the files it mentions (sent as links beside it, scry.md 14.2).
    Prompt { text: String, files: Vec<PathBuf> },
    Cancel,
    SetMode(String),
}

/// Stops a running agent: kills its process (also when dropped).
struct Stopper(Arc<Mutex<Option<Child>>>);

impl Stopper {
    fn kill(&self) {
        if let Some(mut child) = self.0.lock().unwrap().take() {
            let _ = child.kill();
            let _ = child.wait();
        }
    }
}

impl Drop for Stopper {
    fn drop(&mut self) {
        self.kill();
    }
}

/// A session a thread opened: commands in, events out.
pub struct Session {
    pub commands: UnboundedSender<AgentCommand>,
    pub events: UnboundedReceiver<AgentEvent>,
}

/// A session being opened, to the process's connection.
struct Open {
    cwd: PathBuf,
    resume: Option<String>,
    commands: UnboundedReceiver<AgentCommand>,
    events: UnboundedSender<AgentEvent>,
}

/// Where what the agent says goes: each session's channel, by ACP session id.
#[derive(Default)]
struct Router {
    /// The process has ended: no more sessions open on it.
    ended: bool,
    /// Every session's channel, from when it's opened (they all hear when the process ends).
    all: Vec<UnboundedSender<AgentEvent>>,
    by_session: HashMap<String, UnboundedSender<AgentEvent>>,
    /// Updates for a session whose `session/new` answer hasn't been taken yet.
    early: Vec<(String, SessionUpdate)>,
}

impl Router {
    fn sender(&self, session: &SessionId) -> Option<&UnboundedSender<AgentEvent>> {
        self.by_session.get(session.0.as_ref())
    }

    /// Hands a request to its session's thread, or answers that there's no such session.
    fn forward<R: agent_client_protocol::JsonRpcResponse>(&self, session: &SessionId, responder: Responder<R>, event: impl FnOnce(Responder<R>) -> AgentEvent) {
        match self.sender(session) {
            Some(sender) => drop(sender.unbounded_send(event(responder))),
            None => drop(responder.respond_with_error(agent_client_protocol::Error::invalid_params().data("no such session"))),
        }
    }

    fn forget(&mut self, events: &UnboundedSender<AgentEvent>) {
        self.all.retain(|s| !s.same_receiver(events));
        self.by_session.retain(|_, s| !s.same_receiver(events));
    }
}

/// One agent's process and its ACP connection; it's killed when dropped.
pub struct Process {
    spec: AgentSpec,
    opens: UnboundedSender<Open>,
    router: Arc<Mutex<Router>>,
    stopper: Stopper,
}

impl Process {
    /// Starts `spec` in `cwd` (the folder of the thread that first needs it) and talks ACP to it.
    pub fn spawn(spec: &AgentSpec, cwd: &Path) -> Result<Arc<Process>, String> {
        let mut child = Command::new(&spec.command)
            .args(&spec.args)
            .envs(scry_core::agents::environment(spec))
            .current_dir(cwd)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .map_err(|e| format!("couldn't start {}: {e}", spec.command))?;
        let reader = child.stdout.take().expect("piped stdout");
        let writer = child.stdin.take().expect("piped stdin");
        let tail = Arc::new(Mutex::new(String::new()));
        if let Some(mut stderr) = child.stderr.take() {
            let tail = tail.clone();
            std::thread::spawn(move || {
                let mut buf = [0u8; 4096];
                while let Ok(n) = stderr.read(&mut buf) {
                    if n == 0 {
                        break;
                    }
                    let mut tail = tail.lock().unwrap();
                    tail.push_str(&String::from_utf8_lossy(&buf[..n]));
                    if tail.len() > 4000 {
                        let cut = (tail.len() - 2000..tail.len()).find(|&i| tail.is_char_boundary(i)).unwrap_or(tail.len());
                        tail.drain(..cut);
                    }
                }
            });
        }
        let child = Arc::new(Mutex::new(Some(child)));
        let process = child.clone();
        let router = Arc::new(Mutex::new(Router::default()));
        let (open_tx, open_rx) = unbounded::<Open>();
        let routes = router.clone();
        std::thread::Builder::new()
            .name(format!("scry-server-acp-{}", spec.name))
            .spawn(move || {
                let result = futures::executor::block_on(run(Box::new(reader), Box::new(writer), routes.clone(), open_rx));
                // The connection is over: make sure the process is too, then say why.
                Stopper(process).kill();
                std::thread::sleep(std::time::Duration::from_millis(100));
                let why = result.err().unwrap_or_default();
                let tail = tail.lock().unwrap().clone();
                let tail = tail.lines().rev().take(8).collect::<Vec<_>>().into_iter().rev().collect::<Vec<_>>().join("\n");
                let message = match (why.is_empty(), tail.trim().is_empty()) {
                    (true, true) => "The agent exited.".to_string(),
                    (true, false) => tail,
                    (false, true) => why,
                    (false, false) => format!("{why}\n{tail}"),
                };
                let mut router = routes.lock().unwrap();
                router.ended = true;
                router.by_session.clear();
                for session in router.all.drain(..) {
                    let _ = session.unbounded_send(AgentEvent::Ended(message.clone()));
                }
            })
            .map_err(|e| e.to_string())?;
        Ok(Arc::new(Process { spec: spec.clone(), opens: open_tx, router, stopper: Stopper(child) }))
    }

    pub fn spec(&self) -> &AgentSpec {
        &self.spec
    }

    /// Opens a session in `cwd` (loading `resume` when the agent can, else a new one); none once
    /// the process has ended.
    pub fn open(&self, cwd: &Path, resume: Option<String>) -> Option<Session> {
        let mut router = self.router.lock().unwrap();
        if router.ended {
            return None;
        }
        let (command_tx, command_rx) = unbounded::<AgentCommand>();
        let (event_tx, event_rx) = unbounded::<AgentEvent>();
        router.all.retain(|s| !s.is_closed());
        router.all.push(event_tx.clone());
        self.opens.unbounded_send(Open { cwd: cwd.to_path_buf(), resume, commands: command_rx, events: event_tx }).ok()?;
        Some(Session { commands: command_tx, events: event_rx })
    }

    /// Kills the process now (the server is stopping).
    pub fn kill(&self) {
        self.stopper.kill();
    }
}

/// Newline-delimited JSON over the agent's stdio, pumped by two threads (the stdio is blocking);
/// `closed` fires when the agent's output ends.
fn transport(
    reader: Box<dyn std::io::Read + Send>,
    mut writer: Box<dyn std::io::Write + Send>,
    closed: oneshot::Sender<()>,
) -> Lines<impl futures::Sink<String, Error = std::io::Error>, impl futures::Stream<Item = std::io::Result<String>>> {
    let (in_tx, in_rx) = unbounded::<std::io::Result<String>>();
    std::thread::spawn(move || {
        let _closed = closed;
        let mut reader = std::io::BufReader::new(reader);
        let mut line = String::new();
        loop {
            line.clear();
            match reader.read_line(&mut line) {
                Ok(0) => break,
                Ok(_) => {
                    let text = line.trim_end_matches(['\n', '\r']).to_string();
                    if !text.is_empty() && in_tx.unbounded_send(Ok(text)).is_err() {
                        break;
                    }
                }
                Err(e) => {
                    let _ = in_tx.unbounded_send(Err(e));
                    break;
                }
            }
        }
    });
    let (out_tx, mut out_rx) = unbounded::<String>();
    std::thread::spawn(move || {
        while let Some(line) = futures::executor::block_on(out_rx.next()) {
            if writer.write_all(line.as_bytes()).and_then(|_| writer.write_all(b"\n")).and_then(|_| writer.flush()).is_err() {
                break;
            }
        }
    });
    Lines::new(out_tx.sink_map_err(|_| std::io::Error::other("the agent's input closed")), in_rx)
}

async fn run(reader: Box<dyn std::io::Read + Send>, writer: Box<dyn std::io::Write + Send>, router: Arc<Mutex<Router>>, mut opens: UnboundedReceiver<Open>) -> Result<(), String> {
    let (updates, permissions, reads, writes) = (router.clone(), router.clone(), router.clone(), router.clone());
    let (creates, outputs, waits, kills, releases) = (router.clone(), router.clone(), router.clone(), router.clone(), router.clone());
    let (closed_tx, closed) = oneshot::channel::<()>();
    let mut closed = closed.fuse();
    Client
        .v1()
        .name("scry")
        .on_receive_notification(
            async move |notification: SessionNotification, _cx| {
                let mut router = updates.lock().unwrap();
                match router.sender(&notification.session_id) {
                    Some(session) => drop(session.unbounded_send(AgentEvent::Update(notification.update))),
                    None if router.early.len() < 200 => router.early.push((notification.session_id.0.to_string(), notification.update)),
                    None => {}
                }
                Ok(())
            },
            agent_client_protocol::on_receive_notification!(),
        )
        .on_receive_request(
            async move |request: RequestPermissionRequest, responder: Responder<RequestPermissionResponse>, _cx| {
                let session = request.session_id.clone();
                permissions.lock().unwrap().forward(&session, responder, |responder| AgentEvent::Permission { request, responder });
                Ok(())
            },
            agent_client_protocol::on_receive_request!(),
        )
        .on_receive_request(
            async move |request: ReadTextFileRequest, responder: Responder<ReadTextFileResponse>, _cx| {
                let session = request.session_id.clone();
                reads.lock().unwrap().forward(&session, responder, |responder| AgentEvent::ReadFile { request, responder });
                Ok(())
            },
            agent_client_protocol::on_receive_request!(),
        )
        .on_receive_request(
            async move |request: WriteTextFileRequest, responder: Responder<WriteTextFileResponse>, _cx| {
                let session = request.session_id.clone();
                writes.lock().unwrap().forward(&session, responder, |responder| AgentEvent::WriteFile { request, responder });
                Ok(())
            },
            agent_client_protocol::on_receive_request!(),
        )
        .on_receive_request(
            async move |request: CreateTerminalRequest, responder: Responder<CreateTerminalResponse>, _cx| {
                let session = request.session_id.clone();
                creates.lock().unwrap().forward(&session, responder, |responder| AgentEvent::Terminal(TerminalCall::Create(request, responder)));
                Ok(())
            },
            agent_client_protocol::on_receive_request!(),
        )
        .on_receive_request(
            async move |request: TerminalOutputRequest, responder: Responder<TerminalOutputResponse>, _cx| {
                let session = request.session_id.clone();
                outputs.lock().unwrap().forward(&session, responder, |responder| AgentEvent::Terminal(TerminalCall::Output(request, responder)));
                Ok(())
            },
            agent_client_protocol::on_receive_request!(),
        )
        .on_receive_request(
            async move |request: WaitForTerminalExitRequest, responder: Responder<WaitForTerminalExitResponse>, _cx| {
                let session = request.session_id.clone();
                waits.lock().unwrap().forward(&session, responder, |responder| AgentEvent::Terminal(TerminalCall::WaitForExit(request, responder)));
                Ok(())
            },
            agent_client_protocol::on_receive_request!(),
        )
        .on_receive_request(
            async move |request: KillTerminalRequest, responder: Responder<KillTerminalResponse>, _cx| {
                let session = request.session_id.clone();
                kills.lock().unwrap().forward(&session, responder, |responder| AgentEvent::Terminal(TerminalCall::Kill(request, responder)));
                Ok(())
            },
            agent_client_protocol::on_receive_request!(),
        )
        .on_receive_request(
            async move |request: ReleaseTerminalRequest, responder: Responder<ReleaseTerminalResponse>, _cx| {
                let session = request.session_id.clone();
                releases.lock().unwrap().forward(&session, responder, |responder| AgentEvent::Terminal(TerminalCall::Release(request, responder)));
                Ok(())
            },
            agent_client_protocol::on_receive_request!(),
        )
        .connect_with(transport(reader, writer, closed_tx), async move |connection: ConnectionTo<Agent>| {
            let capabilities = ClientCapabilities::new().fs(FileSystemCapabilities::new().read_text_file(true).write_text_file(true)).terminal(true);
            let init = connection.send_request(InitializeRequest::new(ProtocolVersion::V1).client_capabilities(capabilities)).block_task().await?;
            let load_session = init.agent_capabilities.load_session;
            let agent = init.agent_info.as_ref().map(|info| info.title.clone().unwrap_or_else(|| info.name.clone()));
            // Each thread's session runs beside the others until its thread lets go of it, or the
            // agent's output ends (it exited).
            loop {
                let open = futures::select! {
                    open = opens.next() => open,
                    _ = closed => None,
                };
                let Some(open) = open else { break };
                let (connection, router, agent) = (connection.clone(), router.clone(), agent.clone());
                connection.clone().spawn(async move {
                    session(connection, router.clone(), agent, load_session, open).await;
                    Ok(())
                })?;
            }
            Ok(())
        })
        .await
        .map_err(|e| e.to_string())
}

/// One thread's session: made (or loaded), then driven by its commands until the thread lets go.
async fn session(connection: ConnectionTo<Agent>, router: Arc<Mutex<Router>>, agent: Option<String>, load_session: bool, open: Open) {
    let Open { cwd, resume, mut commands, events } = open;
    // A session being loaded is replayed before the answer comes: it's routed from the start.
    let resumed = match resume.filter(|_| load_session) {
        Some(id) => {
            router.lock().unwrap().by_session.insert(id.clone(), events.clone());
            match connection.send_request(LoadSessionRequest::new(id.clone(), cwd.clone())).block_task().await {
                Ok(response) => Some((id, response.modes)),
                Err(_) => {
                    router.lock().unwrap().by_session.remove(&id);
                    None
                }
            }
        }
        None => None,
    };
    let (session_id, modes) = match resumed {
        Some(session) => session,
        None => match connection.send_request(NewSessionRequest::new(cwd.clone())).block_task().await {
            Ok(session) => (session.session_id.0.to_string(), session.modes),
            Err(e) => {
                let _ = events.unbounded_send(AgentEvent::Ended(e.to_string()));
                router.lock().unwrap().forget(&events);
                return;
            }
        },
    };
    {
        // Ready, then what came before the answer, then the rest: in order.
        let mut router = router.lock().unwrap();
        if router.ended {
            return;
        }
        let _ = events.unbounded_send(AgentEvent::Ready { agent, load_session, session_id: session_id.clone(), modes });
        for (id, update) in std::mem::take(&mut router.early) {
            if id == session_id {
                let _ = events.unbounded_send(AgentEvent::Update(update));
            } else {
                router.early.push((id, update));
            }
        }
        router.by_session.insert(session_id.clone(), events.clone());
    }

    let turns = Arc::new(AtomicUsize::new(0));
    while let Some(command) = commands.next().await {
        match command {
            AgentCommand::Prompt { text, files } => {
                let (connection, events, session_id, turns) = (connection.clone(), events.clone(), session_id.clone(), turns.clone());
                turns.fetch_add(1, Ordering::SeqCst);
                let spawned = connection.clone().spawn(async move {
                    let mut blocks = vec![ContentBlock::Text(TextContent::new(text))];
                    for file in files {
                        let name = file.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
                        blocks.push(ContentBlock::ResourceLink(ResourceLink::new(name, format!("file://{}", file.display()))));
                    }
                    let result = connection.send_request(PromptRequest::new(session_id, blocks)).block_task().await;
                    turns.fetch_sub(1, Ordering::SeqCst);
                    let _ = events.unbounded_send(AgentEvent::TurnEnded(result.map(|r| r.stop_reason).map_err(|e| e.to_string())));
                    Ok(())
                });
                if spawned.is_err() {
                    break;
                }
            }
            AgentCommand::Cancel => drop(connection.send_notification(CancelNotification::new(session_id.clone()))),
            AgentCommand::SetMode(mode) => {
                let (connection, session_id) = (connection.clone(), session_id.clone());
                let _ = connection.clone().spawn(async move {
                    let _ = connection.send_request(SetSessionModeRequest::new(session_id, mode)).block_task().await;
                    Ok(())
                });
            }
        }
    }
    // The thread let go (stopped, closed, or started again): a turn still running is cancelled,
    // and the process carries on for the other threads.
    router.lock().unwrap().forget(&events);
    if turns.load(Ordering::SeqCst) > 0 {
        let _ = connection.send_notification(CancelNotification::new(session_id));
    }
}
