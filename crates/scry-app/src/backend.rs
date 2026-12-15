//! The app's one handle to a project's machine (client-server.md 3): every git call, file read or
//! write, Explorer operation, the watcher, terminals' PTYs and language servers go through
//! [`Backend`], so views never touch the disk themselves.
//!
//! Two implementations sit behind the same methods: a connection to a Scry server (the daemon,
//! client-server.md Phase 2), and `scry-core` run in-process on GPUI's background executor (tests,
//! and the fallback when the daemon can't be started).
//!
//! Paths are the project's: repo-relative strings, or absolute paths on its machine. Errors are
//! strings, since they cross a wire.
//!
//! Methods returning a [`Task`] run off the UI thread. The few synchronous ones (file read / write
//! for the editor, `list_dir`, `is_file`, starting terminals and language servers) block on the
//! server; fine over a local socket, and they become async before remote hosts (Phase 3).

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock};

use futures::channel::mpsc::{UnboundedReceiver, unbounded};
use futures::StreamExt as _;
use gpui::{App, BackgroundExecutor, Task};
use scry_core::file_ops::{self, ReadError};
use scry_core::graph::{self, Commit};
use scry_core::lsp::{Client, Locator, Resolution, ServerEvent, ServerSpec, servers};
use scry_core::pty::Pty;
use scry_core::{Change, CommitOptions, Contents, FileEntry, Head, LspServerConfig, RepoWatcher, Repository, Side, Status, WatchEvent};
use scry_proto::{Opened, Request, ThreadSnapshot};
use serde::de::DeserializeOwned;

use crate::connection::{CLOSED, Connection, LspReader, LspWriter, TerminalUpdate, ThreadNotice, ThreadUpdate};
use crate::hosts::{Hosts, Location};
use crate::link::Link;

/// A running terminal's process side: write input, resize, read the foreground process's name,
/// kill. A local one dies when dropped; a server's keeps running until killed (4.7).
pub enum TerminalChannel {
    Local(Pty),
    Remote {
        connection: Arc<Connection>,
        id: u64,
        process: Arc<Mutex<(Option<String>, Option<PathBuf>)>>,
        /// The grid (columns, rows) the server's snapshot is laid out for (older servers don't say).
        snapshot_size: Option<(u16, u16)>,
    },
}

impl TerminalChannel {
    pub fn write(&mut self, bytes: &[u8]) {
        match self {
            TerminalChannel::Local(pty) => pty.write(bytes),
            TerminalChannel::Remote { connection, id, .. } => connection.send(scry_proto::Frame::Terminal { id: *id, data: bytes.to_vec() }),
        }
    }

    /// The grid the attach snapshot is laid out for: replay it into an engine of this size.
    pub fn snapshot_size(&self) -> Option<(u16, u16)> {
        match self {
            TerminalChannel::Local(_) => None,
            TerminalChannel::Remote { snapshot_size, .. } => *snapshot_size,
        }
    }

    /// The server's id for it (a local one has none).
    pub fn server_id(&self) -> Option<u64> {
        match self {
            TerminalChannel::Local(_) => None,
            TerminalChannel::Remote { id, .. } => Some(*id),
        }
    }

    pub fn resize(&mut self, cols: u16, rows: u16) {
        match self {
            TerminalChannel::Local(pty) => pty.resize(cols, rows),
            TerminalChannel::Remote { connection, id, .. } => connection.notify(Request::TerminalResize { id: *id, size: (cols, rows) }),
        }
    }

    /// The foreground process's name and working directory (spec 12.2, 12.6).
    pub fn process(&self) -> (Option<String>, Option<PathBuf>) {
        match self {
            TerminalChannel::Local(pty) => pty.process(),
            TerminalChannel::Remote { process, .. } => process.lock().unwrap().clone(),
        }
    }

    /// Ends the shell on purpose (closing or restarting its tab).
    pub fn kill(&mut self) {
        match self {
            TerminalChannel::Local(pty) => pty.kill(),
            TerminalChannel::Remote { connection, id, .. } => {
                connection.unroute_terminal(*id);
                connection.notify(Request::TerminalKill { id: *id });
            }
        }
    }
}

impl Drop for TerminalChannel {
    fn drop(&mut self) {
        // Detaching (the window closing) leaves a server's terminal running; stop routing to it.
        if let TerminalChannel::Remote { connection, id, .. } = self {
            connection.unroute_terminal(*id);
        }
    }
}

/// What a terminal's output stream carries.
pub enum TerminalOutput {
    Bytes(Vec<u8>),
    /// The shell exited.
    Exited,
    /// The connection to its server dropped; the shell may still be running there (6A.3).
    Lost,
}

/// Keeps the project's file watcher running; dropping it stops the watcher.
pub enum WatchGuard {
    Local(#[allow(dead_code)] RepoWatcher),
    Remote { connection: Arc<Connection>, id: u64 },
}

impl Drop for WatchGuard {
    fn drop(&mut self) {
        if let WatchGuard::Remote { connection, id } = self {
            connection.unroute_watch(*id);
            connection.notify(Request::Unwatch { id: *id });
        }
    }
}

enum Machine {
    Local(Repository),
    Remote { link: Arc<Link>, name: String },
}

struct Inner {
    /// The SSH host (`None`: this machine, through the daemon or in-process).
    host: Option<String>,
    root: PathBuf,
    /// The repository containing `root`, when known (from `open`).
    git_root: Option<PathBuf>,
    machine: Machine,
    executor: BackgroundExecutor,
}

/// A project on its machine. Cheap to clone.
#[derive(Clone)]
pub struct Backend {
    inner: Arc<Inner>,
}

impl PartialEq for Backend {
    fn eq(&self, other: &Self) -> bool {
        self.inner.root == other.inner.root && self.inner.host == other.inner.host
    }
}

impl Backend {
    /// Opens the location's folder (any folder, spec 3.1) on its host's server (a remote host
    /// must be connected already; see `Workspace::open_location`). Without a local daemon, a
    /// local path runs in-process.
    pub fn open(location: &Location, cx: &App) -> Result<Self, String> {
        let executor = cx.background_executor().clone();
        let link = cx.try_global::<Hosts>().and_then(|h| h.link(location.host.as_deref()));
        match (link, &location.host) {
            (Some(link), host) => {
                let opened: Opened = decode(link.connection().request_blocking(Request::Open { path: location.path.clone() }))?;
                let machine = Machine::Remote { link, name: opened.name };
                Ok(Self { inner: Arc::new(Inner { host: host.clone(), root: opened.root, git_root: opened.git_root, machine, executor }) })
            }
            (None, Some(host)) => Err(format!("Not connected to {host}")),
            (None, None) => {
                let folder = scry_core::repository::open_folder(&location.path)?;
                let mut backend = Self::new(Repository::new(&folder.root), executor);
                Arc::get_mut(&mut backend.inner).expect("new").git_root = folder.git_root;
                Ok(backend)
            }
        }
    }

    /// The same machine and connection, for another folder on it: the Explorer's folder, the
    /// repository Source Control shows (spec 12.6). Paths are then relative to `root`.
    pub fn at(&self, root: impl Into<PathBuf>) -> Self {
        let root = root.into();
        if root == self.inner.root {
            return self.clone();
        }
        let machine = match &self.inner.machine {
            Machine::Local(_) => Machine::Local(Repository::new(&root)),
            Machine::Remote { link, .. } => Machine::Remote { link: link.clone(), name: folder_name(&root) },
        };
        let root = match &machine {
            Machine::Local(repository) => repository.root().to_path_buf(),
            Machine::Remote { .. } => root,
        };
        Self { inner: Arc::new(Inner { host: self.inner.host.clone(), root, git_root: None, machine, executor: self.inner.executor.clone() }) }
    }

    /// The repository containing the opened folder, as `open` found it.
    pub fn git_root(&self) -> Option<&Path> {
        self.inner.git_root.as_deref()
    }

    /// The top of the repository containing `path` on this machine, if any.
    pub fn discover(&self, path: PathBuf) -> Task<Option<PathBuf>> {
        let request = path.clone();
        self.run_infallible(move |_| Repository::discover_root(&path), |_| Request::Discover { path: request }, |_| None)
    }

    /// Files under the folder outside git, for Quick Open (spec 9.4).
    pub fn walk(&self, cap: usize) -> Task<Vec<String>> {
        self.run_infallible(move |repo| scry_core::files::walk(repo.root(), cap), |root| Request::Walk { root, cap }, |_| Vec::new())
    }

    /// The query across the project's files (spec 6.8), on the server for a remote project.
    /// `files` limits it to those (relative paths).
    pub fn search(&self, files: Option<Vec<String>>, query: scry_core::search::Query, include: String, exclude: String, cap: usize) -> Task<Result<scry_core::search::SearchResult, String>> {
        let (q, i, e, f) = (query.clone(), include.clone(), exclude.clone(), files.clone());
        self.run(
            move |repo| scry_core::search::search_files(repo.root(), f, &q, &i, &e, cap),
            move |root| Request::Search { root, files, query, include, exclude, cap },
        )
    }

    /// Replace All in a file that isn't open (an absolute path): the matches at `ranges` that
    /// still match. How many were replaced.
    pub fn replace_in_file(&self, path: PathBuf, query: scry_core::search::Query, ranges: Vec<std::ops::Range<usize>>, replacement: String) -> Task<Result<usize, String>> {
        let (p, q, r, t) = (path.clone(), query.clone(), ranges.clone(), replacement.clone());
        self.run(
            move |_| scry_core::search::replace_in_file(&p, &q, &r, &t),
            move |_| Request::ReplaceInFile { path, query, ranges, replacement },
        )
    }

    /// An in-process backend for a repository already found (tests use any folder).
    pub fn new(repository: Repository, executor: BackgroundExecutor) -> Self {
        let root = repository.root().to_path_buf();
        Self { inner: Arc::new(Inner { host: None, root, git_root: None, machine: Machine::Local(repository), executor }) }
    }

    /// The SSH host the project is on (`None`: this machine).
    pub fn host(&self) -> Option<&str> {
        self.inner.host.as_deref()
    }

    /// Whether the project is on another machine (Reveal in Finder, Finder drops change).
    pub fn is_remote(&self) -> bool {
        self.inner.host.is_some()
    }


    pub fn root(&self) -> &Path {
        &self.inner.root
    }

    pub fn name(&self) -> String {
        match &self.inner.machine {
            Machine::Local(repository) => repository.name(),
            Machine::Remote { name, .. } => name.clone(),
        }
    }

    fn link(&self) -> Option<&Arc<Link>> {
        match &self.inner.machine {
            Machine::Local(_) => None,
            Machine::Remote { link, .. } => Some(link),
        }
    }

    /// The server connection to use now (a new one after a reconnect).
    fn connection(&self) -> Option<Arc<Connection>> {
        self.link().map(|link| link.connection())
    }

    /// Whether the project's server is reachable now (in-process: always).
    pub fn is_connected(&self) -> bool {
        self.link().is_none_or(|link| link.is_connected())
    }

    /// Why the project's server isn't reachable, while it's reconnecting (6A.3).
    pub fn link_state(&self) -> Option<crate::link::LinkState> {
        self.link().map(|link| link.state()).filter(|state| *state != crate::link::LinkState::Connected)
    }

    /// Hears the link's changes: lost, retrying, back (none for an in-process project).
    pub fn link_changes(&self) -> Option<UnboundedReceiver<()>> {
        self.link().map(|link| link.subscribe())
    }

    /// Bumped by every new connection, so a view can tell it reconnected.
    pub fn link_generation(&self) -> u64 {
        self.link().map_or(0, |link| link.generation())
    }

    /// Runs `local` on the repository off the UI thread, or asks the server with `remote`.
    fn run<T: DeserializeOwned + Send + 'static>(
        &self,
        local: impl FnOnce(&Repository) -> Result<T, String> + Send + 'static,
        remote: impl FnOnce(PathBuf) -> Request,
    ) -> Task<Result<T, String>> {
        match &self.inner.machine {
            Machine::Local(repository) => {
                let repository = repository.clone();
                self.inner.executor.spawn(async move { local(&repository) })
            }
            Machine::Remote { link, .. } => {
                let reply = link.connection().request(remote(self.inner.root.clone()));
                self.inner.executor.spawn(async move { decode(reply.await.unwrap_or_else(|_| Err(CLOSED.into()))) })
            }
        }
    }

    /// Like `run`, for results that can't fail locally: a server error gives `fallback`.
    fn run_infallible<T: DeserializeOwned + Send + 'static>(
        &self,
        local: impl FnOnce(&Repository) -> T + Send + 'static,
        remote: impl FnOnce(PathBuf) -> Request,
        fallback: impl FnOnce(String) -> T + Send + 'static,
    ) -> Task<T> {
        let task = self.run(move |repo| Ok(local(repo)), remote);
        self.inner.executor.spawn(async move { task.await.unwrap_or_else(fallback) })
    }

    /// Asks the server and waits (the synchronous methods).
    fn blocking<T: DeserializeOwned>(&self, connection: &Connection, request: Request) -> Result<T, String> {
        decode(connection.request_blocking(request))
    }

    // MARK: Repo (spec 2.3, Article 6)

    pub fn head(&self) -> Task<Result<Head, String>> {
        self.run(|repo| repo.head().map_err(|e| e.to_string()), |root| Request::Head { root })
    }

    pub fn status(&self) -> Task<Result<Status, String>> {
        self.run(|repo| repo.status().map_err(|e| e.to_string()), |root| Request::Status { root })
    }

    /// Both sides of a change in the working tree or index.
    pub fn contents(&self, change: Change) -> Task<Contents> {
        let request = change.clone();
        self.run_infallible(move |repo| repo.contents(&change), |root| Request::Contents { root, change: request }, |_| missing())
    }

    /// Both sides of a change in a commit.
    pub fn commit_contents(&self, commit: String, change: Change) -> Task<Contents> {
        let (request_commit, request_change) = (commit.clone(), change.clone());
        self.run_infallible(
            move |repo| scry_core::content::load_commit(repo.root(), &commit, &change),
            |root| Request::CommitContents { root, commit: request_commit, change: request_change },
            |_| missing(),
        )
    }

    /// A file's staged text (the git gutter's base).
    pub fn index_text(&self, path: String) -> Task<Option<String>> {
        let request = path.clone();
        self.run_infallible(move |repo| scry_core::content::index_text(repo.root(), &path), |root| Request::IndexText { root, path: request }, |_| None)
    }

    /// The work tree's files (the Explorer, Quick Open).
    pub fn files(&self) -> Task<Result<Vec<FileEntry>, String>> {
        self.run(|repo| repo.files().map_err(|e| e.to_string()), |root| Request::Files { root })
    }

    /// One folder's entries (lazily listed Explorer folders). Synchronous.
    pub fn list_dir(&self, path: &str, ignored: bool) -> Vec<FileEntry> {
        match &self.inner.machine {
            Machine::Local(repository) => repository.list_dir(path, ignored),
            Machine::Remote { link, .. } => self
                .blocking(&link.connection(), Request::ListDir { root: self.inner.root.clone(), path: path.into(), ignored })
                .unwrap_or_default(),
        }
    }

    pub fn log(&self) -> Task<Result<Vec<Commit>, String>> {
        self.run(|repo| graph::log(repo.root()).map_err(|e| e.to_string()), |root| Request::Log { root })
    }

    pub fn commit_files(&self, id: String) -> Task<Result<Vec<Change>, String>> {
        let request = id.clone();
        self.run(move |repo| graph::commit_files(repo.root(), &id).map_err(|e| e.to_string()), |root| Request::CommitFiles { root, id: request })
    }

    pub fn stage(&self, changes: Vec<Change>) -> Task<Result<(), String>> {
        let request = changes.clone();
        self.run(move |repo| repo.stage(&changes).map_err(|e| e.to_string()), |root| Request::Stage { root, changes: request })
    }

    pub fn unstage(&self, changes: Vec<Change>) -> Task<Result<(), String>> {
        let request = changes.clone();
        self.run(move |repo| repo.unstage(&changes).map_err(|e| e.to_string()), |root| Request::Unstage { root, changes: request })
    }

    /// Discards changes; untracked files go to the Trash (spec 6.6).
    pub fn discard(&self, changes: Vec<Change>) -> Task<Result<(), String>> {
        let request = changes.clone();
        self.run(move |repo| repo.discard(&changes, file_ops::move_to_trash).map_err(|e| e.to_string()), |root| Request::Discard { root, changes: request })
    }

    /// Commits (or amends). Returns the new commit's short id; git's full output on failure.
    pub fn commit(&self, message: String, options: CommitOptions) -> Task<Result<String, String>> {
        let request = message.clone();
        self.run(move |repo| repo.commit(&message, options).map_err(|e| e.0), move |root| Request::Commit { root, message: request, options })
    }

    /// Pushes. Returns where it pushed to.
    pub fn push(&self) -> Task<Result<String, String>> {
        self.run(|repo| repo.push().map_err(|e| e.to_string()), |root| Request::Push { root })
    }

    /// Generate Commit Message (spec 6.5): runs the command (`setting`, else `claude -p` on the
    /// project machine's PATH) on the changes.
    pub fn generate_commit_message(&self, setting: Option<String>) -> Task<Result<String, String>> {
        let request = setting.clone();
        self.run(
            move |repo| {
                use scry_core::commit_message as cm;
                let root = repo.root();
                let changes = cm::changes(root).ok_or("No changes to describe")?;
                let path = std::env::var("PATH").ok();
                let (program, args) = cm::command(setting.as_deref(), path.as_deref())
                    .ok_or("No commit message command: set commit_message_command in config.toml (or install Claude Code)")?;
                cm::generate(root, &program, &args, &changes)
            },
            |root| Request::GenerateCommitMessage { root, setting: request },
        )
    }

    // MARK: Files (spec 7.2, 9.2)

    /// Reads a file for the editor (an absolute path). Synchronous.
    pub fn read_text(&self, path: &Path) -> Result<String, ReadError> {
        match self.connection() {
            None => file_ops::read_text(path),
            Some(connection) => self
                .blocking::<Result<String, ReadError>>(&connection, Request::ReadText { path: path.to_path_buf() })
                .unwrap_or_else(|e| Err(ReadError::Unreadable(e))),
        }
    }

    /// Saves a file atomically (an absolute path). Synchronous.
    pub fn write_atomic(&self, path: &Path, text: &str) -> std::io::Result<()> {
        match self.connection() {
            None => file_ops::write_atomic(path, text),
            Some(connection) => self
                .blocking::<()>(&connection, Request::WriteAtomic { path: path.to_path_buf(), text: text.into() })
                .map_err(std::io::Error::other),
        }
    }

    /// A file's text as it is on disk now (an absolute path), or `None` if it's gone: the editor's
    /// check after every refresh, so it's async (client-server.md 3).
    pub fn read_disk(&self, path: &Path) -> Task<Option<Result<String, ReadError>>> {
        let path = path.to_path_buf();
        match self.connection() {
            None => self.inner.executor.spawn(async move { path.exists().then(|| file_ops::read_text(&path)) }),
            Some(connection) => {
                let reply = connection.request(Request::ReadDisk { path });
                self.inner.executor.spawn(async move { decode(reply.await.unwrap_or_else(|_| Err(CLOSED.into()))).unwrap_or(None) })
            }
        }
    }

    /// The newest file in `dir` (`~` for the project machine's home) with extension `ext` changed
    /// since `since_ms`, and when: an agent's plan file (spec 12.7).
    pub fn newest_file(&self, dir: PathBuf, ext: String, since_ms: u64) -> Task<Option<(PathBuf, u64)>> {
        match self.connection() {
            None => self.inner.executor.spawn(async move { file_ops::newest_file(&dir, &ext, since_ms) }),
            Some(connection) => {
                let reply = connection.request(Request::NewestFile { dir, ext, since_ms });
                self.inner.executor.spawn(async move { decode(reply.await.unwrap_or_else(|_| Err(CLOSED.into()))).unwrap_or(None) })
            }
        }
    }

    /// Whether a repo-relative or absolute path is a file. Synchronous.
    pub fn is_file(&self, path: impl AsRef<Path>) -> bool {
        let path = self.root().join(path);
        match self.connection() {
            None => path.is_file(),
            Some(connection) => self.blocking(&connection, Request::IsFile { path }).unwrap_or(false),
        }
    }

    /// Creates a file or folder in `parent`. Returns its relative path.
    pub fn create(&self, parent: String, name: String, folder: bool) -> Task<Result<String, String>> {
        let (request_parent, request_name) = (parent.clone(), name.clone());
        self.run(
            move |repo| if folder { file_ops::create_folder(repo.root(), &parent, &name) } else { file_ops::create_file(repo.root(), &parent, &name) },
            move |root| Request::Create { root, parent: request_parent, name: request_name, folder },
        )
    }

    pub fn rename(&self, path: String, name: String) -> Task<Result<String, String>> {
        let (request_path, request_name) = (path.clone(), name.clone());
        self.run(move |repo| file_ops::rename_path(repo.root(), &path, &name), |root| Request::Rename { root, path: request_path, name: request_name })
    }

    pub fn move_path(&self, from: String, into: String) -> Task<Result<String, String>> {
        let (request_from, request_into) = (from.clone(), into.clone());
        self.run(move |repo| file_ops::move_path(repo.root(), &from, &into), |root| Request::MovePath { root, from: request_from, into: request_into })
    }

    /// Copies `from` into `into`. Returns the copy's relative path and whether it's a folder.
    pub fn copy_path(&self, from: String, into: String) -> Task<Result<(String, bool), String>> {
        let (request_from, request_into) = (from.clone(), into.clone());
        self.run(
            move |repo| {
                let path = file_ops::copy_path(repo.root(), &from, &into)?;
                let is_dir = repo.root().join(&path).is_dir();
                Ok((path, is_dir))
            },
            |root| Request::CopyPath { root, from: request_from, into: request_into },
        )
    }

    /// Copies files dropped from Finder into `into`, each tried: its relative path and whether
    /// it's a folder, or the error. On another machine they're read here and uploaded (4.5).
    pub fn copy_external(&self, sources: Vec<PathBuf>, into: String) -> Task<Vec<Result<(String, bool), String>>> {
        if self.is_remote()
            && let Some(connection) = self.connection()
        {
            let root = self.inner.root.clone();
            return self.inner.executor.spawn(async move { upload(&connection, root, sources, into).await });
        }
        let (request_sources, request_into) = (sources.clone(), into.clone());
        let count = sources.len();
        self.run_infallible(
            move |repo| {
                sources
                    .iter()
                    .map(|source| file_ops::copy_external(repo.root(), source, &into).map(|path| (path, source.is_dir())))
                    .collect()
            },
            |root| Request::CopyExternal { root, sources: request_sources, into: request_into },
            move |e| vec![Err(e); count],
        )
    }

    /// Moves a repo-relative path to the Trash.
    pub fn trash(&self, path: String) -> Task<Result<(), String>> {
        let request = path.clone();
        self.run(move |repo| file_ops::move_to_trash(&repo.root().join(&path)).map_err(|e| e.to_string()), |root| Request::Trash { root, path: request })
    }

    // MARK: Unsaved buffers (client-server.md 4.6)

    /// The unsaved text the server kept for a file (an absolute path) from before this client
    /// attached. Each is handed out once.
    pub fn take_unsaved(&self, path: &Path) -> Option<String> {
        self.link().and_then(|link| link.take_buffer(path))
    }

    /// Tells the server a file's latest unsaved text (in-process: the app's own server, so its
    /// agents read it too, client-server.md 4.9).
    pub fn buffer_update(&self, path: &Path, text: String) {
        if let Ok(connection) = self.threads() {
            connection.notify(Request::BufferUpdate { path: path.to_path_buf(), text });
        }
    }

    /// Tells the server a file has no unsaved changes any more.
    pub fn buffer_clean(&self, path: &Path) {
        if let Ok(connection) = self.threads() {
            connection.notify(Request::BufferClean { path: path.to_path_buf() });
        }
    }

    // MARK: Watching (spec 2.4, 6.3)

    pub fn watch(&self) -> Result<(WatchGuard, UnboundedReceiver<WatchEvent>), String> {
        let (tx, rx) = unbounded();
        match &self.inner.machine {
            Machine::Local(repository) => {
                let watcher = RepoWatcher::start(repository, move |event| {
                    let _ = tx.unbounded_send(event);
                })
                .map_err(|e| e.to_string())?;
                Ok((WatchGuard::Local(watcher), rx))
            }
            Machine::Remote { link, .. } => {
                let connection = link.connection();
                let id: u64 = self.blocking(&connection, Request::Watch { root: self.inner.root.clone() })?;
                connection.route_watch(id, tx);
                Ok((WatchGuard::Remote { connection, id }, rx))
            }
        }
    }

    // MARK: Terminals (Article 12)

    /// Starts a login shell in `cwd`, else the project root (running `agent` first, spec 12.3).
    /// Returns its channel and its output; an empty chunk means it exited. `env` is for an
    /// in-process shell; a server sets its own (4.7).
    pub fn spawn_terminal(
        &self,
        cwd: Option<PathBuf>,
        size: (u16, u16),
        agent: Option<&str>,
        env: Vec<(String, String)>,
    ) -> Result<(TerminalChannel, UnboundedReceiver<TerminalOutput>), String> {
        match self.connection() {
            None => {
                let (pty, mut chunks) = Pty::spawn(cwd.as_deref().unwrap_or(self.root()), size, agent, &env)?;
                let (tx, output) = unbounded();
                self.inner
                    .executor
                    .spawn(async move {
                        while let Some(chunk) = chunks.next().await {
                            let exited = chunk.is_empty();
                            let item = if exited { TerminalOutput::Exited } else { TerminalOutput::Bytes(chunk) };
                            if tx.unbounded_send(item).is_err() || exited {
                                break;
                            }
                        }
                    })
                    .detach();
                Ok((TerminalChannel::Local(pty), output))
            }
            Some(connection) => {
                let request = Request::TerminalSpawn { root: self.inner.root.clone(), cwd, size, agent: agent.map(str::to_string) };
                let id: u64 = self.blocking(&connection, request)?;
                self.attach_terminal(id)
            }
        }
    }

    /// Picks up a terminal running on the server: its output starts with a snapshot of the
    /// screen and scrollback (4.7).
    pub fn attach_terminal(&self, id: u64) -> Result<(TerminalChannel, UnboundedReceiver<TerminalOutput>), String> {
        let connection = self.connection().ok_or("Only a server's terminals can be attached")?;
        self.attach_terminal_on(connection, id)
    }

    /// Attaches to the terminal an agent's command runs in (spec 14.2), on the server its
    /// threads run on (the app's in-process one with no daemon).
    pub fn attach_agent_terminal(&self, id: u64) -> Result<(TerminalChannel, UnboundedReceiver<TerminalOutput>), String> {
        self.attach_terminal_on(self.threads()?, id)
    }

    fn attach_terminal_on(&self, connection: Arc<Connection>, id: u64) -> Result<(TerminalChannel, UnboundedReceiver<TerminalOutput>), String> {
        let (updates_tx, mut updates) = unbounded();
        connection.route_terminal(id, updates_tx);
        let snapshot_size = match self.blocking::<Option<(u16, u16)>>(&connection, Request::TerminalAttach { id }) {
            Ok(size) => size.filter(|(cols, rows)| *cols > 0 && *rows > 0),
            Err(e) => {
                connection.unroute_terminal(id);
                return Err(e);
            }
        };
        let process = Arc::new(Mutex::new((None, None)));
        let (output_tx, output) = unbounded();
        let process_name = process.clone();
        self.inner
            .executor
            .spawn(async move {
                while let Some(update) = updates.next().await {
                    match update {
                        TerminalUpdate::Output(bytes) if !bytes.is_empty() => {
                            if output_tx.unbounded_send(TerminalOutput::Bytes(bytes)).is_err() {
                                return;
                            }
                        }
                        TerminalUpdate::Output(_) => {}
                        TerminalUpdate::Process(name, cwd) => *process_name.lock().unwrap() = (name, cwd),
                        TerminalUpdate::Exited => {
                            let _ = output_tx.unbounded_send(TerminalOutput::Exited);
                            return;
                        }
                    }
                }
                // The routes went with the connection (or the channel was dropped).
                let _ = output_tx.unbounded_send(TerminalOutput::Lost);
            })
            .detach();
        Ok((TerminalChannel::Remote { connection, id, process, snapshot_size }, output))
    }

    /// Whether closing the project can leave its terminals and unsaved edits on a server (5.2).
    pub fn can_detach(&self) -> bool {
        self.connection().is_some()
    }

    /// The project tab is detaching: keeps its terminals and unsaved text, here and on the
    /// server, for when the folder is opened again.
    pub fn keep_for_later(&self, terminals: Vec<u64>, buffers: Vec<(PathBuf, String)>) {
        if let Some(link) = self.link() {
            for (path, text) in &buffers {
                link.connection().notify(Request::BufferUpdate { path: path.clone(), text: text.clone() });
            }
            link.keep_for_later(&self.inner.root, terminals, buffers);
        }
    }

    /// The server's terminals running in this project from before this client attached, oldest
    /// first. Each is handed out once.
    pub fn take_running_terminals(&self) -> Vec<u64> {
        self.link().map(|link| link.take_terminals(&self.inner.root)).unwrap_or_default()
    }

    // MARK: Language servers (Article 11)

    /// Finds a language's server on the project's machine (finding runs `--version`).
    pub fn resolve_language_server(&self, language: String, config: HashMap<String, LspServerConfig>) -> Task<Resolution> {
        let (request_language, request_config) = (language.clone(), config.clone());
        self.run_infallible(
            move |_| servers::resolve(&language, &config, &Locator::system()),
            |_| Request::ResolveLanguageServer { language: request_language, config: request_config },
            |e| Resolution::NotFound(Some(e)),
        )
    }

    /// The folder a language server for `file` (absolute) runs in: its project, found from
    /// marker files no higher than this folder (spec 11.2).
    pub fn language_root(&self, language: String, file: PathBuf) -> Task<PathBuf> {
        let backend = self.clone();
        let repo = self.discover(file.parent().map(Path::to_path_buf).unwrap_or_else(|| file.clone()));
        self.inner.executor.spawn(async move {
            let repo = repo.await;
            servers::server_root(&language, &file, backend.root(), repo.as_deref(), |marker| backend.is_file(marker))
        })
    }

    /// Starts a language server in `root` (from [`Backend::language_root`]): a child process, or
    /// one on the server reached through the tunnel (4.8).
    pub fn start_language_server(&self, spec: &ServerSpec, root: &Path) -> Result<(Client, UnboundedReceiver<ServerEvent>), String> {
        match self.connection() {
            None => Client::spawn(&spec.command, &spec.args, root).map_err(|e| e.to_string()),
            Some(connection) => {
                let id: u64 = self.blocking(&connection, Request::LspStart { root: root.to_path_buf(), spec: spec.clone() })?;
                let (tx, rx) = std::sync::mpsc::channel();
                connection.route_lsp(id, tx);
                let (client, events) = Client::connect(LspReader::new(rx), LspWriter { connection: connection.clone(), id });
                let connection = connection.clone();
                client.on_drop(move || {
                    connection.unroute_lsp(id);
                    connection.notify(Request::LspStop { id });
                });
                Ok((client, events))
            }
        }
    }
}

/// Agent threads run on a server (client-server.md 4.9). Without a daemon, the app runs its own,
/// in-process: the same code, with threads kept where the daemon keeps them (in memory in tests).
fn in_process_threads() -> Result<Arc<Connection>, String> {
    static SERVER: OnceLock<(scry_server::Server, Mutex<Option<Arc<Connection>>>)> = OnceLock::new();
    let (server, current) = SERVER.get_or_init(|| {
        let kept = if cfg!(test) { None } else { scry_server::threads_path() };
        (scry_server::Server::keeping(None, kept), Mutex::new(None))
    });
    let mut current = current.lock().unwrap();
    if let Some(connection) = current.as_ref().filter(|c| !c.is_closed()) {
        return Ok(connection.clone());
    }
    let connection = Connection::in_process(server)?;
    *current = Some(connection.clone());
    Ok(connection)
}

impl Backend {
    // MARK: Agents (Article 14, client-server.md 4.9)

    /// The server the project's agent threads run on: its own, else the app's in-process one.
    fn threads(&self) -> Result<Arc<Connection>, String> {
        match self.connection() {
            Some(connection) => Ok(connection),
            None => in_process_threads(),
        }
    }

    /// The agents found on the project's machine (14.1). The server remembers them: threads
    /// start their agent by name.
    pub fn resolve_agents(&self, config: Vec<scry_core::AgentConfig>) -> Task<Vec<scry_core::agents::AgentSpec>> {
        let threads = self.threads();
        self.inner.executor.spawn(async move {
            let Ok(connection) = threads else { return Vec::new() };
            let reply = connection.request(Request::ResolveAgents { config }).await;
            decode(reply.unwrap_or_else(|_| Err(CLOSED.into()))).unwrap_or_default()
        })
    }

    /// Starts a thread with the agent named `agent`, working in `cwd`.
    pub fn new_thread(&self, cwd: PathBuf, agent: &str) -> Result<u64, String> {
        let connection = self.threads()?;
        self.blocking(&connection, Request::ThreadNew { root: self.inner.root.clone(), cwd, agent: agent.to_string() })
    }

    /// Picks up a thread: all of it now, then each change.
    pub fn attach_thread(&self, id: u64) -> Result<(ThreadSnapshot, UnboundedReceiver<ThreadUpdate>), String> {
        let connection = self.threads()?;
        let (tx, updates) = unbounded();
        // Routed first: the changes after the snapshot arrive as soon as it's sent.
        connection.route_thread(id, tx);
        match self.blocking(&connection, Request::ThreadAttach { id }) {
            Ok(snapshot) => Ok((snapshot, updates)),
            Err(e) => {
                connection.unroute_thread(id);
                Err(e)
            }
        }
    }

    /// Sends a thread request (prompt, answer, cancel, …) now, so requests keep their order (an
    /// answer, then the edited plan); the task has the server's answer.
    pub fn thread_request(&self, request: Request) -> Task<Result<(), String>> {
        let reply = self.threads().map(|threads| threads.request(request));
        self.inner.executor.spawn(async move {
            let reply = reply?.await;
            decode(reply.unwrap_or_else(|_| Err(CLOSED.into())))
        })
    }

    /// Hands threads kept by a client from before Phase 6 to the server; their ids.
    pub fn import_threads(&self, threads: Vec<scry_core::session::AgentThreadState>) -> Result<Vec<u64>, String> {
        let connection = self.threads()?;
        self.blocking(&connection, Request::ThreadImport { root: self.inner.root.clone(), threads })
    }

    /// The threads under this project the server had when this client connected.
    pub fn server_threads(&self) -> Vec<u64> {
        let Ok(connection) = self.threads() else { return Vec::new() };
        connection.welcome.threads.iter().filter(|t| t.root == self.inner.root).map(|t| t.id).collect()
    }

    /// What the server tells every client about threads (made, closed, a file an agent wrote).
    pub fn thread_notices(&self) -> Option<UnboundedReceiver<ThreadNotice>> {
        self.threads().ok().map(|connection| connection.thread_notices())
    }
}

fn decode<T: DeserializeOwned>(result: Result<serde_json::Value, String>) -> Result<T, String> {
    result.and_then(|value| serde_json::from_value(value).map_err(|e| format!("Unexpected answer from the Scry server: {e}")))
}

/// Reads dropped files here and writes them on the server, one item per source (4.5).
async fn upload(connection: &Connection, root: PathBuf, sources: Vec<PathBuf>, into: String) -> Vec<Result<(String, bool), String>> {
    let mut items = Vec::new();
    let mut results: Vec<Option<Result<(String, bool), String>>> = Vec::new();
    let mut total = 0;
    for source in &sources {
        let name = source.file_name().and_then(|n| n.to_str()).map(str::to_string);
        match (name, file_ops::read_upload(source)) {
            (Some(name), Ok(entries)) => {
                let size: usize = entries.iter().filter_map(|(_, data)| data.as_ref().map(Vec::len)).sum();
                if total + size > scry_proto::MAX_UPLOAD {
                    let limit = scry_proto::MAX_UPLOAD / (1024 * 1024);
                    results.push(Some(Err(format!("{} is too large to copy to a remote project (over {limit} MB in one drop)", source.display()))));
                    continue;
                }
                total += size;
                items.push(scry_proto::UploadItem { name, entries });
                results.push(None);
            }
            (_, Err(e)) => results.push(Some(Err(format!("Couldn't read {}: {e}", source.display())))),
            (None, _) => results.push(Some(Err(format!("Can't copy {}", source.display())))),
        }
    }
    let sent = items.len();
    let mut uploaded: Vec<Result<(String, bool), String>> = if sent == 0 {
        Vec::new()
    } else {
        let reply = connection.request(Request::Upload { root, into, items });
        decode(reply.await.unwrap_or_else(|_| Err(CLOSED.into()))).unwrap_or_else(|e: String| vec![Err(e); sent])
    }
    .into_iter()
    .rev()
    .collect();
    results.into_iter().map(|r| r.unwrap_or_else(|| uploaded.pop().unwrap_or_else(|| Err(CLOSED.into())))).collect()
}

fn missing() -> Contents {
    Contents { old: Side::Missing, new: Side::Missing }
}

/// A backend for any folder, for tests.
#[cfg(test)]
pub fn test_backend(root: impl Into<PathBuf>, cx: &App) -> Backend {
    Backend::new(Repository::new(root), cx.background_executor().clone())
}

/// A link to an in-process server over socket pairs (a new pair on each reconnect), for tests.
#[cfg(test)]
pub fn test_link(server: &scry_server::Server) -> Arc<Link> {
    let again = server.clone();
    Link::new(test_connection(server), move || Ok(test_connection(&again)))
}

/// A connection to an in-process server over a socket pair, for tests.
#[cfg(test)]
pub fn test_connection(server: &scry_server::Server) -> Arc<Connection> {
    Connection::in_process(server).unwrap()
}

/// A backend for any folder on a server, for tests.
#[cfg(test)]
pub fn test_remote_backend(link: Arc<Link>, root: impl Into<PathBuf>, cx: &App) -> Backend {
    test_host_backend(link, None, root, cx)
}

/// The same, as if the server were on `host` (an in-process server standing in for SSH).
#[cfg(test)]
pub fn test_host_backend(link: Arc<Link>, host: Option<&str>, root: impl Into<PathBuf>, cx: &App) -> Backend {
    let machine = Machine::Remote { link, name: "test".into() };
    let host = host.map(str::to_string);
    Backend { inner: Arc::new(Inner { host, root: root.into(), git_root: None, machine, executor: cx.background_executor().clone() }) }
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui::TestAppContext;

    #[gpui::test]
    fn files_and_unsaved_buffers_go_through_the_server(cx: &mut TestAppContext) {
        cx.executor().allow_parking();
        let dir = std::env::temp_dir().join(format!("scry-backend-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("src")).unwrap();
        let server = scry_server::Server::new(None);
        let backend = cx.update(|cx| test_remote_backend(test_link(&server), &dir, cx));

        let file = dir.join("src/a.txt");
        backend.write_atomic(&file, "saved\n").unwrap();
        assert_eq!(backend.read_text(&file).unwrap(), "saved\n");
        assert!(backend.is_file("src/a.txt") && !backend.is_file("src"));
        assert_eq!(backend.list_dir("src", false).iter().map(|e| e.path.as_str()).collect::<Vec<_>>(), ["src/a.txt"]);
        let renamed = cx.foreground_executor().block_test(backend.rename("src/a.txt".into(), "b.txt".into())).unwrap();
        assert_eq!(renamed, "src/b.txt");
        assert!(matches!(backend.read_text(&dir.join("missing")), Err(ReadError::Unreadable(_))));

        // Unsaved text outlives the client and is handed to the next one once.
        backend.buffer_update(&file, "draft".into());
        backend.buffer_update(&dir.join("other"), "dropped".into());
        backend.buffer_clean(&dir.join("other"));
        backend.is_file(&file); // a round trip, so the notifications above have landed
        drop(backend);
        let backend = cx.update(|cx| test_remote_backend(test_link(&server), &dir, cx));
        assert_eq!(backend.take_unsaved(&file).as_deref(), Some("draft"));
        assert_eq!(backend.take_unsaved(&file), None);
        assert_eq!(backend.take_unsaved(&dir.join("other")), None);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Closing a project tab with Detach (client-server.md 5.2): its shell keeps running and its
    /// unsaved text stays on the server, and opening the folder again picks both up.
    #[gpui::test]
    fn a_detached_project_gets_its_work_back_when_reopened(cx: &mut TestAppContext) {
        cx.executor().allow_parking();
        let dir = std::env::temp_dir();
        let server = scry_server::Server::new(None);
        let link = test_link(&server);
        let backend = cx.update(|cx| test_remote_backend(link.clone(), &dir, cx));
        let (channel, _output) = backend.spawn_terminal(None, (80, 24), Some("sleep 30"), Vec::new()).unwrap();
        let id = channel.server_id().unwrap();
        drop(channel); // the project tab goes; the shell doesn't
        backend.keep_for_later(vec![id], vec![(dir.join("draft.txt"), "unsaved".into())]);

        let reopened = cx.update(|cx| test_remote_backend(link.clone(), &dir, cx));
        assert_eq!(reopened.take_running_terminals(), [id]);
        assert_eq!(reopened.take_unsaved(&dir.join("draft.txt")).as_deref(), Some("unsaved"));
        let (mut channel, _output) = reopened.attach_terminal(id).unwrap();

        // Another window sees the same, from the server.
        let other = test_connection(&server);
        assert!(other.welcome.terminals.iter().any(|t| t.id == id));
        assert!(other.welcome.buffers.iter().any(|b| b.text == "unsaved"));
        channel.kill();
    }

    #[gpui::test]
    fn a_remote_project_reads_the_disk_async_and_uploads_finder_drops(cx: &mut TestAppContext) {
        cx.executor().allow_parking();
        let base = std::env::temp_dir().join(format!("scry-backend-upload-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        let (here, there) = (base.join("here"), base.join("there"));
        std::fs::create_dir_all(here.join("folder")).unwrap();
        std::fs::create_dir_all(there.join("src")).unwrap();
        std::fs::write(here.join("folder/inner.txt"), "inner").unwrap();
        std::fs::write(here.join("note.txt"), "note").unwrap();
        let server = scry_server::Server::new(None);
        let backend = cx.update(|cx| test_host_backend(test_link(&server), Some("box"), &there, cx));
        assert!(backend.is_remote());

        let sources = vec![here.join("folder"), here.join("note.txt"), here.join("missing")];
        let results = cx.foreground_executor().block_test(backend.copy_external(sources, "src".into()));
        assert_eq!(results[0], Ok(("src/folder".into(), true)));
        assert_eq!(results[1], Ok(("src/note.txt".into(), false)));
        assert!(results[2].is_err());
        assert_eq!(std::fs::read_to_string(there.join("src/folder/inner.txt")).unwrap(), "inner");

        // Over the limit for one drop: refused with a message, nothing sent.
        let big = here.join("big.bin");
        std::fs::File::create(&big).unwrap().set_len(scry_proto::MAX_UPLOAD as u64 + 1).unwrap();
        let results = cx.foreground_executor().block_test(backend.copy_external(vec![big], "".into()));
        assert!(results[0].as_ref().is_err_and(|e| e.contains("too large")), "{results:?}");
        assert!(!there.join("big.bin").exists());

        let disk = cx.foreground_executor().block_test(backend.read_disk(&there.join("src/note.txt")));
        assert_eq!(disk, Some(Ok("note".into())));
        assert_eq!(cx.foreground_executor().block_test(backend.read_disk(&there.join("gone"))), None);
        let _ = std::fs::remove_dir_all(&base);
    }
}

/// Shows `path` in the system's file manager (selecting it where the platform allows). Runs on
/// the client, so it's only for projects on this machine.
pub fn reveal(path: &Path) -> Result<(), String> {
    use std::process::Command;
    #[cfg(target_os = "macos")]
    let mut command = {
        let mut command = Command::new("open");
        command.arg("-R").arg(path);
        command
    };
    #[cfg(target_os = "windows")]
    let mut command = {
        let mut command = Command::new("explorer");
        command.arg(format!("/select,{}", path.display()));
        command
    };
    #[cfg(all(unix, not(target_os = "macos")))]
    let mut command = {
        let mut command = Command::new("xdg-open");
        command.arg(path.parent().unwrap_or(path));
        command
    };
    command.spawn().map(|_| ()).map_err(|e| format!("Couldn't reveal {}: {e}", path.display()))
}

/// A folder's name for its tab and title row.
fn folder_name(path: &Path) -> String {
    path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_else(|| path.display().to_string())
}
