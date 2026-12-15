//! Language servers in file tabs (spec Article 11): one server per command and root folder
//! (the file's own project, 11.2), started lazily; documents kept in sync (full text); diagnostics collected per file; and the
//! providers GPUI Kit's editor calls for completion, hover and go to definition.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::Arc;

use anyhow::Result;
use futures::StreamExt as _;
use gpui::{App, AppContext as _, Context, EventEmitter, Task, WeakEntity, Window};
use gpui_kit::base::input::{CodeActionProvider, CompletionProvider, DefinitionProvider, EditorState, HoverProvider, Rope};
use scry_core::lsp::lsp_types::{self, CompletionContext, CompletionResponse, Hover, LocationLink};
use scry_core::lsp::positions::{offset_of, position_of, to_char_position};
use scry_core::lsp::{Client, Encoding, Resolution, ServerEvent, ServerSpec, file_uri, servers};
use serde_json::{Value, json};

use crate::completion::{rank, score};
use crate::backend::Backend;
use crate::settings::Settings;

pub enum LspEvent {
    /// New diagnostics for this file URI.
    Diagnostics(String),
    /// A server started, failed or finished indexing (status bar).
    StateChanged,
    /// Edits to apply across files (rename, code actions), with positions in `encoding`. `reply`
    /// is set when the server asked (`workspace/applyEdit`) and waits for an answer.
    ApplyEdit { edit: Value, encoding: Encoding, reply: Option<(String, Value)> },
}

#[derive(Clone, Debug, PartialEq)]
pub enum ServerState {
    Starting,
    Ready,
    Failed(String),
}

struct Server {
    spec: ServerSpec,
    /// The folder it runs in (11.2).
    root: PathBuf,
    client: Option<Arc<Client>>,
    state: ServerState,
    /// `$/progress` operations still running (indexing…).
    busy: usize,
    restarts: u32,
    _task: Option<Task<()>>,
}

/// What a language resolved to.
#[derive(Clone, Debug)]
enum LanguageServer {
    Resolving,
    Found(ServerSpec),
    Disabled,
    Missing(Option<String>),
}

struct Document {
    language: String,
    language_id: &'static str,
    version: i32,
    /// The latest text (sent on open once the server is ready).
    text: String,
    opened: bool,
    /// Its server's folder (11.2), once found.
    root: Option<PathBuf>,
}

pub struct LspManager {
    backend: Backend,
    servers: HashMap<String, Server>,
    languages: HashMap<String, LanguageServer>,
    documents: HashMap<String, Document>,
    diagnostics: HashMap<String, Vec<lsp_types::Diagnostic>>,
    /// Whether the project's watcher sees every change under the root (recursively): only then
    /// do servers rely on Scry for file changes; otherwise they watch for themselves.
    watches_files: bool,
}

impl EventEmitter<LspEvent> for LspManager {}

impl LspManager {
    pub fn new(backend: Backend, watches_files: bool) -> Self {
        Self { backend, servers: HashMap::new(), languages: HashMap::new(), documents: HashMap::new(), diagnostics: HashMap::new(), watches_files }
    }

    /// The project's watcher started or stopped covering the root. Servers learn it in
    /// `initialize`, so running ones start again.
    pub fn set_watches_files(&mut self, watches_files: bool, cx: &mut Context<Self>) {
        if self.watches_files == watches_files {
            return;
        }
        self.watches_files = watches_files;
        if !self.servers.is_empty() {
            self.restart_all(cx);
        }
    }

    /// Files changed on disk (absolute paths, from the project's watcher): every running server
    /// hears about them, so a new file, `go mod tidy` or a checkout is picked up.
    pub fn files_changed(&self, paths: &[std::path::PathBuf]) {
        if !self.watches_files {
            return;
        }
        for server in self.servers.values().filter(|s| s.state == ServerState::Ready) {
            if let Some(client) = &server.client {
                let uris: Vec<String> = paths.iter().filter(|p| p.starts_with(&server.root)).map(|p| file_uri(p)).collect();
                client.did_change_watched_files(&uris);
            }
        }
    }

    // MARK: Documents

    /// A file tab opened (`language` from `highlight::language_name`).
    pub fn open(&mut self, path: &Path, language: &str, text: String, cx: &mut Context<Self>) {
        let uri = file_uri(path);
        let language_id = servers::language_id(language, &path.to_string_lossy());
        self.documents.insert(uri.clone(), Document { language: language.to_string(), language_id, version: 1, text, opened: false, root: None });
        self.ensure_language(language, cx);
        // Its server's folder, found alongside the server.
        let root = self.backend.language_root(language.to_string(), path.to_path_buf());
        cx.spawn(async move |this, cx| {
            let root = root.await;
            this.update(cx, |this, cx| {
                if let Some(document) = this.documents.get_mut(&uri) {
                    document.root = Some(root);
                    this.flush_opens(cx);
                }
            })
            .ok();
        })
        .detach();
    }

    /// The text changed (full sync).
    pub fn change(&mut self, path: &Path, text: String) {
        self.sync(&file_uri(path), text);
    }

    /// Sends the text if the server's copy is out of date. Requests call this first: typing is
    /// synced after a pause, but a completion after `.` must see the `.`.
    pub fn sync(&mut self, uri: &str, text: String) {
        if self.documents.get(uri).is_some_and(|d| d.text == text) {
            return;
        }
        let uri = uri.to_string();
        let client = self.client_for_uri(&uri);
        let Some(document) = self.documents.get_mut(&uri) else { return };
        document.version += 1;
        document.text = text;
        if let (Some(client), true) = (client, document.opened) {
            client.did_change(&uri, document.version, &document.text);
        }
    }

    pub fn save(&mut self, path: &Path) {
        let uri = file_uri(path);
        if let (Some(client), Some(true)) = (self.client_for_uri(&uri), self.documents.get(&uri).map(|d| d.opened)) {
            client.did_save(&uri);
        }
    }

    pub fn close(&mut self, path: &Path) {
        let uri = file_uri(path);
        if let Some(document) = self.documents.remove(&uri)
            && document.opened
            && let Some(client) = self.client_for(&document)
        {
            client.did_close(&uri);
        }
    }

    /// The diagnostics whose range covers a byte offset of `text` (for the hover card).
    pub fn diagnostics_at(&self, uri: &str, text: &str, offset: usize) -> Vec<lsp_types::Diagnostic> {
        self.diagnostics(uri)
            .iter()
            .filter(|d| {
                let start = offset_of(text, d.range.start, Encoding::Utf32);
                let end = offset_of(text, d.range.end, Encoding::Utf32);
                start <= offset && offset <= end
            })
            .cloned()
            .collect()
    }

    pub fn diagnostics(&self, uri: &str) -> &[lsp_types::Diagnostic] {
        self.diagnostics.get(uri).map(Vec::as_slice).unwrap_or(&[])
    }

    /// Every file's diagnostics, by URI (Problems, spec 11.9).
    pub fn all_diagnostics(&self) -> impl Iterator<Item = (&str, &[lsp_types::Diagnostic])> {
        self.diagnostics.iter().filter(|(_, list)| !list.is_empty()).map(|(uri, list)| (uri.as_str(), list.as_slice()))
    }

    /// Errors and warnings across the project (status bar).
    pub fn counts(&self) -> (usize, usize) {
        use lsp_types::DiagnosticSeverity as S;
        self.diagnostics.values().flatten().fold((0, 0), |(e, w), d| match d.severity {
            Some(S::ERROR) | None => (e + 1, w),
            Some(S::WARNING) => (e, w + 1),
            _ => (e, w),
        })
    }

    /// The status bar text for a file's server, if it has (or wanted) one.
    pub fn status(&self, uri: &str) -> Option<String> {
        let document = self.documents.get(uri)?;
        match self.languages.get(&document.language)? {
            LanguageServer::Resolving => Some("Finding language server…".into()),
            LanguageServer::Disabled | LanguageServer::Missing(None) => None,
            LanguageServer::Missing(Some(reason)) => Some(reason.clone()),
            LanguageServer::Found(_) => {
                let Some(server) = self.server_key(document).and_then(|key| self.servers.get(&key)) else {
                    return Some("Finding language server…".into());
                };
                Some(match &server.state {
                    ServerState::Starting => format!("{} starting…", server.spec.name),
                    ServerState::Ready if server.busy > 0 => format!("{} indexing…", server.spec.name),
                    ServerState::Ready => server.spec.name.clone(),
                    ServerState::Failed(reason) => format!("{}: {reason}", server.spec.name),
                })
            }
        }
    }

    /// The running server for a file, with the position encoding it uses.
    pub fn client_for_uri(&self, uri: &str) -> Option<Arc<Client>> {
        self.client_for(self.documents.get(uri)?)
    }

    fn client_for(&self, document: &Document) -> Option<Arc<Client>> {
        let server = self.servers.get(&self.server_key(document)?)?;
        (server.state == ServerState::Ready).then(|| server.client.clone()).flatten()
    }

    /// The document's server and its folder, once both are known.
    fn server_for(&self, document: &Document) -> Option<(ServerSpec, PathBuf)> {
        let LanguageServer::Found(spec) = self.languages.get(&document.language)? else { return None };
        Some((spec.clone(), document.root.clone()?))
    }

    /// One server per command and folder (11.2).
    fn server_key(&self, document: &Document) -> Option<String> {
        self.server_for(document).map(|(spec, root)| key_for(&spec, &root))
    }

    /// Answers a server's `workspace/applyEdit`.
    pub fn respond(&self, key: &str, id: Value, applied: bool) {
        if let Some(client) = self.servers.get(key).and_then(|s| s.client.as_ref()) {
            client.respond(id, json!({ "applied": applied }));
        }
    }

    /// Stops every server (config reloaded); open documents reconnect.
    pub fn restart_all(&mut self, cx: &mut Context<Self>) {
        self.servers.clear(); // dropping a client stops its process
        self.languages.clear();
        self.diagnostics.clear();
        let languages: Vec<String> = self.documents.values_mut().map(|d| {
            d.opened = false;
            d.language.clone()
        }).collect();
        for language in languages {
            self.ensure_language(&language, cx);
        }
        cx.emit(LspEvent::StateChanged);
    }

    // MARK: Servers

    /// Finds the language's server in the background (finding runs `--version`).
    fn ensure_language(&mut self, language: &str, cx: &mut Context<Self>) {
        if self.languages.contains_key(language) {
            return;
        }
        self.languages.insert(language.to_string(), LanguageServer::Resolving);
        let config = cx.global::<Settings>().config.lsp.clone();
        let language = language.to_string();
        let resolve = self.backend.resolve_language_server(language.clone(), config);
        cx.spawn(async move |this, cx| {
            let resolution = resolve.await;
            this.update(cx, |this, cx| {
                let state = match resolution {
                    Resolution::Found(spec) => LanguageServer::Found(spec),
                    Resolution::Disabled => LanguageServer::Disabled,
                    Resolution::NotFound(reason) => LanguageServer::Missing(reason),
                };
                this.languages.insert(language, state);
                this.flush_opens(cx);
                cx.emit(LspEvent::StateChanged);
            })
            .ok();
        })
        .detach();
    }

    fn start(&mut self, key: String, spec: ServerSpec, root: PathBuf, cx: &mut Context<Self>) {
        let restarts = self.servers.get(&key).map_or(0, |s| s.restarts);
        let (client, events) = match self.backend.start_language_server(&spec, &root) {
            Ok(pair) => pair,
            Err(error) => {
                let state = ServerState::Failed(format!("couldn't start: {error}"));
                self.servers.insert(key, Server { spec, root, client: None, state, busy: 0, restarts, _task: None });
                return;
            }
        };
        let client = Arc::new(client);
        let task_root = root.clone();
        let watches_files = self.watches_files;
        let task_key = key.clone();
        let task_client = client.clone();
        let task = cx.spawn(async move |this, cx| {
            let initialized = task_client.initialize(&task_root, watches_files).await;
            this.update(cx, |this, cx| {
                if let Some(server) = this.servers.get_mut(&task_key) {
                    server.state = match &initialized {
                        Ok(_) => ServerState::Ready,
                        Err(error) => ServerState::Failed(error.to_string()),
                    };
                }
                this.flush_opens(cx);
                cx.emit(LspEvent::StateChanged);
            })
            .ok();
            let mut events = events;
            while let Some(event) = events.next().await {
                let alive = this.update(cx, |this, cx| this.on_event(&task_key, event, cx)).is_ok();
                if !alive {
                    break;
                }
            }
        });
        self.servers.insert(key, Server { spec, root, client: Some(client), state: ServerState::Starting, busy: 0, restarts, _task: Some(task) });
    }

    fn on_event(&mut self, key: &str, event: ServerEvent, cx: &mut Context<Self>) {
        match event {
            ServerEvent::Request { id, method, params } => {
                if method == "workspace/applyEdit" {
                    let encoding = self.servers.get(key).and_then(|s| s.client.as_ref()).map_or(Encoding::Utf16, |c| c.encoding());
                    let edit = params.get("edit").cloned().unwrap_or(Value::Null);
                    cx.emit(LspEvent::ApplyEdit { edit, encoding, reply: Some((key.to_string(), id)) });
                }
            }
            ServerEvent::Notification { method, params } => match method.as_str() {
                "textDocument/publishDiagnostics" => {
                    let Some(uri) = params.get("uri").and_then(Value::as_str).map(str::to_string) else { return };
                    let diagnostics: Vec<lsp_types::Diagnostic> =
                        params.get("diagnostics").cloned().and_then(|d| serde_json::from_value(d).ok()).unwrap_or_default();
                    // Server positions → characters, as the editor counts them.
                    let encoding = self.servers.get(key).and_then(|s| s.client.as_ref()).map_or(Encoding::Utf32, |c| c.encoding());
                    let text = self.documents.get(&uri).map(|d| d.text.clone());
                    let diagnostics = match (&text, encoding) {
                        (Some(text), encoding) if encoding != Encoding::Utf32 => diagnostics
                            .into_iter()
                            .map(|mut d| {
                                d.range.start = to_char_position(text, d.range.start, encoding);
                                d.range.end = to_char_position(text, d.range.end, encoding);
                                d
                            })
                            .collect(),
                        _ => diagnostics,
                    };
                    self.diagnostics.insert(uri.clone(), diagnostics);
                    cx.emit(LspEvent::Diagnostics(uri));
                    cx.emit(LspEvent::StateChanged);
                }
                "$/progress" => {
                    let kind = params.pointer("/value/kind").and_then(Value::as_str);
                    if let Some(server) = self.servers.get_mut(key) {
                        match kind {
                            Some("begin") => server.busy += 1,
                            Some("end") => server.busy = server.busy.saturating_sub(1),
                            _ => return,
                        }
                        cx.emit(LspEvent::StateChanged);
                    }
                }
                _ => {}
            },
            // A crash: restart once, then report it.
            ServerEvent::Exited => {
                let Some(server) = self.servers.get_mut(key) else { return };
                server.client = None;
                server.busy = 0;
                let served: Vec<String> =
                    self.documents.iter().filter(|(_, d)| self.server_key(d).as_deref() == Some(key)).map(|(uri, _)| uri.clone()).collect();
                for uri in served {
                    if let Some(document) = self.documents.get_mut(&uri) {
                        document.opened = false;
                    }
                }
                let server = self.servers.get_mut(key).unwrap();
                if server.restarts == 0 {
                    server.restarts = 1;
                    let (spec, root) = (server.spec.clone(), server.root.clone());
                    self.start(key.to_string(), spec, root, cx);
                } else {
                    server.state = ServerState::Failed("crashed".into());
                }
                cx.emit(LspEvent::StateChanged);
            }
        }
    }

    /// Starts the servers documents now need, and sends `didOpen` for documents whose server
    /// is ready.
    fn flush_opens(&mut self, cx: &mut Context<Self>) {
        let needed: Vec<(ServerSpec, PathBuf)> = self.documents.values().filter(|d| !d.opened).filter_map(|d| self.server_for(d)).collect();
        for (spec, root) in needed {
            let key = key_for(&spec, &root);
            if !self.servers.contains_key(&key) {
                self.start(key, spec, root, cx);
                cx.emit(LspEvent::StateChanged);
            }
        }
        let ready: Vec<(String, Arc<Client>)> = self
            .documents
            .iter()
            .filter(|(_, d)| !d.opened)
            .filter_map(|(uri, d)| self.client_for(d).map(|c| (uri.clone(), c)))
            .collect();
        for (uri, client) in ready {
            if let Some(document) = self.documents.get_mut(&uri) {
                client.did_open(&uri, document.language_id, document.version, &document.text);
                document.opened = true;
            }
        }
    }
}

/// A server's key: its command and folder (11.2).
fn key_for(spec: &ServerSpec, root: &Path) -> String {
    format!("{} @ {}", spec.key(), root.display())
}

// MARK: Editor providers

/// Completion, hover and definitions for one file tab, through its project's server.
pub struct LspProvider {
    pub manager: WeakEntity<LspManager>,
    pub uri: String,
}

impl LspProvider {
    fn client(&self, cx: &App) -> Option<Arc<Client>> {
        self.manager.upgrade()?.read(cx).client_for_uri(&self.uri)
    }

    /// Makes sure the server has this text before a request about it.
    fn sync(&self, text: &str, cx: &mut App) {
        if let Some(manager) = self.manager.upgrade() {
            let uri = self.uri.clone();
            let text = text.to_string();
            manager.update(cx, |m, _| m.sync(&uri, text));
        }
    }

    /// `textDocument/<method>` at a byte offset, its result converted by `convert` (which also
    /// gets the text and the server's encoding).
    fn request<T: Send + 'static>(
        &self,
        method: &'static str,
        text: &Rope,
        offset: usize,
        extra: Value,
        cx: &mut App,
        convert: impl FnOnce(Value, &str, Encoding) -> Result<T> + Send + 'static,
        empty: T,
    ) -> Task<Result<T>> {
        let Some(client) = self.client(cx) else { return Task::ready(Ok(empty)) };
        let text = text.to_string();
        self.sync(&text, cx);
        let encoding = client.encoding();
        let position = position_of(&text, offset, encoding);
        let mut params = json!({ "textDocument": { "uri": self.uri }, "position": position });
        if let (Some(params), Value::Object(extra)) = (params.as_object_mut(), extra) {
            params.extend(extra);
        }
        let reply = client.request(method, params);
        cx.background_spawn(async move {
            let value = reply.await.map_err(|_| anyhow::anyhow!("the language server stopped"))?.map_err(|e| anyhow::anyhow!(e.0))?;
            convert(value, &text, encoding)
        })
    }
}

/// A server range in this text, in characters.
fn char_range(text: &str, range: lsp_types::Range, encoding: Encoding) -> lsp_types::Range {
    lsp_types::Range { start: to_char_position(text, range.start, encoding), end: to_char_position(text, range.end, encoding) }
}

impl CompletionProvider for LspProvider {
    fn completions(&self, text: &Rope, offset: usize, trigger: CompletionContext, _window: &mut Window, cx: &mut App) -> Task<Result<CompletionResponse>> {
        self.complete(text, offset, trigger, cx)
    }

    /// Identifier characters, and the server's own triggers (`.`, `::`…).
    fn is_completion_trigger(&self, _offset: usize, new_text: &str, cx: &mut App) -> bool {
        let Some(last) = new_text.chars().last() else { return false };
        last.is_alphanumeric() || last == '_' || self.is_trigger_character(last, cx)
    }
}

impl LspProvider {
    /// The server's trigger characters include `c` (`.`, `:`…).
    pub fn is_trigger_character(&self, c: char, cx: &App) -> bool {
        self.client(cx).is_some_and(|client| client.completion_triggers().iter().any(|t| t.ends_with(c)))
    }

    /// Completions at a byte offset, ranked for the word being typed: the server's items plus
    /// words from the file (just the words when there's no server).
    pub fn complete(&self, text: &Rope, offset: usize, trigger: CompletionContext, cx: &mut App) -> Task<Result<CompletionResponse>> {
        let full = text.to_string();
        let offset = offset.min(full.len());
        let query = word_before(&full, offset).to_string();
        let Some(client) = self.client(cx) else {
            // No language server: words from the file.
            return Task::ready(Ok(CompletionResponse::Array(rank(buffer_words(&full, offset, &query, &[]), &query))));
        };
        let context = completion_context(&trigger, &full, offset, &client.completion_triggers());
        let task = self.request(
            "textDocument/completion",
            text,
            offset,
            json!({ "context": context }),
            cx,
            |value, text, encoding| {
                if value.is_null() {
                    return Ok(Vec::new());
                }
                let response: CompletionResponse = serde_json::from_value(value)?;
                let mut items = match response {
                    CompletionResponse::Array(items) => items,
                    CompletionResponse::List(list) => list.items,
                };
                if encoding != Encoding::Utf32 {
                    for item in &mut items {
                        for edit in item.additional_text_edits.iter_mut().flatten() {
                            edit.range = char_range(text, edit.range, encoding);
                        }
                        match &mut item.text_edit {
                            Some(lsp_types::CompletionTextEdit::Edit(edit)) => edit.range = char_range(text, edit.range, encoding),
                            Some(lsp_types::CompletionTextEdit::InsertAndReplace(edit)) => {
                                edit.insert = char_range(text, edit.insert, encoding);
                                edit.replace = char_range(text, edit.replace, encoding);
                            }
                            None => {}
                        }
                    }
                }
                Ok(items)
            },
            Vec::new(),
        );
        cx.background_spawn(async move {
            let mut items = task.await.unwrap_or_default();
            // Words from the file after the server's items (VS Code's word-based suggestions).
            let known: Vec<String> = items.iter().map(|i| i.label.clone()).collect();
            items.extend(buffer_words(&full, offset, &query, &known));
            Ok(CompletionResponse::Array(rank(items, &query)))
        })
    }
}

/// The identifier being typed: the word characters right before `offset`.
pub fn word_before(text: &str, offset: usize) -> &str {
    let start = text[..offset].char_indices().rev().take_while(|(_, c)| c.is_alphanumeric() || *c == '_').last().map_or(offset, |(i, _)| i);
    &text[start..offset]
}

/// What to tell the server about why it's asked. The editor reports typed text as a "trigger
/// character" even for letters (`le`), which servers answer with nothing; only real trigger
/// characters (`.`, `:`…) are passed on as such, everything else is an ordinary request.
fn completion_context(trigger: &CompletionContext, text: &str, offset: usize, triggers: &[String]) -> Value {
    let typed = text[..offset].chars().last();
    match typed {
        Some(c) if trigger.trigger_kind == lsp_types::CompletionTriggerKind::TRIGGER_CHARACTER && triggers.iter().any(|t| t == &c.to_string()) => {
            json!({ "triggerKind": 2, "triggerCharacter": c.to_string() })
        }
        _ => json!({ "triggerKind": 1 }),
    }
}

/// Words in the file that match `query` (not the word being typed itself, nor `known` labels).
fn buffer_words(text: &str, offset: usize, query: &str, known: &[String]) -> Vec<lsp_types::CompletionItem> {
    if query.is_empty() {
        return Vec::new();
    }
    let typing = offset - query.len()..offset;
    let mut seen: std::collections::HashSet<&str> = known.iter().map(String::as_str).collect();
    let mut words = Vec::new();
    let mut start = None;
    for (i, c) in text.char_indices().chain(std::iter::once((text.len(), ' '))) {
        let word_char = c.is_alphanumeric() || c == '_';
        match (word_char, start) {
            (true, None) => start = Some(i),
            (false, Some(from)) => {
                start = None;
                let word = &text[from..i];
                if from == typing.start || word.len() < 2 || word == query || word.chars().next().is_some_and(|c| c.is_ascii_digit()) {
                    continue;
                }
                if score(word, query).is_some() && seen.insert(word) {
                    words.push(lsp_types::CompletionItem {
                        label: word.to_string(),
                        kind: Some(lsp_types::CompletionItemKind::TEXT),
                        detail: Some("word in this file".into()),
                        sort_text: Some(format!("~{word}")), // after the server's own items
                        ..Default::default()
                    });
                }
            }
            _ => {}
        }
    }
    words
}


impl HoverProvider for LspProvider {
    fn hover(&self, text: &Rope, offset: usize, _window: &mut Window, cx: &mut App) -> Task<Result<Option<Hover>>> {
        let task = self.hover_at(text, offset, cx);
        cx.background_spawn(async move { Ok(task.await?.map(|(hover, _)| hover)) })
    }
}

/// A "Go to" link on a hover card: its title and where it leads (positions in characters for
/// this file, the server's for others).
#[derive(Debug, Clone, PartialEq)]
pub struct HoverLink {
    pub title: String,
    pub location: lsp_types::Location,
}

/// rust-analyzer's hover actions (`actions: [{ title, commands: [{ title, command, arguments }] }]`):
/// the `rust-analyzer.gotoLocation` commands, whose argument is a `Location`.
pub fn hover_links(hover: &Value) -> Vec<HoverLink> {
    let Some(groups) = hover.get("actions").and_then(Value::as_array) else { return Vec::new() };
    groups
        .iter()
        .filter_map(|group| group.get("commands").and_then(Value::as_array))
        .flatten()
        .filter(|command| command.get("command").and_then(Value::as_str) == Some("rust-analyzer.gotoLocation"))
        .filter_map(|command| {
            let title = command.get("title")?.as_str()?.to_string();
            // A `Location`, or (newer rust-analyzer) a `LocationLink`.
            let argument = command.get("arguments")?.get(0)?.clone();
            let location = match serde_json::from_value::<lsp_types::LocationLink>(argument.clone()) {
                Ok(link) => lsp_types::Location { uri: link.target_uri, range: link.target_selection_range },
                Err(_) => serde_json::from_value(argument).ok()?,
            };
            Some(HoverLink { title, location })
        })
        .collect()
}

impl LspProvider {
    /// `textDocument/hover` at a byte offset (Scry's own hover card).
    pub fn hover_at(&self, text: &Rope, offset: usize, cx: &mut App) -> Task<Result<Option<(Hover, Vec<HoverLink>)>>> {
        let uri = self.uri.clone();
        self.request(
            "textDocument/hover",
            text,
            offset,
            Value::Null,
            cx,
            move |value, text, encoding| {
                if value.is_null() {
                    return Ok(None);
                }
                let mut links = hover_links(&value);
                for link in &mut links {
                    if link.location.uri.as_str() == uri {
                        link.location.range = char_range(text, link.location.range, encoding);
                    }
                }
                let mut hover: Hover = serde_json::from_value(value)?;
                hover.range = hover.range.map(|r| char_range(text, r, encoding));
                Ok(Some((hover, links)))
            },
            None,
        )
    }
}

impl DefinitionProvider for LspProvider {
    fn definitions(&self, text: &Rope, offset: usize, _window: &mut Window, cx: &mut App) -> Task<Result<Vec<LocationLink>>> {
        let uri = self.uri.clone();
        let backend = self.manager.upgrade().map(|m| m.read(cx).backend.clone());
        self.request(
            "textDocument/definition",
            text,
            offset,
            Value::Null,
            cx,
            move |value, text, encoding| {
                if value.is_null() {
                    return Ok(Vec::new());
                }
                let response: lsp_types::GotoDefinitionResponse = serde_json::from_value(value)?;
                let links: Vec<LocationLink> = match response {
                    lsp_types::GotoDefinitionResponse::Scalar(location) => vec![link(location)],
                    lsp_types::GotoDefinitionResponse::Array(locations) => locations.into_iter().map(link).collect(),
                    lsp_types::GotoDefinitionResponse::Link(links) => links,
                };
                // Target positions in characters: this file's text, or the target file from disk.
                Ok(links
                    .into_iter()
                    .map(|mut link| {
                        if encoding != Encoding::Utf32 {
                            let target = link.target_uri.as_str().to_string();
                            let other = (target != uri).then(|| scry_core::lsp::uri_path(&target).zip(backend.as_ref()).and_then(|(p, b)| b.read_text(&p).ok())).flatten();
                            let source = other.as_deref().unwrap_or(text);
                            link.target_range = char_range(source, link.target_range, encoding);
                            link.target_selection_range = char_range(source, link.target_selection_range, encoding);
                            link.origin_selection_range = link.origin_selection_range.map(|r| char_range(text, r, encoding));
                        }
                        link
                    })
                    .collect())
            },
            Vec::new(),
        )
    }
}

impl CodeActionProvider for LspProvider {
    fn id(&self) -> gpui::SharedString {
        "scry-lsp".into()
    }

    /// The server's actions for a range, with the diagnostics there (quick fixes need them).
    fn code_actions(&self, state: gpui::Entity<EditorState>, range: std::ops::Range<usize>, _window: &mut Window, cx: &mut App) -> Task<Result<Vec<lsp_types::CodeAction>>> {
        let (Some(client), Some(manager)) = (self.client(cx), self.manager.upgrade()) else { return Task::ready(Ok(Vec::new())) };
        let text = state.read(cx).value().to_string();
        self.sync(&text, cx);
        let encoding = client.encoding();
        let to_server = |p: lsp_types::Position| position_of(&text, offset_of(&text, p, Encoding::Utf32), encoding);
        let (start, end) = (range.start.min(text.len()), range.end.min(text.len()));
        // Stored diagnostics are in characters; the server wants its own positions back.
        let diagnostics: Vec<lsp_types::Diagnostic> = manager
            .read(cx)
            .diagnostics(&self.uri)
            .iter()
            .filter(|d| {
                let (d_start, d_end) = (offset_of(&text, d.range.start, Encoding::Utf32), offset_of(&text, d.range.end, Encoding::Utf32));
                d_start <= end && start <= d_end
            })
            .cloned()
            .map(|mut d| {
                d.range = lsp_types::Range { start: to_server(d.range.start), end: to_server(d.range.end) };
                d
            })
            .collect();
        let params = json!({
            "textDocument": { "uri": self.uri },
            "range": { "start": position_of(&text, start, encoding), "end": position_of(&text, end, encoding) },
            "context": { "diagnostics": diagnostics, "triggerKind": 1 },
        });
        let reply = client.request("textDocument/codeAction", params);
        cx.background_spawn(async move {
            let value = reply.await.map_err(|_| anyhow::anyhow!("the language server stopped"))?.map_err(|e| anyhow::anyhow!(e.0))?;
            if value.is_null() {
                return Ok(Vec::new());
            }
            let items: Vec<lsp_types::CodeActionOrCommand> = serde_json::from_value(value)?;
            Ok(items
                .into_iter()
                .map(|item| match item {
                    lsp_types::CodeActionOrCommand::CodeAction(action) => action,
                    // A bare command becomes an action that runs it.
                    lsp_types::CodeActionOrCommand::Command(command) => {
                        lsp_types::CodeAction { title: command.title.clone(), command: Some(command), ..Default::default() }
                    }
                })
                .collect())
        })
    }

    /// Applies the action's edit and / or runs its command (resolving a lazy action first).
    fn perform_code_action(&self, _state: gpui::Entity<EditorState>, action: lsp_types::CodeAction, _push_to_history: bool, _window: &mut Window, cx: &mut App) -> Task<Result<()>> {
        let Some(client) = self.client(cx) else { return Task::ready(Ok(())) };
        let manager = self.manager.clone();
        let encoding = client.encoding();
        cx.spawn(async move |cx| {
            let mut action = action;
            if action.edit.is_none() && action.command.is_none() {
                if let Ok(Ok(value)) = client.request("codeAction/resolve", serde_json::to_value(&action)?).await
                    && let Ok(resolved) = serde_json::from_value(value)
                {
                    action = resolved;
                }
            }
            if let Some(edit) = action.edit {
                let edit = serde_json::to_value(edit)?;
                manager.update(cx, |_, cx| cx.emit(LspEvent::ApplyEdit { edit, encoding, reply: None }))?;
            }
            if let Some(command) = action.command {
                // The server may send its edits back meanwhile (`workspace/applyEdit`).
                let params = json!({ "command": command.command, "arguments": command.arguments.unwrap_or_default() });
                client.request("workspace/executeCommand", params).await.ok();
            }
            Ok(())
        })
    }
}

impl LspProvider {
    /// What can be renamed at a byte offset: its byte range and the name to show. `Ok(None)`
    /// when the server says nothing renamable is there.
    pub fn prepare_rename(&self, text: &str, offset: usize, cx: &mut App) -> Task<Result<Option<(std::ops::Range<usize>, String)>>> {
        let Some(client) = self.client(cx) else { return Task::ready(Err(anyhow::anyhow!("no language server for this file"))) };
        let capabilities = client.capabilities();
        let rename = capabilities.get("renameProvider");
        if rename.is_none_or(|r| r == &Value::Bool(false)) {
            return Task::ready(Err(anyhow::anyhow!("this language server can't rename")));
        }
        let text = text.to_string();
        self.sync(&text, cx);
        let word = word_at(&text, offset);
        let prepare = rename.and_then(|r| r.get("prepareProvider")).and_then(Value::as_bool).unwrap_or(false);
        if !prepare {
            return Task::ready(Ok(word.map(|r| (r.clone(), text[r].to_string()))));
        }
        let encoding = client.encoding();
        let reply = client.request("textDocument/prepareRename", json!({ "textDocument": { "uri": self.uri }, "position": position_of(&text, offset, encoding) }));
        cx.background_spawn(async move {
            let value = reply.await.map_err(|_| anyhow::anyhow!("the language server stopped"))?.map_err(|e| anyhow::anyhow!(e.0))?;
            if value.is_null() {
                return Ok(None);
            }
            // A range, `{ range, placeholder }`, or `{ defaultBehavior }`.
            let range = value.get("range").cloned().or_else(|| value.get("start").is_some().then(|| value.clone()));
            let range = match range.map(serde_json::from_value::<lsp_types::Range>) {
                Some(Ok(range)) => offset_of(&text, range.start, encoding)..offset_of(&text, range.end, encoding),
                _ => match word {
                    Some(word) => word,
                    None => return Ok(None),
                },
            };
            let name = value.get("placeholder").and_then(Value::as_str).map(str::to_string).unwrap_or_else(|| text[range.clone()].to_string());
            Ok(Some((range, name)))
        })
    }

    /// The file's symbols (`textDocument/documentSymbol`) in document order, nested ones after
    /// their parent with a greater depth.
    pub fn document_symbols(&self, text: &str, cx: &mut App) -> Task<Result<Vec<DocSymbol>>> {
        let Some(client) = self.client(cx) else { return Task::ready(Err(anyhow::anyhow!("No language server for this file"))) };
        if client.capabilities().get("documentSymbolProvider").is_none_or(|p| p == &Value::Bool(false)) {
            return Task::ready(Err(anyhow::anyhow!("This language server has no symbols")));
        }
        let text = text.to_string();
        self.sync(&text, cx);
        let encoding = client.encoding();
        let reply = client.request("textDocument/documentSymbol", json!({ "textDocument": { "uri": self.uri } }));
        cx.background_spawn(async move {
            let value = reply.await.map_err(|_| anyhow::anyhow!("The language server stopped"))?.map_err(|e| anyhow::anyhow!(e.0))?;
            Ok(parse_document_symbols(&value, &text, encoding))
        })
    }

    /// Renames the symbol at a byte offset; the edit comes back as [`LspEvent::ApplyEdit`].
    pub fn rename(&self, text: &str, offset: usize, new_name: String, cx: &mut App) -> Task<Result<()>> {
        let Some(client) = self.client(cx) else { return Task::ready(Err(anyhow::anyhow!("no language server for this file"))) };
        self.sync(text, cx);
        let encoding = client.encoding();
        let params = json!({ "textDocument": { "uri": self.uri }, "position": position_of(text, offset, encoding), "newName": new_name });
        let reply = client.request("textDocument/rename", params);
        let manager = self.manager.clone();
        cx.spawn(async move |cx| {
            let edit = reply.await.map_err(|_| anyhow::anyhow!("the language server stopped"))?.map_err(|e| anyhow::anyhow!(e.0))?;
            if edit.is_null() {
                return Err(anyhow::anyhow!("nothing to rename here"));
            }
            manager.update(cx, |_, cx| cx.emit(LspEvent::ApplyEdit { edit, encoding, reply: None }))?;
            Ok(())
        })
    }
}

/// One of a file's symbols, for Quick Open's `@`.
#[derive(Debug, Clone, PartialEq)]
pub struct DocSymbol {
    pub name: String,
    pub detail: Option<String>,
    pub kind: lsp_types::SymbolKind,
    /// Nesting: 0 for top-level symbols.
    pub depth: usize,
    /// Byte offset of the symbol's name (its selection range).
    pub offset: usize,
}

/// A `documentSymbol` reply: hierarchical `DocumentSymbol`s or flat `SymbolInformation`s.
pub fn parse_document_symbols(value: &Value, text: &str, encoding: Encoding) -> Vec<DocSymbol> {
    fn walk(items: &[Value], depth: usize, text: &str, encoding: Encoding, out: &mut Vec<DocSymbol>) {
        for item in items {
            let Some(name) = item.get("name").and_then(Value::as_str) else { continue };
            let range = item.get("selectionRange").or_else(|| item.get("range")).or_else(|| item.pointer("/location/range"));
            let Some(Ok(range)) = range.map(|r| serde_json::from_value::<lsp_types::Range>(r.clone())) else { continue };
            let start = offset_of(text, range.start, encoding);
            // A flat symbol's range is the whole item, doc comments and attributes included: the
            // name where it's declared.
            let offset = if item.get("selectionRange").is_none() {
                let end = offset_of(text, range.end, encoding).max(start);
                name_in(text, start..end, name).unwrap_or(start)
            } else {
                start
            };
            let kind = item.get("kind").and_then(|k| serde_json::from_value(k.clone()).ok()).unwrap_or(lsp_types::SymbolKind::NULL);
            let detail = item
                .get("detail")
                .or_else(|| item.get("containerName"))
                .and_then(Value::as_str)
                .filter(|d| !d.trim().is_empty())
                .map(str::to_string);
            out.push(DocSymbol { name: name.to_string(), detail, kind, depth, offset });
            if let Some(children) = item.get("children").and_then(Value::as_array) {
                walk(children, depth + 1, text, encoding, out);
            }
        }
    }
    let mut out = Vec::new();
    if let Some(items) = value.as_array() {
        walk(items, 0, text, encoding, &mut out);
    }
    // Flat lists come in any order.
    if value.as_array().is_some_and(|items| items.iter().all(|i| i.get("location").is_some())) {
        out.sort_by_key(|s| s.offset);
    }
    out
}

/// Where `name` appears as a whole word in `range` of `text`, skipping comment, attribute and
/// decorator lines (a doc comment may mention the name before the declaration does).
fn name_in(text: &str, range: std::ops::Range<usize>, name: &str) -> Option<usize> {
    if name.is_empty() || range.end > text.len() {
        return None;
    }
    let is_word = |c: char| c.is_alphanumeric() || c == '_';
    let mut line_start = range.start;
    for line in text[range.start..range.end].split_inclusive('\n') {
        let trimmed = line.trim_start();
        let skip = ["//", "#", "/*", "*", "--", "@", "\"\"\"", "'''"].iter().any(|marker| trimmed.starts_with(marker));
        if !skip {
            for (i, _) in line.match_indices(name) {
                let before = line[..i].chars().next_back();
                let after = line[i + name.len()..].chars().next();
                if !before.is_some_and(is_word) && !after.is_some_and(is_word) {
                    return Some(line_start + i);
                }
            }
        }
        line_start += line.len();
    }
    None
}

/// The identifier around a byte offset.
pub fn word_at(text: &str, offset: usize) -> Option<std::ops::Range<usize>> {
    let is_word = |c: char| c.is_alphanumeric() || c == '_';
    let offset = offset.min(text.len());
    let start = text[..offset].char_indices().rev().take_while(|(_, c)| is_word(*c)).last().map_or(offset, |(i, _)| i);
    let end = text[offset..].char_indices().find(|(_, c)| !is_word(*c)).map_or(text.len(), |(i, _)| offset + i);
    (end > start).then_some(start..end)
}

/// The files and text edits in a workspace edit (`changes` or `documentChanges`); file
/// creations, renames and deletions are counted, not applied.
pub fn edits_by_file(edit: &Value) -> (Vec<(String, Vec<lsp_types::TextEdit>)>, usize) {
    let mut files: Vec<(String, Vec<lsp_types::TextEdit>)> = Vec::new();
    let mut skipped = 0;
    let mut add = |uri: &str, edits: Vec<lsp_types::TextEdit>| match files.iter_mut().find(|(u, _)| u == uri) {
        Some((_, existing)) => existing.extend(edits),
        None => files.push((uri.to_string(), edits)),
    };
    if let Some(changes) = edit.get("documentChanges").and_then(Value::as_array) {
        for change in changes {
            match (change.pointer("/textDocument/uri").and_then(Value::as_str), change.get("edits")) {
                (Some(uri), Some(edits)) => {
                    // Annotated edits carry extra fields; the range and text are what matter.
                    let edits: Vec<lsp_types::TextEdit> = edits.as_array().into_iter().flatten().filter_map(|e| serde_json::from_value(e.clone()).ok()).collect();
                    add(uri, edits);
                }
                _ => skipped += 1, // create / rename / delete
            }
        }
    } else if let Some(changes) = edit.get("changes").and_then(Value::as_object) {
        for (uri, edits) in changes {
            add(uri, serde_json::from_value(edits.clone()).unwrap_or_default());
        }
    }
    (files, skipped)
}

fn link(location: lsp_types::Location) -> LocationLink {
    LocationLink { origin_selection_range: None, target_uri: location.uri, target_range: location.range, target_selection_range: location.range }
}

/// Shares a provider among the editor's three slots.
pub fn providers(manager: WeakEntity<LspManager>, uri: String) -> Rc<LspProvider> {
    Rc::new(LspProvider { manager, uri })
}

#[cfg(test)]
mod tests {
    use super::*;
    use scry_core::lsp::Locator;
    use crate::file_editor::{FileEditor, FileEditorEvent};

    #[test]
    fn document_symbols_both_shapes() {
        let text = "struct A {\n    x: u8,\n}\nfn b() {}";
        let range = |line: u32, start: u32, end: u32| json!({ "start": { "line": line, "character": start }, "end": { "line": line, "character": end } });
        // Hierarchical DocumentSymbols.
        let nested = json!([
            { "name": "A", "kind": 23, "range": range(0, 0, 1), "selectionRange": range(0, 7, 8),
              "children": [{ "name": "x", "kind": 8, "detail": "u8", "range": range(1, 4, 9), "selectionRange": range(1, 4, 5) }] },
            { "name": "b", "kind": 12, "detail": " ", "range": range(3, 0, 9), "selectionRange": range(3, 3, 4) }
        ]);
        let symbols = parse_document_symbols(&nested, text, Encoding::Utf16);
        let summary: Vec<(&str, usize, usize, Option<&str>)> = symbols.iter().map(|s| (s.name.as_str(), s.depth, s.offset, s.detail.as_deref())).collect();
        assert_eq!(summary, [("A", 0, 7, None), ("x", 1, 15, Some("u8")), ("b", 0, 27, None)], "blank details dropped");
        // Flat SymbolInformations, out of order: sorted by position.
        let flat = json!([
            { "name": "b", "kind": 12, "location": { "uri": "file:///x", "range": range(3, 3, 4) } },
            { "name": "A", "kind": 23, "location": { "uri": "file:///x", "range": range(0, 7, 8) }, "containerName": "mod" }
        ]);
        let symbols = parse_document_symbols(&flat, text, Encoding::Utf16);
        assert_eq!(symbols.iter().map(|s| (s.name.as_str(), s.offset)).collect::<Vec<_>>(), [("A", 7), ("b", 27)]);
        assert_eq!(symbols[0].detail.as_deref(), Some("mod"));
        // A flat symbol spanning its doc comment and attribute: the declaration's name, not the
        // mention in the doc.
        let text = "/// Calls b.\n#[inline]\nfn b() {}\n";
        let whole = json!([{ "name": "b", "kind": 12, "location": { "uri": "file:///x", "range": { "start": { "line": 0, "character": 0 }, "end": { "line": 2, "character": 9 } } } }]);
        let symbols = parse_document_symbols(&whole, text, Encoding::Utf16);
        assert_eq!(symbols[0].offset, text.find("fn b").unwrap() + 3);
    }

    #[test]
    fn rust_analyzer_hover_links() {
        let hover = json!({
            "contents": { "kind": "markdown", "value": "x" },
            "actions": [
                { "commands": [{ "title": "Implementations", "command": "rust-analyzer.showReferences", "arguments": [] }] },
                { "title": "Go to", "commands": [
                    { "title": "Vec", "command": "rust-analyzer.gotoLocation", "arguments": [{ "uri": "file:///std/vec.rs", "range": { "start": { "line": 3, "character": 11 }, "end": { "line": 3, "character": 14 } } }] },
                    { "title": "Thing", "command": "rust-analyzer.gotoLocation", "arguments": [{ "targetUri": "file:///a.rs", "targetRange": { "start": { "line": 0, "character": 0 }, "end": { "line": 0, "character": 13 } }, "targetSelectionRange": { "start": { "line": 0, "character": 7 }, "end": { "line": 0, "character": 12 } } }] },
                    { "title": "broken", "command": "rust-analyzer.gotoLocation", "arguments": [] }
                ] }
            ]
        });
        let links = hover_links(&hover);
        assert_eq!(links.iter().map(|l| l.title.as_str()).collect::<Vec<_>>(), ["Vec", "Thing"]);
        assert_eq!(links[1].location.range.start.character, 7, "a link's selection range");
        assert_eq!((links[0].location.uri.as_str(), links[0].location.range.start.line), ("file:///std/vec.rs", 3));
        assert!(hover_links(&json!({ "contents": "x" })).is_empty());
    }
    use gpui::{Entity, TestAppContext, VisualTestContext};
    use std::time::{Duration, Instant};

    /// Runs the app's tasks until `done` (real servers answer on their own time).
    fn wait_for(vcx: &mut VisualTestContext, seconds: u64, mut done: impl FnMut(&mut VisualTestContext) -> bool) -> bool {
        let deadline = Instant::now() + Duration::from_secs(seconds);
        while Instant::now() < deadline {
            vcx.run_until_parked();
            if done(vcx) {
                return true;
            }
            std::thread::sleep(Duration::from_millis(50));
        }
        false
    }

    #[test]
    fn workspace_edits_by_file() {
        let edit = json!({ "changes": {
            "file:///a.rs": [{ "range": { "start": { "line": 0, "character": 0 }, "end": { "line": 0, "character": 1 } }, "newText": "x" }],
        } });
        let (files, skipped) = edits_by_file(&edit);
        assert_eq!((files.len(), files[0].0.as_str(), files[0].1[0].new_text.as_str(), skipped), (1, "file:///a.rs", "x", 0));
        let edit = json!({ "documentChanges": [
            { "textDocument": { "uri": "file:///a.rs", "version": 1 }, "edits": [
                { "range": { "start": { "line": 0, "character": 0 }, "end": { "line": 0, "character": 0 } }, "newText": "a", "annotationId": "x" }] },
            { "kind": "rename", "oldUri": "file:///a.rs", "newUri": "file:///b.rs" },
            { "textDocument": { "uri": "file:///a.rs", "version": 1 }, "edits": [
                { "range": { "start": { "line": 1, "character": 0 }, "end": { "line": 1, "character": 0 } }, "newText": "b" }] },
        ] });
        let (files, skipped) = edits_by_file(&edit);
        assert_eq!((files.len(), files[0].1.len(), skipped), (1, 2, 1), "edits to one file merge; file renames are counted");
        assert_eq!(word_at("let my_var = 1", 6), Some(4..10));
    }

    fn item(label: &str, sort: Option<&str>) -> lsp_types::CompletionItem {
        lsp_types::CompletionItem { label: label.into(), sort_text: sort.map(str::to_string), ..Default::default() }
    }

    #[test]
    fn completions_are_filtered_and_ordered_for_what_is_typed() {
        let items = vec![
            item("on_children_prepainted", Some("1")),
            item("image_cache", Some("0")),
            item("id", Some("5")),
            item("Identifier", Some("2")),
            item("is_dirty", Some("3")),
        ];
        let labels: Vec<String> = rank(items, "id").into_iter().map(|i| i.label).collect();
        // Exact-case prefix, then any-case prefix, then fuzzy (word starts first); image_cache
        // has no `d` and is dropped.
        assert_eq!(labels, ["id", "Identifier", "is_dirty", "on_children_prepainted"]);
        // Same match quality: the server's sortText decides.
        let labels: Vec<String> = rank(vec![item("letm", Some("9")), item("let", Some("1"))], "le").into_iter().map(|i| i.label).collect();
        assert_eq!(labels, ["let", "letm"]);
        // Nothing typed (after `.`): the server's order.
        let labels: Vec<String> = rank(vec![item("b", Some("2")), item("a", Some("1"))], "").into_iter().map(|i| i.label).collect();
        assert_eq!(labels, ["a", "b"]);
    }

    #[test]
    fn words_from_the_file() {
        let text = "let tab_index = 1;\nlet tab_count = tab";
        let words: Vec<String> = buffer_words(text, text.len(), "tab", &["tab_count".into()]).into_iter().map(|i| i.label).collect();
        assert_eq!(words, ["tab_index"], "matching words, not the one being typed nor the server's");
        assert!(buffer_words(text, text.len(), "", &[]).is_empty());
    }

    #[test]
    fn letters_are_not_sent_as_trigger_characters() {
        let typed: CompletionContext = serde_json::from_value(json!({ "triggerKind": 2, "triggerCharacter": "le" })).unwrap();
        let triggers = vec![".".to_string(), ":".to_string()];
        assert_eq!(completion_context(&typed, "  le", 4, &triggers), json!({ "triggerKind": 1 }));
        let dot: CompletionContext = serde_json::from_value(json!({ "triggerKind": 2, "triggerCharacter": "" })).unwrap();
        assert_eq!(completion_context(&dot, "a.", 2, &triggers), json!({ "triggerKind": 2, "triggerCharacter": "." }));
    }

    /// rust-analyzer, typing `le` on an empty line: the editor's own request ("trigger character
    /// `le`") gets nothing, the corrected one gets `let`. Slow (indexes std): run with
    /// `cargo test -p scry-app rust_analyzer -- --ignored`.
    #[gpui::test]
    #[ignore]
    fn rust_analyzer_completes_the_start_of_a_word(cx: &mut TestAppContext) {
        let Resolution::Found(server) = servers::resolve("rust", &HashMap::new(), &Locator::system()) else {
            eprintln!("rust-analyzer not found: skipping");
            return;
        };
        cx.executor().allow_parking();
        let dir = std::env::temp_dir().join(format!("scry-ra-{}", std::process::id()));
        std::fs::create_dir_all(dir.join("src")).unwrap();
        std::fs::write(dir.join("Cargo.toml"), "[package]\nname = \"demo\"\nversion = \"0.1.0\"\nedition = \"2021\"\n").unwrap();
        let saved = "fn main() {\n    \n}\n";
        std::fs::write(dir.join("src/main.rs"), saved).unwrap();
        let (client, _events) = Client::spawn(&server.command, &server.args, &dir).unwrap();
        let ask = |context: Value| {
            futures::executor::block_on(async {
                let uri = file_uri(&dir.join("src/main.rs"));
                client.did_change(&uri, 2, "fn main() {\n    le\n}\n");
                let params = json!({ "textDocument": { "uri": uri }, "position": { "line": 1, "character": 6 }, "context": context });
                let value = client.request("textDocument/completion", params).await.unwrap().unwrap_or(Value::Null);
                let items: Vec<lsp_types::CompletionItem> = match serde_json::from_value::<CompletionResponse>(value) {
                    Ok(CompletionResponse::Array(items)) => items,
                    Ok(CompletionResponse::List(list)) => list.items,
                    Err(_) => Vec::new(),
                };
                items.into_iter().map(|i| i.label).collect::<Vec<_>>()
            })
        };
        futures::executor::block_on(client.initialize(&dir, false)).unwrap();
        client.did_open(&file_uri(&dir.join("src/main.rs")), "rust", 1, saved);
        // Wait for indexing: retry until the corrected request answers.
        let deadline = Instant::now() + Duration::from_secs(120);
        let mut fixed = Vec::new();
        while Instant::now() < deadline && !fixed.iter().any(|l: &String| l == "let") {
            std::thread::sleep(Duration::from_millis(500));
            fixed = ask(json!({ "triggerKind": 1 }));
        }
        let kit_style = ask(json!({ "triggerKind": 2, "triggerCharacter": "le" }));
        println!("editor's request: {} items; corrected: {} items", kit_style.len(), fixed.len());
        assert!(fixed.iter().any(|l| l == "let"), "{fixed:?}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// rust-analyzer sends "Go to" links when asked (run with `--ignored`).
    #[gpui::test]
    #[ignore]
    fn rust_analyzer_sends_hover_links(cx: &mut TestAppContext) {
        let Resolution::Found(server) = servers::resolve("rust", &HashMap::new(), &Locator::system()) else {
            eprintln!("rust-analyzer not found: skipping");
            return;
        };
        cx.executor().allow_parking();
        let dir = std::env::temp_dir().join(format!("scry-ra-hover-{}", std::process::id()));
        std::fs::create_dir_all(dir.join("src")).unwrap();
        std::fs::write(dir.join("Cargo.toml"), "[package]\nname = \"demo\"\nversion = \"0.1.0\"\nedition = \"2021\"\n").unwrap();
        let text = "struct Thing;\nfn make(v: Vec<Thing>) -> Option<Thing> { None }\nfn main() {\n    make(Vec::new());\n}\n";
        std::fs::write(dir.join("src/main.rs"), text).unwrap();
        let (client, _events) = Client::spawn(&server.command, &server.args, &dir).unwrap();
        futures::executor::block_on(client.initialize(&dir, false)).unwrap();
        let uri = file_uri(&dir.join("src/main.rs"));
        client.did_open(&uri, "rust", 1, text);
        let deadline = Instant::now() + Duration::from_secs(120);
        let mut links = Vec::new();
        while Instant::now() < deadline && links.is_empty() {
            std::thread::sleep(Duration::from_millis(500));
            let params = json!({ "textDocument": { "uri": uri }, "position": { "line": 3, "character": 5 } });
            let value = futures::executor::block_on(client.request("textDocument/hover", params)).unwrap().unwrap_or(Value::Null);
            links = hover_links(&value);
        }
        let titles: Vec<&str> = links.iter().map(|l| l.title.as_str()).collect();
        println!("{titles:?}");
        assert!(titles.contains(&"Thing"), "{titles:?}");
        let thing = links.iter().find(|l| l.title == "Thing").unwrap();
        assert_eq!((thing.location.uri.as_str(), thing.location.range.start.line), (uri.as_str(), 0));
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Completion right after typing `.` (before the typing sync) sees the new text.
    #[gpui::test]
    fn completion_after_a_dot_uses_the_latest_text(cx: &mut TestAppContext) {
        if !matches!(servers::resolve("go", &HashMap::new(), &Locator::system()), Resolution::Found(_)) {
            eprintln!("gopls not found: skipping");
            return;
        }
        cx.executor().allow_parking();
        let dir = std::env::temp_dir().join(format!("scry-gopls-dot-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let dir = dir.canonicalize().unwrap(); // the backend's root is canonical
        std::fs::write(dir.join("go.mod"), "module demo\n\ngo 1.21\n").unwrap();
        let saved = "package main\n\ntype Box struct{ Width int }\n\nfunc main() {\n\tb := Box{}\n\t_ = b\n}\n";
        std::fs::write(dir.join("main.go"), saved).unwrap();
        cx.update(|cx| {
            gpui_kit::init(cx);
            cx.set_global(crate::settings::Settings::defaults());
            crate::theme::Theme::dark_2026().install(cx);
        });
        let manager = cx.new(|cx| LspManager::new(crate::backend::test_backend(dir.clone(), cx), false));
        let weak = manager.downgrade();
        let root = dir.clone();
        let window = cx.add_window(move |window, cx| FileEditor::new(crate::backend::test_backend(&root, cx), "main.go".into(), Some(weak), window, cx));
        let mut vcx = VisualTestContext::from_window(window.into(), cx);
        let uri = scry_core::lsp::file_uri(&dir.join("main.go"));
        let ready = |vcx: &mut VisualTestContext| vcx.update(|_, cx| manager.read(cx).client_for_uri(&uri).is_some());
        assert!(wait_for(&mut vcx, 60, ready), "gopls started");

        // The text now ends in `b.` — not yet sent to the server.
        let typed = saved.replace("_ = b\n", "_ = b.\n");
        let offset = typed.find("b.").unwrap() + 2;
        let provider = providers(manager.downgrade(), uri.clone());
        let trigger: CompletionContext = serde_json::from_value(json!({ "triggerKind": 2, "triggerCharacter": "." })).unwrap();
        let rope = Rope::from(typed.as_str());
        let task = vcx.update(|window, cx| provider.completions(&rope, offset, trigger, window, cx));
        let slot = std::rc::Rc::new(std::cell::RefCell::new(None));
        let sink = slot.clone();
        vcx.update(|_, cx| cx.spawn(async move |_| *sink.borrow_mut() = Some(task.await)).detach());
        assert!(wait_for(&mut vcx, 30, |_| slot.borrow().is_some()), "completion answered");
        let response = slot.borrow_mut().take().unwrap().expect("completion request");
        let labels: Vec<String> = match response {
            CompletionResponse::Array(items) => items.into_iter().map(|i| i.label).collect(),
            CompletionResponse::List(list) => list.items.into_iter().map(|i| i.label).collect(),
        };
        assert!(labels.iter().any(|l| l == "Width"), "the field is offered after `b.`: {labels:?}");

        // Typing the start of a word, reported the way the editor does it (letters as the
        // "trigger character"), still gets answers, best match first.
        let typed = saved.replace("_ = b\n", "_ = Bo\n");
        let offset = typed.find("Bo\n").unwrap() + 2;
        let trigger: CompletionContext = serde_json::from_value(json!({ "triggerKind": 2, "triggerCharacter": "Bo" })).unwrap();
        let rope = Rope::from(typed.as_str());
        let task = vcx.update(|window, cx| provider.completions(&rope, offset, trigger, window, cx));
        let sink = slot.clone();
        vcx.update(|_, cx| cx.spawn(async move |_| *sink.borrow_mut() = Some(task.await)).detach());
        assert!(wait_for(&mut vcx, 30, |_| slot.borrow().is_some()), "completion answered");
        let labels: Vec<String> = match slot.borrow_mut().take().unwrap().expect("completion request") {
            CompletionResponse::Array(items) => items.into_iter().map(|i| i.label).collect(),
            CompletionResponse::List(list) => list.items.into_iter().map(|i| i.label).collect(),
        };
        assert_eq!(labels.first().map(String::as_str), Some("Box"), "{labels:?}");
        drop(vcx);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Quick Open's `@` with the real rust-analyzer: the preview lands on the symbol's line.
    #[gpui::test]
    #[ignore]
    fn rust_analyzer_symbol_preview_lands_on_the_symbol(cx: &mut TestAppContext) {
        if !matches!(servers::resolve("rust", &HashMap::new(), &Locator::system()), Resolution::Found(_)) {
            eprintln!("rust-analyzer not found: skipping");
            return;
        }
        cx.executor().allow_parking();
        let dir = std::env::temp_dir().join(format!("scry-ra-symbols-{}", std::process::id()));
        std::fs::create_dir_all(dir.join("src")).unwrap();
        let dir = dir.canonicalize().unwrap(); // the backend's root is canonical
        std::fs::write(dir.join("Cargo.toml"), "[package]\nname = \"demo\"\nversion = \"0.1.0\"\nedition = \"2021\"\n").unwrap();
        let mut text = String::from("//! Demo.\n\nuse std::fmt;\n\n");
        for i in 0..60 {
            text.push_str(&format!("/// Doc for f{i}.\n#[inline]\nfn f{i}() -> u32 {{\n    {i}\n}}\n\n"));
        }
        text.push_str("fn main() {}\n");
        std::fs::write(dir.join("src/main.rs"), &text).unwrap();
        cx.update(|cx| {
            gpui_kit::init(cx);
            cx.set_global(crate::settings::Settings::defaults());
            crate::theme::Theme::dark_2026().install(cx);
        });
        let manager = cx.new(|cx| LspManager::new(crate::backend::test_backend(dir.clone(), cx), false));
        let weak = manager.downgrade();
        let root = dir.clone();
        let window = cx.add_window(move |window, cx| FileEditor::new(crate::backend::test_backend(&root, cx), "src/main.rs".into(), Some(weak), window, cx));
        let editor = window.root(cx).unwrap();
        let mut vcx = VisualTestContext::from_window(window.into(), cx);
        let uri = scry_core::lsp::file_uri(&dir.join("src/main.rs"));
        let ready = |vcx: &mut VisualTestContext| vcx.update(|_, cx| manager.read(cx).client_for_uri(&uri).is_some());
        assert!(wait_for(&mut vcx, 60, ready), "rust-analyzer started");
        let slot = std::rc::Rc::new(std::cell::RefCell::new(None));
        let mut symbols = Vec::new();
        for _ in 0..20 {
            let task = vcx.update(|_, cx| editor.update(cx, |e, cx| e.document_symbols(cx)));
            let sink = slot.clone();
            vcx.update(|_, cx| cx.spawn(async move |_| *sink.borrow_mut() = Some(task.await)).detach());
            assert!(wait_for(&mut vcx, 30, |_| slot.borrow().is_some()), "symbols answered");
            symbols = slot.borrow_mut().take().unwrap().unwrap_or_default();
            if symbols.iter().any(|s| s.name == "f40") {
                break;
            }
            std::thread::sleep(Duration::from_millis(500));
        }
        let f40 = symbols.iter().find(|s| s.name == "f40").expect("f40 among the symbols");
        let line = text[..f40.offset].matches('\n').count();
        assert_eq!(text.lines().nth(line), Some("fn f40() -> u32 {"), "the offset is on the fn line");
        vcx.update(|window, cx| editor.update(cx, |e, cx| e.go_to_offset(f40.offset, window, cx)));
        vcx.run_until_parked();
        let (row, selected) = vcx.update(|_, cx| editor.read(cx).cursor_for_test(cx));
        assert_eq!(row, line, "vim's cursor on the fn line");
        assert_eq!(text[..selected.start].matches('\n').count(), line, "the editor's selection too");
        drop(vcx);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A tab opened above a Cargo workspace (at `~`, say): rust-analyzer runs at the workspace,
    /// once for both crates, and answers. Before 11.2's root folders it ran at the tab's folder,
    /// found no `Cargo.toml` and answered nothing.
    #[gpui::test]
    fn rust_analyzer_runs_at_the_files_workspace(cx: &mut TestAppContext) {
        if !matches!(servers::resolve("rust", &HashMap::new(), &Locator::system()), Resolution::Found(_)) {
            eprintln!("rust-analyzer not found: skipping");
            return;
        }
        cx.executor().allow_parking();
        let tab = std::env::temp_dir().join(format!("scry-ra-root-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&tab);
        let ws = tab.join("code/ws");
        for member in ["a", "b"] {
            std::fs::create_dir_all(ws.join(member).join("src")).unwrap();
            std::fs::write(ws.join(member).join("Cargo.toml"), format!("[package]\nname = \"{member}\"\nversion = \"0.1.0\"\nedition = \"2021\"\n")).unwrap();
        }
        std::fs::write(ws.join("Cargo.toml"), "[workspace]\nmembers = [\"a\", \"b\"]\nresolver = \"2\"\n").unwrap();
        std::process::Command::new("git").args(["init", "--quiet"]).current_dir(&ws).status().unwrap();
        let tab = tab.canonicalize().unwrap();
        let ws = ws.canonicalize().unwrap();
        let a_text = "pub fn answer() -> u32 {\n    42\n}\n";
        let b_text = "pub fn twice(v: Vec<u8>) -> usize {\n    v.len() * 2\n}\n";
        std::fs::write(ws.join("a/src/lib.rs"), a_text).unwrap();
        std::fs::write(ws.join("b/src/lib.rs"), b_text).unwrap();
        cx.update(|cx| {
            gpui_kit::init(cx);
            cx.set_global(crate::settings::Settings::defaults());
            crate::theme::Theme::dark_2026().install(cx);
        });
        let manager = cx.new(|cx| LspManager::new(crate::backend::test_backend(tab.clone(), cx), false));
        let vcx = cx.add_empty_window();
        vcx.update(|_, cx| {
            manager.update(cx, |m, cx| {
                m.open(&ws.join("a/src/lib.rs"), "rust", a_text.into(), cx);
                m.open(&ws.join("b/src/lib.rs"), "rust", b_text.into(), cx);
            })
        });
        let (a, b) = (file_uri(&ws.join("a/src/lib.rs")), file_uri(&ws.join("b/src/lib.rs")));
        let ready = |vcx: &mut VisualTestContext| vcx.update(|_, cx| [&a, &b].iter().all(|uri| manager.read(cx).client_for_uri(uri).is_some()));
        assert!(wait_for(vcx, 60, ready), "rust-analyzer started for both files");
        let roots: Vec<PathBuf> = vcx.update(|_, cx| manager.read(cx).servers.values().map(|s| s.root.clone()).collect());
        assert_eq!(roots, [ws.clone()], "one server, at the workspace");

        // Hover on `len` in b answers once indexed.
        let client = vcx.update(|_, cx| manager.read(cx).client_for_uri(&b).unwrap());
        let deadline = Instant::now() + Duration::from_secs(120);
        let mut hover = Value::Null;
        while Instant::now() < deadline && hover.is_null() {
            let params = json!({ "textDocument": { "uri": b }, "position": { "line": 1, "character": 7 } });
            hover = futures::executor::block_on(client.request("textDocument/hover", params)).ok().and_then(Result::ok).unwrap_or(Value::Null);
            if hover.is_null() {
                std::thread::sleep(Duration::from_millis(500));
            }
        }
        let _ = std::fs::remove_dir_all(&tab);
        assert!(hover.to_string().contains("len"), "hover answered: {hover}");
    }

    /// End to end with the real gopls (skipped where it isn't installed): diagnostics reach the
    /// editor, and go to definition into another file asks to open it at the right line.
    #[gpui::test]
    fn real_gopls_diagnostics_and_definition(cx: &mut TestAppContext) {
        if !matches!(servers::resolve("go", &HashMap::new(), &Locator::system()), Resolution::Found(_)) {
            eprintln!("gopls not found: skipping");
            return;
        }
        cx.executor().allow_parking();
        let dir = std::env::temp_dir().join(format!("scry-gopls-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let dir = dir.canonicalize().unwrap(); // the backend's root is canonical
        std::fs::write(dir.join("go.mod"), "module demo\n\ngo 1.21\n").unwrap();
        std::fs::write(dir.join("util.go"), "package main\n\nfunc helper() int { return 1 }\n").unwrap();
        // `é` before the error: gopls counts UTF-16, the editor characters.
        std::fs::write(dir.join("main.go"), "package main\n\nfunc main() {\n\t_ = helper()\n\t_ = \"é\" + nope\n}\n").unwrap();

        cx.update(|cx| {
            gpui_kit::init(cx);
            cx.set_global(crate::settings::Settings::defaults());
            crate::theme::Theme::dark_2026().install(cx);
            crate::actions::bind_keys(cx);
        });
        let manager = cx.new(|cx| LspManager::new(crate::backend::test_backend(dir.clone(), cx), false));
        let weak = manager.downgrade();
        let root = dir.clone();
        let window = cx.add_window(move |window, cx| FileEditor::new(crate::backend::test_backend(&root, cx), "main.go".into(), Some(weak), window, cx));
        let editor: Entity<FileEditor> = window.root(cx).unwrap();
        let mut vcx = VisualTestContext::from_window(window.into(), cx);
        let opened = std::rc::Rc::new(std::cell::RefCell::new(None));
        let sink = opened.clone();
        let target = editor.clone();
        vcx.update(|window, cx| {
            editor.update(cx, |e, cx| e.focus(window, cx));
            // What the project does: diagnostics into the tab, other files opened.
            cx.subscribe(&manager, move |manager, event: &LspEvent, cx| {
                if let LspEvent::Diagnostics(uri) = event {
                    let diagnostics = manager.read(cx).diagnostics(uri).to_vec();
                    target.update(cx, |e, cx| e.set_diagnostics(&diagnostics, cx));
                }
            })
            .detach();
            cx.subscribe(&editor, move |_, event: &FileEditorEvent, _| {
                if let FileEditorEvent::OpenLocation { path, line, .. } = event {
                    *sink.borrow_mut() = Some((path.clone(), *line));
                }
            })
            .detach();
        });

        let diagnostic = |vcx: &mut VisualTestContext| -> Option<(u32, u32, String)> {
            vcx.update(|_, cx| {
                let manager = manager.read(cx);
                let uri = scry_core::lsp::file_uri(&dir.join("main.go"));
                manager.diagnostics(&uri).first().map(|d| (d.range.start.line, d.range.start.character, d.message.clone()))
            })
        };
        assert!(wait_for(&mut vcx, 60, |vcx| diagnostic(vcx).is_some()), "gopls published diagnostics");
        let (line, character, message) = diagnostic(&mut vcx).unwrap();
        assert!(message.contains("nope"), "{message}");
        assert_eq!((line, character), (4, 11), "in characters: tab, `_ = \"é\" + ` is 11 of them");
        let status = vcx.update(|_, cx| manager.read(cx).status(&scry_core::lsp::file_uri(&dir.join("main.go"))));
        assert!(status.as_deref().is_some_and(|s| s.starts_with("gopls")), "{status:?}");

        // Cursor on `helper` (line 3, character 6), then F12's action.
        vcx.update(|window, cx| {
            editor.update(cx, |e, cx| e.go_to(3, 6, window, cx));
            window.dispatch_action(Box::new(gpui_kit::component::input::GoToDefinition), cx);
        });
        assert!(wait_for(&mut vcx, 30, |_| opened.borrow().is_some()), "definition asked to open another file");
        let (path, line) = opened.borrow().clone().unwrap();
        assert!(path.ends_with("util.go"), "{path:?}");
        assert_eq!(line, 2);

        // F2's path: the box opens once the server answers prepareRename; Esc closes it.
        vcx.update(|window, cx| {
            editor.update(cx, |e, cx| {
                e.go_to(3, 6, window, cx);
                e.start_rename(None, window, cx);
            })
        });
        assert!(wait_for(&mut vcx, 30, |vcx| vcx.update(|_, cx| editor.read(cx).rename_open())), "rename box opened");
        vcx.simulate_keystrokes("escape");
        vcx.run_until_parked();
        assert!(!vcx.update(|_, cx| editor.read(cx).rename_open()), "Esc closed the rename box");

        // Rename `helper` from main.go: the edit covers both files; applied here, it's unsaved.
        let edits = std::rc::Rc::new(std::cell::RefCell::new(None));
        let sink = edits.clone();
        vcx.update(|window, cx| {
            cx.subscribe(&manager, move |_, event: &LspEvent, _| {
                if let LspEvent::ApplyEdit { edit, encoding, .. } = event {
                    *sink.borrow_mut() = Some((edit.clone(), *encoding));
                }
            })
            .detach();
            editor.update(cx, |e, cx| {
                e.go_to(3, 6, window, cx);
                e.start_rename(Some("assist".into()), window, cx);
            });
        });
        assert!(wait_for(&mut vcx, 30, |_| edits.borrow().is_some()), "rename produced an edit");
        let (edit, encoding) = edits.borrow().clone().unwrap();
        let (files, _) = edits_by_file(&edit);
        let mut names: Vec<String> = files.iter().map(|(uri, _)| uri.rsplit('/').next().unwrap().to_string()).collect();
        names.sort();
        assert_eq!(names, ["main.go", "util.go"]);
        let main_edits = files.iter().find(|(uri, _)| uri.ends_with("main.go")).unwrap().1.clone();
        vcx.update(|window, cx| editor.update(cx, |e, cx| assert!(e.apply_edits(&main_edits, encoding, window, cx))));
        let text = vcx.update(|_, cx| editor.read(cx).text(cx));
        assert!(text.contains("_ = assist()"), "{text}");
        assert!(vcx.update(|_, cx| editor.read(cx).is_dirty()), "renamed but not saved");

        // Code actions for the error line come back from the server without failing.
        let actions = vcx.update(|window, cx| {
            let state = editor.read(cx).state_entity().unwrap();
            let provider = editor.read(cx).provider().unwrap();
            let start = text.find("nope").unwrap();
            provider.code_actions(state, start..start + 4, window, cx)
        });
        let slot = std::rc::Rc::new(std::cell::RefCell::new(None));
        let sink = slot.clone();
        vcx.update(|_, cx| cx.spawn(async move |_| *sink.borrow_mut() = Some(actions.await)).detach());
        assert!(wait_for(&mut vcx, 30, |_| slot.borrow().is_some()), "code actions answered");
        let result = slot.borrow_mut().take();
        assert!(result.unwrap().is_ok(), "codeAction request succeeded");
        drop(vcx);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
