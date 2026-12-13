//! Drives a server over an in-memory socket pair (client-server.md 9).

mod common;

use std::path::PathBuf;
use std::time::{Duration, Instant};

use common::{Client, TempDir};
use scry_core::{CommitOptions, Group, Status, WatchEvent};
use scry_proto::{Event, Frame, Opened, PROTOCOL_VERSION, Request};
use scry_server::Server;

#[test]
fn refuses_a_client_with_another_protocol_version() {
    let server = Server::new(None);
    let reason = Client::try_connect(&server, PROTOCOL_VERSION + 1).err().unwrap();
    assert!(reason.contains("--kill-server"), "{reason}");
}

#[test]
fn opens_a_project_and_reports_status_after_a_write() {
    let repo = TempDir::repo();
    let server = Server::new(None);
    let mut client = Client::connect(&server);
    let opened: Opened = client.call(Request::Open { path: repo.0.join("a.txt") }).unwrap();
    assert_eq!(opened.root, repo.0);
    assert_eq!(opened.git_root.as_ref(), Some(&repo.0));
    assert!(client.call::<Opened>(Request::Open { path: "/definitely/not/here".into() }).is_err());
    // Any folder is a project (scry.md 3.1); `discover` finds the repository around a path.
    std::fs::create_dir_all(repo.0.join("sub")).unwrap();
    let sub: Opened = client.call(Request::Open { path: repo.0.join("sub") }).unwrap();
    assert_eq!((sub.root, sub.git_root), (repo.0.join("sub"), Some(repo.0.clone())));
    let found: Option<std::path::PathBuf> = client.call(Request::Discover { path: repo.0.join("sub") }).unwrap();
    assert_eq!(found.as_ref(), Some(&repo.0));
    let plain = std::env::temp_dir().canonicalize().unwrap();
    let outside: Opened = client.call(Request::Open { path: plain.clone() }).unwrap();
    assert_eq!(outside.git_root, None);
    let nothing: Option<std::path::PathBuf> = client.call(Request::Discover { path: plain }).unwrap();
    assert_eq!(nothing, None);

    let root = opened.root;
    let watch: u64 = client.call(Request::Watch { root: root.clone() }).unwrap();
    let () = client.call(Request::WriteAtomic { path: root.join("a.txt"), text: "two\n".into() }).unwrap();
    let status: Status = client.call(Request::Status { root: root.clone() }).unwrap();
    assert_eq!(status.changes.iter().map(|c| c.path.as_str()).collect::<Vec<_>>(), ["a.txt"]);

    let event = client.event(|e| matches!(e, Event::Watch { event: WatchEvent::Changed(paths), .. } if paths.iter().any(|p| p == "a.txt")));
    assert!(matches!(event, Event::Watch { id, .. } if id == watch));

    let text: Result<String, scry_core::file_ops::ReadError> = client.call(Request::ReadText { path: root.join("a.txt") }).unwrap();
    assert_eq!(text.unwrap(), "two\n");
    assert!(client.call::<bool>(Request::IsFile { path: root.join("a.txt") }).unwrap());
    assert!(!client.call::<bool>(Request::Exists { path: root.join("nope") }).unwrap());
}

#[test]
fn stages_and_commits() {
    let repo = TempDir::repo();
    let root = repo.0.clone();
    let server = Server::new(None);
    let mut client = Client::connect(&server);
    std::fs::write(root.join("b.txt"), "new\n").unwrap();
    let status: Status = client.call(Request::Status { root: root.clone() }).unwrap();
    let () = client.call(Request::Stage { root: root.clone(), changes: status.changes.clone() }).unwrap();
    let status: Status = client.call(Request::Status { root: root.clone() }).unwrap();
    assert!(status.changes.iter().all(|c| c.group == Group::Staged), "{status:?}");
    let short: String = client.call(Request::Commit { root: root.clone(), message: "Add b".into(), options: CommitOptions::default() }).unwrap();
    assert_eq!(short.len(), 7);
    let log: Vec<scry_core::graph::Commit> = client.call(Request::Log { root: root.clone() }).unwrap();
    assert_eq!(log[0].subject, "Add b");
    let status: Status = client.call(Request::Status { root }).unwrap();
    assert!(status.changes.is_empty());
}

#[test]
fn dirty_buffers_and_the_layout_survive_a_reconnect() {
    let dir = TempDir::new();
    let layout = dir.0.join("layout.toml");
    let server = Server::new(Some(layout.clone()));
    let mut client = Client::connect(&server);
    assert_eq!(client.welcome.layout, None);
    let path = dir.0.join("a.txt");
    let () = client.call(Request::BufferUpdate { path: path.clone(), text: "draft 1".into() }).unwrap();
    let () = client.call(Request::BufferUpdate { path: path.clone(), text: "draft 2".into() }).unwrap();
    let () = client.call(Request::BufferUpdate { path: dir.0.join("b.txt"), text: "saved later".into() }).unwrap();
    let () = client.call(Request::BufferClean { path: dir.0.join("b.txt") }).unwrap();
    let () = client.call(Request::LayoutSet { toml: "active = 0\n".into() }).unwrap();
    drop(client);

    let client = Client::connect(&server);
    assert_eq!(client.welcome.buffers.len(), 1);
    assert_eq!((client.welcome.buffers[0].path.clone(), client.welcome.buffers[0].text.as_str()), (path, "draft 2"));
    assert_eq!(client.welcome.layout.as_deref(), Some("active = 0\n"));

    // A new server (after a restart) reads the layout back from its file.
    let restarted = Server::new(Some(layout));
    assert_eq!(Client::connect(&restarted).welcome.layout.as_deref(), Some("active = 0\n"));
}

#[test]
fn a_terminal_keeps_running_and_its_screen_comes_back_on_attach() {
    let dir = TempDir::new();
    let server = Server::new(None);
    let mut client = Client::connect(&server);
    let id: u64 = client
        .call(Request::TerminalSpawn { root: dir.0.clone(), cwd: None, size: (80, 24), agent: Some("echo before_$((40+2)); sleep 30".into()) })
        .unwrap();
    let () = client.call(Request::TerminalAttach { id }).unwrap();
    client.terminal_output_until(id, "before_42");
    let name = client.event(|e| matches!(e, Event::TerminalProcess { id: got, name: Some(_), .. } if *got == id));
    assert!(matches!(name, Event::TerminalProcess { .. }));
    drop(client);

    // Still running after the client left, and listed for the next one.
    let mut client = Client::connect(&server);
    assert_eq!(client.welcome.terminals.iter().map(|t| t.id).collect::<Vec<_>>(), [id]);
    assert_eq!(client.welcome.terminals[0].root, dir.0);
    let () = client.call(Request::TerminalAttach { id }).unwrap();
    let snapshot = client.terminal_output_until(id, "before_42");
    assert!(snapshot.contains("before_42"), "{snapshot}");

    let () = client.call(Request::TerminalResize { id, size: (100, 30) }).unwrap();
    let () = client.call(Request::TerminalKill { id }).unwrap();
    client.event(|e| matches!(e, Event::TerminalExited { id: got } if *got == id));
    assert!(client.call::<()>(Request::TerminalAttach { id }).is_err());
    assert!(Client::connect(&server).welcome.terminals.is_empty());
}

#[test]
fn terminal_input_reaches_the_shell() {
    let dir = TempDir::new();
    let server = Server::new(None);
    let mut client = Client::connect(&server);
    let id: u64 = client.call(Request::TerminalSpawn { root: dir.0.clone(), cwd: None, size: (80, 24), agent: Some("cat".into()) }).unwrap();
    let () = client.call(Request::TerminalAttach { id }).unwrap();
    Frame::Terminal { id, data: b"typed_input\r".to_vec() }.write_to(&mut client.writer).unwrap();
    client.terminal_output_until(id, "typed_input");
    let () = client.call(Request::TerminalKill { id }).unwrap();
}

#[test]
fn language_server_bytes_tunnel_both_ways() {
    let dir = TempDir::new();
    let server = Server::new(None);
    let mut client = Client::connect(&server);
    // `cat` echoes whatever the client sends, as a language server would answer.
    let spec = scry_core::lsp::ServerSpec { name: "cat".into(), command: "/bin/cat".into(), args: Vec::new() };
    let id: u64 = client.call(Request::LspStart { root: dir.0.clone(), spec }).unwrap();
    Frame::Lsp { id, data: b"Content-Length: 2\r\n\r\n{}".to_vec() }.write_to(&mut client.writer).unwrap();
    let mut echoed = Vec::new();
    while echoed.len() < 23 {
        match client.read() {
            Frame::Lsp { id: got, data } if got == id => echoed.extend(data),
            other => client.backlog.push(other),
        }
    }
    assert_eq!(echoed, b"Content-Length: 2\r\n\r\n{}");
    let () = client.call(Request::LspStop { id }).unwrap();
    client.event(|e| matches!(e, Event::LspExited { id: got } if *got == id));
}

#[test]
fn agents_get_their_environment_and_say_why_they_ended() {
    let dir = TempDir::new();
    let server = Server::new(None);
    let mut client = Client::connect(&server);
    // A configured agent is listed; an agent runs in the project with its own variables and its
    // stderr comes back with its exit (client-server.md 4.9).
    let config = vec![scry_core::AgentConfig { name: "Echo".into(), command: "/bin/sh".into(), args: vec![], env: Default::default() }];
    let agents: Vec<scry_core::agents::AgentSpec> = client.call(Request::ResolveAgents { config }).unwrap();
    assert!(agents.iter().any(|a| a.name == "Echo" && a.command == "/bin/sh"));
    let spec = scry_core::agents::AgentSpec {
        name: "Echo".into(),
        command: "/bin/sh".into(),
        args: vec!["-c".into(), "read line; echo \"$GREETING $line $(pwd)\"; echo bye >&2".into()],
        env: vec![("GREETING".into(), "hi".into())],
    };
    let id: u64 = client.call(Request::AgentStart { root: dir.0.clone(), spec }).unwrap();
    Frame::Lsp { id, data: b"there\n".to_vec() }.write_to(&mut client.writer).unwrap();
    let mut out = Vec::new();
    while !out.ends_with(b"\n") {
        match client.read() {
            Frame::Lsp { id: got, data } if got == id => out.extend(data),
            other => client.backlog.push(other),
        }
    }
    assert_eq!(String::from_utf8(out).unwrap(), format!("hi there {}\n", dir.0.display()));
    let Event::AgentExited { stderr, .. } = client.event(|e| matches!(e, Event::AgentExited { id: got, .. } if *got == id)) else { unreachable!() };
    assert_eq!(stderr, "bye\n");
}

#[test]
fn waits_for_shutdown_or_idles_out() {
    let server = Server::new(None);
    let mut client = Client::connect(&server);
    let waiting = server.clone();
    let done = std::thread::spawn(move || waiting.wait(Duration::from_secs(600)));
    let () = client.call(Request::Shutdown).unwrap();
    done.join().unwrap();
    assert!(server.is_shut_down());

    // No clients, terminals or buffers: it idles out.
    let started = Instant::now();
    Server::new(None).wait(Duration::from_millis(50));
    assert!(started.elapsed() < Duration::from_secs(5));
}

#[test]
fn lists_folders_for_the_remote_picker() {
    let dir = TempDir::new();
    std::fs::create_dir_all(dir.0.join("b-repo/.git")).unwrap();
    std::fs::create_dir_all(dir.0.join("A-plain")).unwrap();
    std::fs::create_dir_all(dir.0.join(".hidden")).unwrap();
    std::fs::write(dir.0.join("file.txt"), "").unwrap();
    let server = Server::new(None);
    let mut client = Client::connect(&server);
    let folder: scry_proto::Folder = client.call(Request::ListFolders { path: dir.0.clone() }).unwrap();
    assert_eq!(folder.path, dir.0);
    assert_eq!(folder.parent.as_deref(), dir.0.parent());
    let names: Vec<(&str, bool)> = folder.entries.iter().map(|e| (e.name.as_str(), e.is_repo)).collect();
    assert_eq!(names, [("A-plain", false), ("b-repo", true)], "folders only, sorted, no dot-folders");

    let home: scry_proto::Folder = client.call(Request::ListFolders { path: "".into() }).unwrap();
    assert_eq!(home.path, PathBuf::from(std::env::var("HOME").unwrap()));
    assert!(client.call::<scry_proto::Folder>(Request::ListFolders { path: dir.0.join("missing") }).is_err());
}
