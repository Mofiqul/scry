//! The app's one handle to a project's machine (client-server.md 3): every git call, file read or
//! write, Explorer operation, the watcher, terminals' PTYs and language servers go through
//! [`Backend`]. Today it runs `scry-core` in-process on GPUI's background executor; a server
//! connection slots in behind the same methods, so views never touch the disk themselves.
//!
//! Paths are the project's: repo-relative strings, or absolute paths on its machine. Errors are
//! strings, since they will cross a wire.
//!
//! Methods returning a [`Task`] run off the UI thread. The few synchronous ones (file read / write
//! for the editor, `list_dir`, `is_file`) are called synchronously today and must become async
//! before a remote server (client-server.md 8, Phase 2–3).

use std::path::{Path, PathBuf};
use std::sync::Arc;

use futures::channel::mpsc::UnboundedReceiver;
use gpui::{App, BackgroundExecutor, Task};
use scry_core::file_ops::{self, ReadError};
use scry_core::graph::{self, Commit};
use scry_core::lsp::{Client, Locator, Resolution, ServerEvent, ServerSpec, servers};
use scry_core::pty::Pty;
use scry_core::{Change, CommitOptions, Contents, FileEntry, Head, LspServerConfig, RepoWatcher, Repository, Status, WatchEvent};

/// A running terminal's process side: write input, resize, and read the foreground process's name.
/// Dropping it kills the shell.
pub type TerminalChannel = Pty;

/// Keeps the project's file watcher running; dropping it stops the watcher.
pub struct WatchGuard {
    _watcher: RepoWatcher,
}

struct Local {
    repository: Repository,
    executor: BackgroundExecutor,
}

/// A project on its machine. Cheap to clone.
#[derive(Clone)]
pub struct Backend {
    local: Arc<Local>,
}

impl PartialEq for Backend {
    fn eq(&self, other: &Self) -> bool {
        self.local.repository == other.local.repository
    }
}

impl Backend {
    /// Opens the repository containing `path`.
    pub fn open(path: &Path, cx: &App) -> Result<Self, String> {
        let repository = Repository::discover(path).map_err(|e| e.to_string())?;
        Ok(Self::new(repository, cx.background_executor().clone()))
    }

    /// A backend for a repository already found (tests use any folder).
    pub fn new(repository: Repository, executor: BackgroundExecutor) -> Self {
        Self { local: Arc::new(Local { repository, executor }) }
    }

    pub fn root(&self) -> &Path {
        self.local.repository.root()
    }

    pub fn name(&self) -> String {
        self.local.repository.name()
    }

    /// Runs `work` on the repository off the UI thread.
    fn run<T: Send + 'static>(&self, work: impl FnOnce(&Repository) -> T + Send + 'static) -> Task<T> {
        let local = self.local.clone();
        self.local.executor.spawn(async move { work(&local.repository) })
    }

    // MARK: Repo (spec 2.3, Article 6)

    pub fn head(&self) -> Task<Result<Head, String>> {
        self.run(|repo| repo.head().map_err(|e| e.to_string()))
    }

    pub fn status(&self) -> Task<Result<Status, String>> {
        self.run(|repo| repo.status().map_err(|e| e.to_string()))
    }

    /// Both sides of a change in the working tree or index.
    pub fn contents(&self, change: Change) -> Task<Contents> {
        self.run(move |repo| repo.contents(&change))
    }

    /// Both sides of a change in a commit.
    pub fn commit_contents(&self, commit: String, change: Change) -> Task<Contents> {
        self.run(move |repo| scry_core::content::load_commit(repo.root(), &commit, &change))
    }

    /// A file's staged text (the git gutter's base).
    pub fn index_text(&self, path: String) -> Task<Option<String>> {
        self.run(move |repo| scry_core::content::index_text(repo.root(), &path))
    }

    /// The work tree's files (the Explorer, Quick Open).
    pub fn files(&self) -> Task<Result<Vec<FileEntry>, String>> {
        self.run(|repo| repo.files().map_err(|e| e.to_string()))
    }

    /// One folder's entries (lazily listed Explorer folders). Synchronous today.
    pub fn list_dir(&self, path: &str, ignored: bool) -> Vec<FileEntry> {
        self.local.repository.list_dir(path, ignored)
    }

    pub fn log(&self) -> Task<Result<Vec<Commit>, String>> {
        self.run(|repo| graph::log(repo.root()).map_err(|e| e.to_string()))
    }

    pub fn commit_files(&self, id: String) -> Task<Result<Vec<Change>, String>> {
        self.run(move |repo| graph::commit_files(repo.root(), &id).map_err(|e| e.to_string()))
    }

    pub fn stage(&self, changes: Vec<Change>) -> Task<Result<(), String>> {
        self.run(move |repo| repo.stage(&changes).map_err(|e| e.to_string()))
    }

    pub fn unstage(&self, changes: Vec<Change>) -> Task<Result<(), String>> {
        self.run(move |repo| repo.unstage(&changes).map_err(|e| e.to_string()))
    }

    /// Discards changes; untracked files go to the Trash (spec 6.6).
    pub fn discard(&self, changes: Vec<Change>) -> Task<Result<(), String>> {
        self.run(move |repo| repo.discard(&changes, file_ops::move_to_trash).map_err(|e| e.to_string()))
    }

    /// Commits (or amends). Returns the new commit's short id; git's full output on failure.
    pub fn commit(&self, message: String, options: CommitOptions) -> Task<Result<String, String>> {
        self.run(move |repo| repo.commit(&message, options).map_err(|e| e.0))
    }

    /// Pushes. Returns where it pushed to.
    pub fn push(&self) -> Task<Result<String, String>> {
        self.run(|repo| repo.push().map_err(|e| e.to_string()))
    }

    /// Generate Commit Message (spec 6.5): runs the command (`setting`, else `claude -p` on the
    /// project machine's PATH) on the changes.
    pub fn generate_commit_message(&self, setting: Option<String>) -> Task<Result<String, String>> {
        self.run(move |repo| {
            use scry_core::commit_message as cm;
            let root = repo.root();
            let changes = cm::changes(root).ok_or("No changes to describe")?;
            let path = std::env::var("PATH").ok();
            let (program, args) = cm::command(setting.as_deref(), path.as_deref())
                .ok_or("No commit message command: set commit_message_command in config.toml (or install Claude Code)")?;
            cm::generate(root, &program, &args, &changes)
        })
    }

    // MARK: Files (spec 7.2, 9.2)

    /// Reads a file for the editor (an absolute path). Synchronous today.
    pub fn read_text(&self, path: &Path) -> Result<String, ReadError> {
        file_ops::read_text(path)
    }

    /// Saves a file atomically (an absolute path). Synchronous today.
    pub fn write_atomic(&self, path: &Path, text: &str) -> std::io::Result<()> {
        file_ops::write_atomic(path, text)
    }

    /// Whether an absolute path exists. Synchronous today.
    pub fn exists(&self, path: &Path) -> bool {
        path.exists()
    }

    /// Whether a repo-relative or absolute path is a file. Synchronous today.
    pub fn is_file(&self, path: impl AsRef<Path>) -> bool {
        self.root().join(path).is_file()
    }

    /// Creates a file or folder in `parent`. Returns its relative path.
    pub fn create(&self, parent: String, name: String, folder: bool) -> Task<Result<String, String>> {
        self.run(move |repo| {
            if folder {
                file_ops::create_folder(repo.root(), &parent, &name)
            } else {
                file_ops::create_file(repo.root(), &parent, &name)
            }
        })
    }

    pub fn rename(&self, path: String, name: String) -> Task<Result<String, String>> {
        self.run(move |repo| file_ops::rename_path(repo.root(), &path, &name))
    }

    pub fn move_path(&self, from: String, into: String) -> Task<Result<String, String>> {
        self.run(move |repo| file_ops::move_path(repo.root(), &from, &into))
    }

    /// Copies `from` into `into`. Returns the copy's relative path and whether it's a folder.
    pub fn copy_path(&self, from: String, into: String) -> Task<Result<(String, bool), String>> {
        self.run(move |repo| {
            let path = file_ops::copy_path(repo.root(), &from, &into)?;
            let is_dir = repo.root().join(&path).is_dir();
            Ok((path, is_dir))
        })
    }

    /// Copies files dropped from Finder into `into`, each tried: its relative path and whether
    /// it's a folder, or the error.
    pub fn copy_external(&self, sources: Vec<PathBuf>, into: String) -> Task<Vec<Result<(String, bool), String>>> {
        self.run(move |repo| {
            sources
                .iter()
                .map(|source| file_ops::copy_external(repo.root(), source, &into).map(|path| (path, source.is_dir())))
                .collect()
        })
    }

    /// Moves a repo-relative path to the Trash.
    pub fn trash(&self, path: String) -> Task<Result<(), String>> {
        self.run(move |repo| file_ops::move_to_trash(&repo.root().join(&path)).map_err(|e| e.to_string()))
    }

    // MARK: Watching (spec 2.4, 6.3)

    pub fn watch(&self) -> Result<(WatchGuard, UnboundedReceiver<WatchEvent>), String> {
        let (tx, rx) = futures::channel::mpsc::unbounded();
        let watcher = RepoWatcher::start(&self.local.repository, move |event| {
            let _ = tx.unbounded_send(event);
        })
        .map_err(|e| e.to_string())?;
        Ok((WatchGuard { _watcher: watcher }, rx))
    }

    // MARK: Terminals (Article 12)

    /// Starts a login shell in the project root (running `agent` first, spec 12.3). Returns its
    /// channel and its output; an empty chunk means it exited.
    pub fn spawn_terminal(
        &self,
        size: (u16, u16),
        agent: Option<&str>,
        env: Vec<(String, String)>,
    ) -> Result<(TerminalChannel, UnboundedReceiver<Vec<u8>>), String> {
        Pty::spawn(self.root(), size, agent, &env)
    }

    // MARK: Language servers (Article 11)

    /// Finds a language's server on the project's machine (finding runs `--version`).
    pub fn resolve_language_server(&self, language: String, config: std::collections::HashMap<String, LspServerConfig>) -> Task<Resolution> {
        self.run(move |_| servers::resolve(&language, &config, &Locator::system()))
    }

    /// Starts a language server in the project root.
    pub fn start_language_server(&self, spec: &ServerSpec) -> Result<(Client, UnboundedReceiver<ServerEvent>), String> {
        Client::spawn(&spec.command, &spec.args, self.root()).map_err(|e| e.to_string())
    }
}

/// A backend for any folder, for tests.
#[cfg(test)]
pub fn test_backend(root: impl Into<PathBuf>, cx: &App) -> Backend {
    Backend::new(Repository::new(root), cx.background_executor().clone())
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
