//! A language server connection: requests matched to responses by id, notifications from the
//! server as [`ServerEvent`]s, and the few requests servers send to clients answered here.

use std::collections::HashMap;
use std::io::{BufReader, Read, Write};
use std::path::Path;
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicI64, Ordering};
use std::sync::{Arc, Mutex};

use futures::channel::{mpsc, oneshot};
use serde_json::{Value, json};

use super::positions::Encoding;
use super::transport::{read_message, write_message};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LspError(pub String);

impl std::fmt::Display for LspError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for LspError {}

/// What the server tells the client unprompted.
#[derive(Debug, Clone, PartialEq)]
pub enum ServerEvent {
    /// A notification, e.g. `textDocument/publishDiagnostics` or `$/progress`.
    Notification { method: String, params: Value },
    /// A request the app must answer with [`Client::respond`]: `workspace/applyEdit`.
    Request { id: Value, method: String, params: Value },
    /// The connection closed (the server exited or crashed).
    Exited,
}

type Pending = Arc<Mutex<HashMap<i64, oneshot::Sender<Result<Value, LspError>>>>>;

pub struct Client {
    writer: Arc<Mutex<Box<dyn Write + Send>>>,
    pending: Pending,
    next_id: AtomicI64,
    child: Mutex<Option<Child>>,
    /// Run when the client is dropped (a tunnel's close, client-server.md 4.8).
    on_drop: Mutex<Option<Box<dyn FnOnce() + Send>>>,
    /// How positions are counted, from `initialize`.
    encoding: Mutex<Encoding>,
    /// The server's capabilities, from `initialize`.
    capabilities: Mutex<Value>,
}

impl Client {
    /// Starts a server process in `root`, talking over its stdin / stdout.
    pub fn spawn(command: &Path, args: &[String], root: &Path) -> std::io::Result<(Client, mpsc::UnboundedReceiver<ServerEvent>)> {
        let mut child = Command::new(command)
            .args(args)
            .current_dir(root)
            .env("PATH", super::Locator::system().server_path(command))
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()?;
        let stdin = child.stdin.take().expect("piped stdin");
        let stdout = child.stdout.take().expect("piped stdout");
        let (client, events) = Client::connect(stdout, stdin);
        *client.child.lock().unwrap() = Some(child);
        Ok((client, events))
    }

    /// A connection over any byte streams (tests use socket pairs).
    pub fn connect(reader: impl Read + Send + 'static, writer: impl Write + Send + 'static) -> (Client, mpsc::UnboundedReceiver<ServerEvent>) {
        let writer: Arc<Mutex<Box<dyn Write + Send>>> = Arc::new(Mutex::new(Box::new(writer)));
        let pending: Pending = Arc::new(Mutex::new(HashMap::new()));
        let (events_tx, events) = mpsc::unbounded();
        {
            let writer = writer.clone();
            let pending = pending.clone();
            std::thread::Builder::new()
                .name("scry-lsp-reader".into())
                .spawn(move || read_loop(BufReader::new(reader), writer, pending, events_tx))
                .expect("couldn't start the LSP reader thread");
        }
        let client = Client {
            writer,
            pending,
            next_id: AtomicI64::new(1),
            child: Mutex::new(None),
            on_drop: Mutex::new(None),
            encoding: Mutex::new(Encoding::Utf16),
            capabilities: Mutex::new(Value::Null),
        };
        (client, events)
    }

    /// Runs `f` when the client is dropped: for a connection over a tunnel, which a dropped
    /// client should close (a spawned server is killed instead).
    pub fn on_drop(&self, f: impl FnOnce() + Send + 'static) {
        *self.on_drop.lock().unwrap() = Some(Box::new(f));
    }

    /// Sends a request; the receiver gets the result (or the server's error).
    pub fn request(&self, method: &str, params: Value) -> oneshot::Receiver<Result<Value, LspError>> {
        let id = self.next_id.fetch_add(1, Ordering::Relaxed);
        let (tx, rx) = oneshot::channel();
        self.pending.lock().unwrap().insert(id, tx);
        let message = json!({ "jsonrpc": "2.0", "id": id, "method": method, "params": params });
        if let Err(error) = write_message(&mut *self.writer.lock().unwrap(), &message)
            && let Some(tx) = self.pending.lock().unwrap().remove(&id)
        {
            let _ = tx.send(Err(LspError(format!("couldn't send {method}: {error}"))));
        }
        rx
    }

    /// Answers a server request passed on as [`ServerEvent::Request`].
    pub fn respond(&self, id: Value, result: Value) {
        let message = json!({ "jsonrpc": "2.0", "id": id, "result": result });
        let _ = write_message(&mut *self.writer.lock().unwrap(), &message);
    }

    pub fn notify(&self, method: &str, params: Value) {
        let message = json!({ "jsonrpc": "2.0", "method": method, "params": params });
        let _ = write_message(&mut *self.writer.lock().unwrap(), &message);
    }

    /// The handshake: `initialize` (with what Scry supports), then `initialized`. Returns the
    /// server's name if it gave one. `watches_files`: Scry will report every file change under
    /// `root` with [`Client::did_change_watched_files`], so the server needn't watch itself.
    pub async fn initialize(&self, root: &Path, watches_files: bool) -> Result<Option<String>, LspError> {
        let root_uri = super::file_uri(root);
        let name = root.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
        let mut params = json!({
            "processId": std::process::id(),
            "clientInfo": { "name": "Scry" },
            "rootUri": root_uri,
            "workspaceFolders": [{ "uri": root_uri, "name": name }],
            "capabilities": {
                "general": { "positionEncodings": ["utf-32", "utf-8", "utf-16"] },
                "textDocument": {
                    "synchronization": { "didSave": true, "dynamicRegistration": false },
                    "publishDiagnostics": { "relatedInformation": false },
                    "completion": {
                        "completionItem": { "snippetSupport": false, "documentationFormat": ["markdown", "plaintext"] },
                        "contextSupport": true
                    },
                    "hover": { "contentFormat": ["markdown", "plaintext"] },
                    "definition": { "linkSupport": true },
                    "codeAction": {
                        "codeActionLiteralSupport": { "codeActionKind": { "valueSet": [
                            "", "quickfix", "refactor", "refactor.extract", "refactor.inline", "refactor.rewrite",
                            "source", "source.organizeImports"
                        ] } },
                        "resolveSupport": { "properties": ["edit"] },
                        "dataSupport": true
                    },
                    "rename": { "prepareSupport": true },
                    // Nested symbols with the name's own range (Quick Open's `@` lands on the
                    // name, not on the doc comment above it).
                    "documentSymbol": { "hierarchicalDocumentSymbolSupport": true }
                },
                "window": { "workDoneProgress": true },
                // rust-analyzer's hover links ("Go to Vec | PathBuf"), which Scry follows itself.
                "experimental": { "hoverActions": true, "commands": { "commands": ["rust-analyzer.gotoLocation"] } },
                "workspace": { "configuration": true, "workspaceFolders": true, "applyEdit": true,
                    "workspaceEdit": { "documentChanges": true } }
            }
        });
        if watches_files {
            // Dynamic: servers register their globs (answered, then ignored: every change is sent).
            params["capabilities"]["workspace"]["didChangeWatchedFiles"] = json!({ "dynamicRegistration": true });
        }
        let result = self.request("initialize", params).await.map_err(|_| LspError("the server closed the connection".into()))??;
        let capabilities = result.get("capabilities").cloned().unwrap_or(Value::Null);
        *self.encoding.lock().unwrap() = Encoding::from_name(capabilities.get("positionEncoding").and_then(Value::as_str));
        *self.capabilities.lock().unwrap() = capabilities;
        self.notify("initialized", json!({}));
        Ok(result.pointer("/serverInfo/name").and_then(Value::as_str).map(str::to_string))
    }

    pub fn encoding(&self) -> Encoding {
        *self.encoding.lock().unwrap()
    }

    pub fn capabilities(&self) -> Value {
        self.capabilities.lock().unwrap().clone()
    }

    /// Characters that should pop up completion (`.`, `::`…), from the capabilities.
    pub fn completion_triggers(&self) -> Vec<String> {
        self.capabilities
            .lock()
            .unwrap()
            .pointer("/completionProvider/triggerCharacters")
            .and_then(Value::as_array)
            .map(|chars| chars.iter().filter_map(|c| c.as_str().map(str::to_string)).collect())
            .unwrap_or_default()
    }

    // MARK: Documents

    pub fn did_open(&self, uri: &str, language_id: &str, version: i32, text: &str) {
        self.notify(
            "textDocument/didOpen",
            json!({ "textDocument": { "uri": uri, "languageId": language_id, "version": version, "text": text } }),
        );
    }

    /// Full-text sync (spec 11.2).
    pub fn did_change(&self, uri: &str, version: i32, text: &str) {
        self.notify(
            "textDocument/didChange",
            json!({ "textDocument": { "uri": uri, "version": version }, "contentChanges": [{ "text": text }] }),
        );
    }

    pub fn did_save(&self, uri: &str) {
        self.notify("textDocument/didSave", json!({ "textDocument": { "uri": uri } }));
    }

    pub fn did_close(&self, uri: &str) {
        self.notify("textDocument/didClose", json!({ "textDocument": { "uri": uri } }));
    }

    /// Files changed on disk (`workspace/didChangeWatchedFiles`), as file URIs. All are sent as
    /// changed (type 2): the watcher doesn't say how, and servers re-read each file, noticing a
    /// creation or deletion themselves.
    pub fn did_change_watched_files(&self, uris: &[String]) {
        if uris.is_empty() {
            return;
        }
        let changes: Vec<Value> = uris.iter().map(|uri| json!({ "uri": uri, "type": 2 })).collect();
        self.notify("workspace/didChangeWatchedFiles", json!({ "changes": changes }));
    }

    /// Polite shutdown; the process is killed when the client is dropped anyway.
    pub fn shutdown(&self) {
        let _ = self.request("shutdown", Value::Null);
        self.notify("exit", Value::Null);
    }
}

impl Drop for Client {
    fn drop(&mut self) {
        if let Some(mut child) = self.child.lock().unwrap().take() {
            self.notify("exit", Value::Null);
            crate::process_tree::kill_tree(child.id() as libc::pid_t);
            let _ = child.kill();
            let _ = child.wait();
        }
        if let Some(on_drop) = self.on_drop.lock().unwrap().take() {
            self.notify("exit", Value::Null);
            on_drop();
        }
    }
}

fn read_loop(
    mut reader: BufReader<impl Read>,
    writer: Arc<Mutex<Box<dyn Write + Send>>>,
    pending: Pending,
    events: mpsc::UnboundedSender<ServerEvent>,
) {
    while let Ok(Some(message)) = read_message(&mut reader) {
        let method = message.get("method").and_then(Value::as_str).map(str::to_string);
        let id = message.get("id").cloned();
        match (method, id) {
            // A response to one of our requests.
            (None, Some(id)) => {
                let Some(id) = id.as_i64() else { continue };
                let Some(tx) = pending.lock().unwrap().remove(&id) else { continue };
                let result = match message.get("error") {
                    Some(error) => Err(LspError(error.get("message").and_then(Value::as_str).unwrap_or("request failed").to_string())),
                    None => Ok(message.get("result").cloned().unwrap_or(Value::Null)),
                };
                let _ = tx.send(result);
            }
            // Edits from the server (code action commands): the app applies them and answers.
            (Some(method), Some(id)) if method == "workspace/applyEdit" => {
                let params = message.get("params").cloned().unwrap_or(Value::Null);
                let _ = events.unbounded_send(ServerEvent::Request { id, method, params });
            }
            // Other requests from the server: answer what's needed to keep it happy.
            (Some(method), Some(id)) => {
                let result = match method.as_str() {
                    "workspace/configuration" => {
                        let items = message.pointer("/params/items").and_then(Value::as_array).map_or(0, Vec::len);
                        Value::Array(vec![Value::Null; items])
                    }
                    "workspace/workspaceFolders" => Value::Null,
                    _ => Value::Null, // registerCapability, workDoneProgress/create, showMessageRequest…
                };
                let reply = json!({ "jsonrpc": "2.0", "id": id, "result": result });
                let _ = write_message(&mut *writer.lock().unwrap(), &reply);
            }
            (Some(method), None) => {
                let params = message.get("params").cloned().unwrap_or(Value::Null);
                let _ = events.unbounded_send(ServerEvent::Notification { method, params });
            }
            (None, None) => {}
        }
    }
    // The server is gone: fail what's still waiting.
    for (_, tx) in pending.lock().unwrap().drain() {
        let _ = tx.send(Err(LspError("the server exited".into())));
    }
    let _ = events.unbounded_send(ServerEvent::Exited);
}

#[cfg(test)]
mod tests {
    use super::*;
    use futures::StreamExt as _;
    use std::os::unix::net::UnixStream;

    /// A fake server on the other end of a socket pair: answers `initialize` (utf-32), echoes
    /// `hover` requests, asks the client for configuration, and publishes a diagnostic when a
    /// document opens. Returns what the client sent back to its own request.
    fn fake_server(stream: UnixStream) -> std::thread::JoinHandle<Option<Value>> {
        std::thread::spawn(move || {
            let mut reader = BufReader::new(stream.try_clone().unwrap());
            let mut writer = stream;
            let mut answer_to_config = None;
            while let Ok(Some(message)) = read_message(&mut reader) {
                let method = message.get("method").and_then(Value::as_str).unwrap_or("").to_string();
                let id = message.get("id").cloned();
                match method.as_str() {
                    "initialize" => {
                        let result = json!({ "capabilities": { "positionEncoding": "utf-32",
                            "completionProvider": { "triggerCharacters": [".", ":"] } },
                            "serverInfo": { "name": "fake-ls" } });
                        write_message(&mut writer, &json!({ "jsonrpc": "2.0", "id": id, "result": result })).unwrap();
                        // Ask the client something, as real servers do.
                        let ask = json!({ "jsonrpc": "2.0", "id": 99, "method": "workspace/configuration",
                            "params": { "items": [{}, {}] } });
                        write_message(&mut writer, &ask).unwrap();
                    }
                    "textDocument/hover" => {
                        let result = json!({ "contents": format!("hover at {}", message["params"]["position"]["character"]) });
                        write_message(&mut writer, &json!({ "jsonrpc": "2.0", "id": id, "result": result })).unwrap();
                    }
                    "textDocument/didOpen" => {
                        let note = json!({ "jsonrpc": "2.0", "method": "textDocument/publishDiagnostics", "params": {
                            "uri": message["params"]["textDocument"]["uri"], "diagnostics": [] } });
                        write_message(&mut writer, &note).unwrap();
                    }
                    "broken" => {
                        let error = json!({ "jsonrpc": "2.0", "id": id, "error": { "code": -32601, "message": "no such method" } });
                        write_message(&mut writer, &error).unwrap();
                    }
                    "exit" => break,
                    "" if id == Some(json!(99)) => answer_to_config = message.get("result").cloned(),
                    _ => {}
                }
            }
            answer_to_config
        })
    }

    #[test]
    fn talks_to_a_server() {
        let (ours, theirs) = UnixStream::pair().unwrap();
        let server = fake_server(theirs);
        let (client, mut events) = Client::connect(ours.try_clone().unwrap(), ours);
        futures::executor::block_on(async {
            let name = client.initialize(Path::new("/tmp/repo"), false).await.unwrap();
            assert_eq!(name.as_deref(), Some("fake-ls"));
            assert_eq!(client.encoding(), Encoding::Utf32);
            assert_eq!(client.completion_triggers(), [".", ":"]);

            let hover = client.request("textDocument/hover", json!({ "position": { "line": 0, "character": 7 } })).await.unwrap();
            assert_eq!(hover.unwrap()["contents"], "hover at 7");
            let error = client.request("broken", Value::Null).await.unwrap();
            assert_eq!(error, Err(LspError("no such method".into())));

            client.did_open("file:///tmp/repo/a.rs", "rust", 1, "fn main() {}");
            match events.next().await {
                Some(ServerEvent::Notification { method, params }) => {
                    assert_eq!(method, "textDocument/publishDiagnostics");
                    assert_eq!(params["uri"], "file:///tmp/repo/a.rs");
                }
                other => panic!("expected diagnostics, got {other:?}"),
            }
            client.notify("exit", Value::Null);
            assert_eq!(events.next().await, Some(ServerEvent::Exited), "closing is reported");
        });
        assert_eq!(server.join().unwrap(), Some(json!([null, null])), "configuration requests get one answer per item");
    }

    #[test]
    fn apply_edit_requests_go_to_the_app_which_answers() {
        let (ours, theirs) = UnixStream::pair().unwrap();
        let server = std::thread::spawn(move || {
            let mut writer = theirs.try_clone().unwrap();
            let mut reader = BufReader::new(theirs);
            let ask = json!({ "jsonrpc": "2.0", "id": 7, "method": "workspace/applyEdit", "params": { "edit": { "changes": {} } } });
            write_message(&mut writer, &ask).unwrap();
            read_message(&mut reader).unwrap()
        });
        let (client, mut events) = Client::connect(ours.try_clone().unwrap(), ours);
        futures::executor::block_on(async {
            match events.next().await {
                Some(ServerEvent::Request { id, method, params }) => {
                    assert_eq!((method.as_str(), &params["edit"]), ("workspace/applyEdit", &json!({ "changes": {} })));
                    client.respond(id, json!({ "applied": true }));
                }
                other => panic!("expected the request, got {other:?}"),
            }
        });
        let answer = server.join().unwrap().unwrap();
        assert_eq!((answer["id"].clone(), answer["result"]["applied"].clone()), (json!(7), json!(true)));
    }

    #[test]
    fn pending_requests_fail_when_the_server_dies() {
        let (ours, theirs) = UnixStream::pair().unwrap();
        let (client, _events) = Client::connect(ours.try_clone().unwrap(), ours);
        let reply = client.request("textDocument/hover", Value::Null);
        drop(theirs);
        assert_eq!(futures::executor::block_on(reply).unwrap(), Err(LspError("the server exited".into())));
    }

    /// The real gopls (skipped where it isn't installed) in a new module: a new empty file,
    /// opened and typed into, gets completions. Needs `go` on the server's PATH even when the
    /// app's own PATH is Finder's minimal one; otherwise every file is "No active builds contain…".
    #[test]
    fn gopls_completes_in_a_new_file() {
        use super::super::servers::{Locator, Resolution, resolve};
        let Resolution::Found(server) = resolve("go", &HashMap::new(), &Locator::system()) else {
            eprintln!("gopls not found: skipping");
            return;
        };
        let dir = std::env::temp_dir().join(format!("scry-gopls-new-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("cmd/wallet")).unwrap();
        let dir = dir.canonicalize().unwrap();
        std::fs::write(dir.join("go.mod"), "module demo\n\ngo 1.21\n").unwrap();
        let (client, _events) = Client::spawn(&server.command, &server.args, &dir).unwrap();
        futures::executor::block_on(client.initialize(&dir, false)).unwrap();

        let main = dir.join("cmd/wallet/main.go");
        std::fs::write(&main, "").unwrap();
        let uri = super::super::file_uri(&main);
        client.did_open(&uri, "go", 1, "");
        client.did_change(&uri, 2, "package main\n\nimport \"os\"\n\nfunc main() {\n\t_ = os.\n}\n");
        let params = json!({ "textDocument": { "uri": uri }, "position": { "line": 5, "character": 8 } });
        let result = futures::executor::block_on(client.request("textDocument/completion", params)).unwrap();
        let _ = std::fs::remove_dir_all(&dir);
        let labels: Vec<String> = result.unwrap().get("items").and_then(Value::as_array).into_iter().flatten()
            .filter_map(|i| i.get("label").and_then(Value::as_str).map(str::to_string)).collect();
        assert!(labels.iter().any(|l| l == "Stdout"), "{labels:?}");
    }

    /// The real gopls (skipped where it isn't installed) sees a package written outside the
    /// editor (by a tool, a checkout) once it's told: the import error clears.
    #[test]
    fn gopls_sees_files_changed_on_disk() {
        use super::super::servers::{Locator, Resolution, resolve};
        use std::time::{Duration, Instant};
        let Resolution::Found(server) = resolve("go", &HashMap::new(), &Locator::system()) else {
            eprintln!("gopls not found: skipping");
            return;
        };
        let dir = std::env::temp_dir().join(format!("scry-gopls-watch-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let dir = dir.canonicalize().unwrap();
        std::fs::write(dir.join("go.mod"), "module demo\n\ngo 1.21\n").unwrap();
        let text = "package main\n\nimport \"demo/util\"\n\nfunc main() { util.Helper() }\n";
        std::fs::write(dir.join("main.go"), text).unwrap();
        let (client, mut events) = Client::spawn(&server.command, &server.args, &dir).unwrap();
        futures::executor::block_on(client.initialize(&dir, true)).unwrap();
        let uri = super::super::file_uri(&dir.join("main.go"));
        client.did_open(&uri, "go", 1, text);

        // The latest diagnostics count for main.go, waiting up to `seconds` for `done`.
        let mut count = None;
        let mut wait = |done: &dyn Fn(usize) -> bool, seconds: u64| {
            let deadline = Instant::now() + Duration::from_secs(seconds);
            while Instant::now() < deadline && !count.is_some_and(done) {
                match events.try_next() {
                    Ok(Some(ServerEvent::Notification { method, params }))
                        if method == "textDocument/publishDiagnostics" && params["uri"] == uri.as_str() =>
                    {
                        count = params["diagnostics"].as_array().map(Vec::len);
                    }
                    Ok(Some(_)) => {}
                    _ => std::thread::sleep(Duration::from_millis(50)),
                }
            }
            count
        };
        assert!(wait(&|n| n > 0, 30).is_some_and(|n| n > 0), "the missing package is an error");

        std::fs::create_dir_all(dir.join("util")).unwrap();
        let util = dir.join("util/util.go");
        std::fs::write(&util, "package util\n\nfunc Helper() {}\n").unwrap();
        client.did_change_watched_files(&[super::super::file_uri(&util)]);
        let after = wait(&|n| n == 0, 30);
        let _ = std::fs::remove_dir_all(&dir);
        assert_eq!(after, Some(0), "the error cleared once gopls heard of util.go");
    }
}
