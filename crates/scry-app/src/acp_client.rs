//! One ACP agent connection (spec Article 14): the protocol runs on its own thread over the
//! agent's stdio (local or tunnelled, [`AgentProcess`]); what the agent says comes out as
//! [`AgentEvent`]s for the panel, and the panel drives it with [`AgentCommand`]s. Requests the
//! agent makes of us (permissions, files) carry their `Responder`, answered from the UI.

use std::io::{BufRead as _, Write as _};
use std::path::PathBuf;

use agent_client_protocol::schema::ProtocolVersion;
use agent_client_protocol::v1::schema::{
    CancelNotification, ClientCapabilities, ContentBlock, FileSystemCapabilities, InitializeRequest, LoadSessionRequest, NewSessionRequest,
    PromptRequest, ReadTextFileRequest, ResourceLink, ReadTextFileResponse, RequestPermissionRequest, RequestPermissionResponse, SessionModeState,
    SessionNotification, SessionUpdate, SetSessionModeRequest, StopReason, TextContent, WriteTextFileRequest, WriteTextFileResponse,
};
use agent_client_protocol::v1::{ConnectionTo, Responder};
use agent_client_protocol::{Agent, Client, Lines};
use futures::channel::mpsc::{UnboundedReceiver, UnboundedSender, unbounded};
use futures::{SinkExt as _, StreamExt as _};

use crate::backend::AgentProcess;

/// What the agent did, for the panel.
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

/// What the panel asks of the agent.
pub enum AgentCommand {
    /// The text, and the files it mentions (sent as links beside it, spec 14.2).
    Prompt { text: String, files: Vec<PathBuf> },
    Cancel,
    SetMode(String),
}

/// Starts talking to an agent running in `process`, in `cwd`; `resume` reloads an earlier
/// session when the agent can. Dropping the command sender ends the connection.
pub fn start(process: AgentProcess, cwd: PathBuf, resume: Option<String>) -> (UnboundedSender<AgentCommand>, UnboundedReceiver<AgentEvent>) {
    let (command_tx, command_rx) = unbounded::<AgentCommand>();
    let (event_tx, event_rx) = unbounded::<AgentEvent>();
    std::thread::Builder::new()
        .name("scry-acp".into())
        .spawn(move || {
            let AgentProcess { reader, writer, stderr, stop } = process;
            let events = event_tx.clone();
            let result = futures::executor::block_on(run(reader, writer, cwd, resume, command_rx, event_tx));
            let why = match result {
                Ok(()) => String::new(),
                Err(e) => e,
            };
            // Give the stderr reader (or the server's exit event) a moment to catch up.
            std::thread::sleep(std::time::Duration::from_millis(150));
            let tail = stderr().unwrap_or_default();
            let tail = tail.lines().rev().take(8).collect::<Vec<_>>().into_iter().rev().collect::<Vec<_>>().join("\n");
            let message = match (why.is_empty(), tail.trim().is_empty()) {
                (true, true) => "The agent exited.".to_string(),
                (true, false) => tail,
                (false, true) => why,
                (false, false) => format!("{why}\n{tail}"),
            };
            let _ = events.unbounded_send(AgentEvent::Ended(message));
            drop(stop);
        })
        .expect("spawn the ACP thread");
    (command_tx, event_rx)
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

#[cfg(test)]
mod tests {
    use super::*;
    use agent_client_protocol::v1::schema::{PermissionOptionKind, RequestPermissionOutcome, SelectedPermissionOutcome};
    use std::time::Duration;

    /// The fake agent (tests-data/fake_acp_agent.py), started directly.
    fn fake_agent() -> AgentProcess {
        let script = concat!(env!("CARGO_MANIFEST_DIR"), "/tests-data/fake_acp_agent.py");
        let mut child = std::process::Command::new("python3")
            .arg(script)
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::null())
            .spawn()
            .expect("python3");
        let (reader, writer) = (child.stdout.take().unwrap(), child.stdin.take().unwrap());
        AgentProcess { reader: Box::new(reader), writer: Box::new(writer), stderr: Box::new(|| None), stop: Box::new(KillOnDrop(child)) }
    }

    struct KillOnDrop(std::process::Child);
    impl Drop for KillOnDrop {
        fn drop(&mut self) {
            let _ = self.0.kill();
            let _ = self.0.wait();
        }
    }

    #[test]
    fn a_turn_streams_replies_reads_files_and_asks_to_leave_planning() {
        let (commands, events) = start(fake_agent(), std::env::temp_dir(), None);
        // Events through a std channel, to wait with a timeout.
        let (tx, rx) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let mut events = events;
            while let Some(event) = futures::executor::block_on(events.next()) {
                if tx.send(event).is_err() {
                    break;
                }
            }
        });
        let next = || rx.recv_timeout(Duration::from_secs(10)).expect("an event from the agent");

        let AgentEvent::Ready { agent, session_id, modes, .. } = next() else { panic!("not ready") };
        assert_eq!((agent.as_deref(), session_id.as_str()), (Some("fake"), "s1"));
        assert_eq!(modes.map(|m| m.current_mode_id.0.to_string()).as_deref(), Some("plan"));

        commands.unbounded_send(AgentCommand::Prompt { text: "/some/file".into(), files: Vec::new() }).unwrap();
        let AgentEvent::ReadFile { request, responder } = next() else { panic!("no read") };
        assert_eq!(request.path, std::path::PathBuf::from("/some/file"));
        responder.respond(ReadTextFileResponse::new("contents")).unwrap();

        let mut text = String::new();
        let permission = loop {
            match next() {
                AgentEvent::Update(SessionUpdate::AgentMessageChunk(chunk)) => {
                    if let ContentBlock::Text(t) = chunk.content {
                        text.push_str(&t.text);
                    }
                }
                AgentEvent::Update(_) => {}
                AgentEvent::Permission { request, responder } => break (request, responder),
                _ => panic!("unexpected event"),
            }
        };
        assert_eq!(text, "# Hello\nfile says: contents");
        let (request, responder) = permission;
        assert_eq!(request.tool_call.fields.raw_input.as_ref().and_then(|r| r["plan"].as_str()), Some("# Plan\n1. Change it"));
        let yes = request.options.iter().find(|o| o.kind == PermissionOptionKind::AllowOnce).unwrap().option_id.clone();
        responder.respond(RequestPermissionResponse::new(RequestPermissionOutcome::Selected(SelectedPermissionOutcome::new(yes)))).unwrap();

        loop {
            match next() {
                AgentEvent::Update(SessionUpdate::AgentMessageChunk(chunk)) => {
                    assert!(matches!(chunk.content, ContentBlock::Text(t) if t.text == "chose yes"));
                }
                AgentEvent::TurnEnded(result) => {
                    assert_eq!(result, Ok(StopReason::EndTurn));
                    break;
                }
                _ => panic!("unexpected event"),
            }
        }
        // Closing the commands ends the connection.
        drop(commands);
        assert!(matches!(next(), AgentEvent::Ended(_)));
    }
}
