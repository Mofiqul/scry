//! Agent threads on the server (client-server.md 4.9), against the fake ACP agent
//! (`scry-app/tests-data/fake_acp_agent.py`): a prompt naming a file reads it, replies, and asks
//! to leave planning; `write <path>` writes the file.

mod common;

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use common::{Client, TempDir};
use scry_core::AgentConfig;
use scry_core::agents::AgentSpec;
use scry_core::transcript::{Entry, ThreadStatus, Transcript};
use scry_proto::{Event, Request, ThreadSnapshot};
use scry_server::Server;

fn fake_agent() -> AgentConfig {
    let script = concat!(env!("CARGO_MANIFEST_DIR"), "/../scry-app/tests-data/fake_acp_agent.py");
    AgentConfig { name: "Fake".into(), command: "/usr/bin/env".into(), args: vec!["python3".into(), script.into()], env: BTreeMap::new() }
}

/// Connects and tells the server about the fake agent.
fn connect(server: &Server) -> Client {
    let mut client = Client::connect(server);
    let agents: Vec<AgentSpec> = client.call(Request::ResolveAgents { config: vec![fake_agent()] }).unwrap();
    assert!(agents.iter().any(|a| a.name == "Fake"));
    client
}

fn new_thread(client: &mut Client, root: &Path) -> u64 {
    client.call(Request::ThreadNew { root: root.to_path_buf(), cwd: root.to_path_buf(), agent: "Fake".into() }).unwrap()
}

fn prompt(client: &mut Client, id: u64, text: &str, after_turn: bool) -> Result<(), String> {
    client.call(Request::ThreadPrompt { id, text: text.into(), files: Vec::new(), after_turn })
}

/// An attached thread as a client holds it: the snapshot, then each change and status applied.
struct Followed {
    id: u64,
    transcript: Transcript,
    status: ThreadStatus,
}

impl Followed {
    fn attach(client: &mut Client, id: u64) -> Followed {
        let snapshot: ThreadSnapshot = client.call(Request::ThreadAttach { id }).unwrap();
        Followed { id, transcript: snapshot.transcript, status: snapshot.info.status }
    }

    /// Applies the thread's events until `done`.
    fn until(&mut self, client: &mut Client, what: &str, done: impl Fn(&Followed) -> bool) {
        let deadline = Instant::now() + Duration::from_secs(20);
        while !done(self) {
            assert!(Instant::now() < deadline, "no {what}: {:?} {:?}", self.status, self.transcript.entries);
            let id = self.id;
            match client.event(|e| matches!(e, Event::ThreadChanged { id: got, .. } | Event::ThreadStatus { id: got, .. } if *got == id)) {
                Event::ThreadChanged { change, .. } => self.transcript.change(&change),
                Event::ThreadStatus { status, .. } => self.status = status,
                _ => unreachable!(),
            }
        }
    }

    fn replies(&self) -> String {
        self.transcript.entries.iter().filter_map(|e| if let Entry::Agent(text) = e { Some(text.as_str()) } else { None }).collect::<Vec<_>>().join("|")
    }

    /// The waiting permission request: its number and the index of its "yes".
    fn waiting(&self) -> Option<(u64, usize)> {
        self.transcript.entries.iter().find_map(|e| match e {
            Entry::Permission(p) if p.pending => Some((p.request, p.options.iter().position(|o| o.option_id.0.as_ref() == "yes")?)),
            _ => None,
        })
    }
}

#[test]
fn a_turn_goes_on_without_a_client_and_the_next_one_picks_it_up() {
    let dir = TempDir::new();
    let file = dir.0.join("a.txt");
    std::fs::write(&file, "on disk").unwrap();
    let server = Server::new(None);

    let mut first = connect(&server);
    let id = new_thread(&mut first, &dir.0);
    assert!(matches!(first.event(|e| matches!(e, Event::ThreadOpened { .. })), Event::ThreadOpened { thread } if thread.id == id && thread.agent == "Fake"));
    // The agent reads the unsaved text, not the disk.
    let () = first.call(Request::BufferUpdate { path: file.clone(), text: "unsaved".into() }).unwrap();
    prompt(&mut first, id, &file.to_string_lossy(), false).unwrap();
    drop(first);

    // Another client finds the thread mid-turn, waiting for an answer.
    let mut second = connect(&server);
    assert!(second.welcome.threads.iter().any(|t| t.id == id && t.root == dir.0));
    let mut thread = Followed::attach(&mut second, id);
    thread.until(&mut second, "permission request", |t| t.waiting().is_some());
    assert_eq!(thread.status, ThreadStatus::Working);
    assert_eq!(thread.replies(), "# Hello\nfile says: unsaved");
    assert!(matches!(&thread.transcript.entries[0], Entry::User(text) if *text == file.to_string_lossy()));

    // While it works, a prompt is refused unless it waits for the turn to end.
    assert!(prompt(&mut second, id, "now", false).is_err());
    prompt(&mut second, id, &format!("write {}", file.display()), true).unwrap();

    // Two clients answer: the first wins.
    let mut third = connect(&server);
    let mut also = Followed::attach(&mut third, id);
    assert_eq!(also.transcript, thread.transcript, "attaching gives the transcript as it is");
    let (request, yes) = thread.waiting().unwrap();
    let () = second.call(Request::ThreadAnswer { id, request, option: yes }).unwrap();
    assert!(third.call::<()>(Request::ThreadAnswer { id, request, option: yes }).is_err(), "answered already");

    // The turn ends, then the held prompt runs.
    thread.until(&mut second, "the follow-up", |t| t.replies().ends_with("wrote it") && t.status == ThreadStatus::Idle);
    assert!(thread.replies().contains("chose yes"));
    also.until(&mut third, "the same transcript", |t| t.status == ThreadStatus::Idle && t.replies().ends_with("wrote it"));
    assert_eq!(also.transcript, thread.transcript, "both clients built the same transcript");
}

#[test]
fn an_agents_write_replaces_the_unsaved_text_and_every_client_hears() {
    let dir = TempDir::new();
    let file = dir.0.join("a.txt");
    std::fs::write(&file, "on disk").unwrap();
    let server = Server::new(None);
    let mut client = connect(&server);
    let mut other = Client::connect(&server);
    let () = client.call(Request::BufferUpdate { path: file.clone(), text: "unsaved".into() }).unwrap();

    let id = new_thread(&mut client, &dir.0);
    prompt(&mut client, id, &format!("write {}", file.display()), false).unwrap();
    for c in [&mut client, &mut other] {
        assert!(matches!(c.event(|e| matches!(e, Event::FileWritten { .. })), Event::FileWritten { path } if path == file));
    }
    assert_eq!(std::fs::read_to_string(&file).unwrap(), "written by the agent\n");
    assert!(Client::connect(&server).welcome.buffers.is_empty(), "the unsaved text is gone");
}

#[test]
fn threads_are_kept_and_come_back_saved_after_a_restart() {
    let dir = TempDir::new();
    let kept = dir.0.join("threads");
    let file = dir.0.join("a.txt");
    let id = {
        let server = Server::keeping(None, Some(kept.clone()));
        let mut client = connect(&server);
        let id = new_thread(&mut client, &dir.0);
        let mut thread = Followed::attach(&mut client, id);
        prompt(&mut client, id, &format!("write {}", file.display()), false).unwrap();
        thread.until(&mut client, "the reply", |t| t.status == ThreadStatus::Idle && t.replies() == "wrote it");
        // Written half a second after the change.
        let path = kept.join(format!("{id}.json"));
        let deadline = Instant::now() + Duration::from_secs(10);
        while !std::fs::read_to_string(&path).is_ok_and(|text| text.contains("wrote it")) {
            assert!(Instant::now() < deadline, "the thread wasn't written");
            std::thread::sleep(Duration::from_millis(50));
        }
        id
    };

    let server = Server::keeping(None, Some(kept));
    let mut client = connect(&server);
    let info = client.welcome.threads.iter().find(|t| t.id == id).expect("the kept thread").clone();
    let title: String = format!("write {}", file.display()).chars().take(60).collect();
    assert_eq!((info.status, info.root, info.title), (ThreadStatus::Saved, dir.0.clone(), title), "the first prompt, cut to 60 characters");
    let mut thread = Followed::attach(&mut client, id);
    assert_eq!(thread.replies(), "wrote it");

    // The next prompt starts the agent again; this one can't load its session.
    let file2: PathBuf = dir.0.join("b.txt");
    prompt(&mut client, id, &format!("write {}", file2.display()), false).unwrap();
    thread.until(&mut client, "the second reply", |t| t.status == ThreadStatus::Idle && t.replies() == "wrote it|wrote it");
    assert!(thread.transcript.entries.iter().any(|e| matches!(e, Entry::Notice(n) if n.contains("can't continue"))));
    assert!(new_thread(&mut client, &dir.0) > id, "ids aren't reused");
}

#[test]
fn stopping_keeps_a_thread_and_closing_forgets_it() {
    let dir = TempDir::new();
    let server = Server::new(None);
    let mut client = connect(&server);
    let id = new_thread(&mut client, &dir.0);
    let mut thread = Followed::attach(&mut client, id);
    thread.until(&mut client, "the agent", |t| t.status == ThreadStatus::Idle);

    let () = client.call(Request::ThreadStop { id }).unwrap();
    thread.until(&mut client, "saved", |t| t.status == ThreadStatus::Saved);
    let () = client.call(Request::ThreadStart { id }).unwrap();
    thread.until(&mut client, "started again", |t| t.status == ThreadStatus::Idle);

    let () = client.call(Request::ThreadClose { id }).unwrap();
    assert!(matches!(client.event(|e| matches!(e, Event::ThreadClosed { .. })), Event::ThreadClosed { id: got } if got == id));
    assert!(client.call::<ThreadSnapshot>(Request::ThreadAttach { id }).is_err());
    assert!(Client::connect(&server).welcome.threads.is_empty());
}

#[test]
fn imported_threads_are_saved_until_prompted() {
    let dir = TempDir::new();
    let server = Server::new(None);
    let mut client = connect(&server);
    let kept = scry_core::session::AgentThreadState {
        agent: "Fake".into(),
        cwd: dir.0.clone(),
        title: "From before".into(),
        entries: vec![scry_core::session::SavedEntry::User { text: "hi".into() }],
        ..Default::default()
    };
    let ids: Vec<u64> = client.call(Request::ThreadImport { root: dir.0.clone(), threads: vec![kept] }).unwrap();
    let thread = Followed::attach(&mut client, ids[0]);
    assert_eq!((thread.status, thread.transcript.title.as_str()), (ThreadStatus::Saved, "From before"));
    assert!(matches!(&thread.transcript.entries[..], [Entry::User(u)] if u == "hi"));
}

#[test]
fn the_server_doesnt_idle_out_while_an_agent_works() {
    let dir = TempDir::new();
    let file = dir.0.join("a.txt");
    std::fs::write(&file, "x").unwrap();
    let server = Server::new(None);
    let mut client = connect(&server);
    let id = new_thread(&mut client, &dir.0);
    let mut thread = Followed::attach(&mut client, id);
    prompt(&mut client, id, &file.to_string_lossy(), false).unwrap();
    // It waits for an answer: working, with no client.
    thread.until(&mut client, "permission request", |t| t.waiting().is_some());
    drop(client);

    let (done_tx, done) = std::sync::mpsc::channel();
    let waiting = server.clone();
    std::thread::spawn(move || {
        waiting.wait(Duration::from_millis(50));
        let _ = done_tx.send(());
    });
    assert!(done.recv_timeout(Duration::from_millis(600)).is_err(), "it idled out while the agent worked");
    let () = Client::connect(&server).call(Request::Shutdown).unwrap();
    done.recv_timeout(Duration::from_secs(10)).expect("Shutdown stops it");
}

#[test]
fn an_agent_gets_its_environment_and_folder_and_says_why_it_ended() {
    let dir = TempDir::new();
    let server = Server::new(None);
    let mut client = Client::connect(&server);
    // Not an ACP agent: it says who and where it is on stderr and exits, which is why the
    // thread ended (spec 14.1).
    let config = vec![AgentConfig {
        name: "Echo".into(),
        command: "/bin/sh".into(),
        args: vec!["-c".into(), "echo \"$GREETING $(pwd)\" >&2".into()],
        env: BTreeMap::from([("GREETING".into(), "hi".into())]),
    }];
    let agents: Vec<AgentSpec> = client.call(Request::ResolveAgents { config }).unwrap();
    assert!(agents.iter().any(|a| a.name == "Echo" && a.command == "/bin/sh"));
    let id: u64 = client.call(Request::ThreadNew { root: dir.0.clone(), cwd: dir.0.clone(), agent: "Echo".into() }).unwrap();
    let mut thread = Followed::attach(&mut client, id);
    thread.until(&mut client, "end", |t| matches!(t.status, ThreadStatus::Ended(_)));
    let ThreadStatus::Ended(why) = &thread.status else { unreachable!() };
    assert!(why.contains(&format!("hi {}", dir.0.display())), "{why}");
}

/// Asks the fake agent for its process id, through the thread.
fn pid(client: &mut Client, thread: &mut Followed) -> String {
    let before = thread.transcript.entries.len();
    prompt(client, thread.id, "pid", false).unwrap();
    thread.until(client, "its pid", |t| t.status == ThreadStatus::Idle && t.transcript.entries.len() > before + 1);
    thread.replies().rsplit('|').next().unwrap().to_string()
}

#[test]
fn an_agents_threads_share_its_process_and_its_exit_ends_them_all() {
    let dir = TempDir::new();
    let server = Server::new(None);
    let mut client = connect(&server);
    let (a, b) = (new_thread(&mut client, &dir.0), new_thread(&mut client, &dir.0));
    let (mut a, mut b) = (Followed::attach(&mut client, a), Followed::attach(&mut client, b));
    a.until(&mut client, "a's agent", |t| t.status == ThreadStatus::Idle);
    b.until(&mut client, "b's agent", |t| t.status == ThreadStatus::Idle);
    // One process, a session each (client-server.md 4.9).
    let first = pid(&mut client, &mut a);
    assert!(first.starts_with("pid "), "{first}");
    assert_eq!(pid(&mut client, &mut b), first);

    // Stopping one thread leaves the process to the other; Continue joins it again.
    let () = client.call(Request::ThreadStop { id: a.id }).unwrap();
    a.until(&mut client, "a saved", |t| t.status == ThreadStatus::Saved);
    assert_eq!(pid(&mut client, &mut b), first);
    let () = client.call(Request::ThreadStart { id: a.id }).unwrap();
    a.until(&mut client, "a again", |t| t.status == ThreadStatus::Idle);
    assert_eq!(pid(&mut client, &mut a), first);

    // The process exiting ends every thread on it; the next start is a new process.
    prompt(&mut client, b.id, "exit", false).unwrap();
    b.until(&mut client, "b ended", |t| matches!(t.status, ThreadStatus::Ended(_)));
    a.until(&mut client, "a ended", |t| matches!(t.status, ThreadStatus::Ended(_)));
    let () = client.call(Request::ThreadStart { id: a.id }).unwrap();
    a.until(&mut client, "a in a new process", |t| t.status == ThreadStatus::Idle);
    assert_ne!(pid(&mut client, &mut a), first);
}

#[test]
fn an_agent_runs_commands_in_server_terminals_its_thread_keeps() {
    let dir = TempDir::new();
    let server = Server::new(None);
    let mut client = connect(&server);
    let id = new_thread(&mut client, &dir.0);
    let mut thread = Followed::attach(&mut client, id);
    thread.until(&mut client, "the agent", |t| t.status == ThreadStatus::Idle);

    // `terminal/create` runs the command (no shell of ours) in the thread's folder with the
    // agent's variables; the agent waits for it and reads its output and exit status.
    prompt(&mut client, id, "run 1000 echo \"$GREETING from $(pwd)\"; exit 3", false).unwrap();
    thread.until(&mut client, "the run", |t| t.status == ThreadStatus::Idle && t.replies().contains("terminal "));
    let reply = thread.replies();
    assert!(reply.contains(&format!("exit 3: hi from {}", dir.0.display())), "{reply}");
    let terminal: u64 = reply.rsplit("terminal ").next().unwrap().split(' ').next().unwrap().parse().unwrap();
    // The tool call shows the terminal.
    assert!(thread.transcript.entries.iter().any(|e| matches!(e, Entry::Tool(tool) if tool.terminals == [terminal])));

    // Released, it's kept, ended, for the thread: listed as the thread's (not a tab) and attachable.
    let other = Client::connect(&server);
    assert!(other.welcome.terminals.iter().any(|t| t.id == terminal && t.thread == Some(id)));
    let _size: Option<(u16, u16)> = client.call(Request::TerminalAttach { id: terminal }).unwrap();

    // Output past the agent's limit is cut from the front, and says so.
    prompt(&mut client, id, "run 4 printf 'abcdefgh'", false).unwrap();
    thread.until(&mut client, "the second run", |t| t.status == ThreadStatus::Idle && t.replies().contains("truncated"));
    assert!(thread.replies().ends_with("exit 0 truncated: efgh"), "{}", thread.replies());

    // Closing the thread lets its terminals go.
    let () = client.call(Request::ThreadClose { id }).unwrap();
    assert!(Client::connect(&server).welcome.terminals.is_empty());
}
