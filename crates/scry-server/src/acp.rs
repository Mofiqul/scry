//! One ACP agent connection on the server (client-server.md 4.9): starts the agent's process and
//! runs the protocol on its own thread over the agent's stdio. What the agent says comes out as
//! [`AgentEvent`]s; the thread drives it with [`AgentCommand`]s. Requests the agent makes of us
//! (permissions, files) carry their `Responder`.

use std::io::{BufRead as _, Read as _, Write as _};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::{Arc, Mutex};

use agent_client_protocol::schema::ProtocolVersion;
use agent_client_protocol::v1::schema::{
    CancelNotification, ClientCapabilities, ContentBlock, FileSystemCapabilities, InitializeRequest, LoadSessionRequest, NewSessionRequest, PromptRequest, ReadTextFileRequest,
    ReadTextFileResponse, RequestPermissionRequest, RequestPermissionResponse, ResourceLink, SessionModeState, SessionNotification, SessionUpdate, SetSessionModeRequest,
    StopReason, TextContent, WriteTextFileRequest, WriteTextFileResponse,
};
use agent_client_protocol::v1::{ConnectionTo, Responder};
use agent_client_protocol::{Agent, Client, Lines};
use futures::channel::mpsc::{UnboundedReceiver, UnboundedSender, unbounded};
use futures::{SinkExt as _, StreamExt as _};
use scry_core::agents::AgentSpec;

/// What the agent did.
pub enum AgentEvent {
    /// Connected and in a session: the agent's own name, whether it can load sessions later, the
    /// session, and its modes.
    Ready { agent: Option<String>, load_session: bool, session_id: String, modes: Option<SessionModeState> },
    Update(SessionUpdate),
    Permission { request: RequestPermissionRequest, responder: Responder<RequestPermissionResponse> },
    ReadFile { request: ReadTextFileRequest, responder: Responder<ReadTextFileResponse> },
    WriteFile { request: WriteTextFileRequest, responder: Responder<WriteTextFileResponse> },
    /// A prompt's turn ended: why, or the error.
    TurnEnded(Result<StopReason, String>),
    /// The connection ended (the agent exited or failed), with why.
    Ended(String),
}

/// What the thread asks of the agent.
pub enum AgentCommand {
    /// The text, and the files it mentions (sent as links beside it, scry.md 14.2).
    Prompt { text: String, files: Vec<PathBuf> },
    Cancel,
    SetMode(String),
}

/// Stops a running agent: kills its process (also when dropped).
pub struct Stopper(Arc<Mutex<Option<Child>>>);

impl Stopper {
    pub fn kill(&self) {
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

/// A started agent: commands in, events out, and its stopper.
pub struct Started {
    pub commands: UnboundedSender<AgentCommand>,
    pub events: UnboundedReceiver<AgentEvent>,
    pub stopper: Stopper,
}

/// Starts `spec` in `cwd` and talks ACP to it; `resume` reloads an earlier session when the
/// agent can. Dropping the command sender ends the connection.
pub fn start(spec: &AgentSpec, cwd: &Path, resume: Option<String>) -> Result<Started, String> {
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

    let (command_tx, command_rx) = unbounded::<AgentCommand>();
    let (event_tx, event_rx) = unbounded::<AgentEvent>();
    let cwd = cwd.to_path_buf();
    std::thread::Builder::new()
        .name("scry-server-acp".into())
        .spawn(move || {
            let events = event_tx.clone();
            let result = futures::executor::block_on(run(Box::new(reader), Box::new(writer), cwd, resume, command_rx, event_tx));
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
            let _ = events.unbounded_send(AgentEvent::Ended(message));
        })
        .map_err(|e| e.to_string())?;
    Ok(Started { commands: command_tx, events: event_rx, stopper: Stopper(child) })
}

/// Newline-delimited JSON over the agent's stdio, pumped by two threads (the stdio is blocking).
fn transport(reader: Box<dyn std::io::Read + Send>, mut writer: Box<dyn std::io::Write + Send>) -> Lines<impl futures::Sink<String, Error = std::io::Error>, impl futures::Stream<Item = std::io::Result<String>>> {
    let (in_tx, in_rx) = unbounded::<std::io::Result<String>>();
    std::thread::spawn(move || {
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

async fn run(
    reader: Box<dyn std::io::Read + Send>,
    writer: Box<dyn std::io::Write + Send>,
    cwd: PathBuf,
    resume: Option<String>,
    mut commands: UnboundedReceiver<AgentCommand>,
    events: UnboundedSender<AgentEvent>,
) -> Result<(), String> {
    let (updates, permissions, reads, writes) = (events.clone(), events.clone(), events.clone(), events.clone());
    Client
        .v1()
        .name("scry")
        .on_receive_notification(
            async move |notification: SessionNotification, _cx| {
                let _ = updates.unbounded_send(AgentEvent::Update(notification.update));
                Ok(())
            },
            agent_client_protocol::on_receive_notification!(),
        )
        .on_receive_request(
            async move |request: RequestPermissionRequest, responder, _cx| {
                let _ = permissions.unbounded_send(AgentEvent::Permission { request, responder });
                Ok(())
            },
            agent_client_protocol::on_receive_request!(),
        )
        .on_receive_request(
            async move |request: ReadTextFileRequest, responder, _cx| {
                let _ = reads.unbounded_send(AgentEvent::ReadFile { request, responder });
                Ok(())
            },
            agent_client_protocol::on_receive_request!(),
        )
        .on_receive_request(
            async move |request: WriteTextFileRequest, responder, _cx| {
                let _ = writes.unbounded_send(AgentEvent::WriteFile { request, responder });
                Ok(())
            },
            agent_client_protocol::on_receive_request!(),
        )
        .connect_with(transport(reader, writer), async move |connection: ConnectionTo<Agent>| {
            let capabilities = ClientCapabilities::new().fs(FileSystemCapabilities::new().read_text_file(true).write_text_file(true));
            let init = connection.send_request(InitializeRequest::new(ProtocolVersion::V1).client_capabilities(capabilities)).block_task().await?;
            let load_session = init.agent_capabilities.load_session;
            let agent = init.agent_info.as_ref().map(|info| info.title.clone().unwrap_or_else(|| info.name.clone()));

            let resumed = match resume.filter(|_| load_session) {
                Some(id) => connection
                    .send_request(LoadSessionRequest::new(id.clone(), cwd.clone()))
                    .block_task()
                    .await
                    .ok()
                    .map(|response| (id, response.modes)),
                None => None,
            };
            let (session_id, modes) = match resumed {
                Some(session) => session,
                None => {
                    let session = connection.send_request(NewSessionRequest::new(cwd.clone())).block_task().await?;
                    (session.session_id.0.to_string(), session.modes)
                }
            };
            let _ = events.unbounded_send(AgentEvent::Ready { agent, load_session, session_id: session_id.clone(), modes });

            while let Some(command) = commands.next().await {
                match command {
                    AgentCommand::Prompt { text, files } => {
                        let (connection, events, session_id) = (connection.clone(), events.clone(), session_id.clone());
                        connection.clone().spawn(async move {
                            let mut blocks = vec![ContentBlock::Text(TextContent::new(text))];
                            for file in files {
                                let name = file.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
                                blocks.push(ContentBlock::ResourceLink(ResourceLink::new(name, format!("file://{}", file.display()))));
                            }
                            let prompt = PromptRequest::new(session_id, blocks);
                            let result = connection.send_request(prompt).block_task().await;
                            let _ = events.unbounded_send(AgentEvent::TurnEnded(result.map(|r| r.stop_reason).map_err(|e| e.to_string())));
                            Ok(())
                        })?;
                    }
                    AgentCommand::Cancel => connection.send_notification(CancelNotification::new(session_id.clone()))?,
                    AgentCommand::SetMode(mode) => {
                        let (connection, session_id) = (connection.clone(), session_id.clone());
                        connection.clone().spawn(async move {
                            let _ = connection.send_request(SetSessionModeRequest::new(session_id, mode)).block_task().await;
                            Ok(())
                        })?;
                    }
                }
            }
            Ok(())
        })
        .await
        .map_err(|e| e.to_string())
}
