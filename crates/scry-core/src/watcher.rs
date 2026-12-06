//! Live updates (spec: "Update live (within ~200 ms) as files change on disk or in the git index").
//!
//! Watches the work tree and the git directory with `notify` (FSEvents on macOS), debounced to
//! ~100 ms, and reports a change only when it can affect `git status` or the branch:
//! - work-tree files that git doesn't ignore (ignored paths like `target/` or `node_modules/` are
//!   filtered with `git check-ignore`, one call per batch);
//! - in the git directory: the index, HEAD, refs and merge/rebase state, not objects, logs or locks.

use std::path::{Path, PathBuf};
use std::time::Duration;

use notify_debouncer_full::notify::{RecommendedWatcher, RecursiveMode};
use notify_debouncer_full::{Config, DebounceEventResult, Debouncer, NoCache, new_debouncer_opt};

use crate::git::{self, GitError};
use crate::repository::Repository;

/// How long to wait for a burst of file events to settle.
pub const DEBOUNCE: Duration = Duration::from_millis(100);

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WatchEvent {
    /// Something that can change the status or the branch happened. Carries the work-tree files
    /// that changed (repo-relative, not ignored); empty when only git's own state changed.
    Changed(Vec<String>),
    /// The watcher reported a problem (it keeps running).
    Error(String),
}

/// Watches one repository until dropped.
pub struct RepoWatcher {
    _debouncer: Debouncer<RecommendedWatcher, NoCache>,
}

impl RepoWatcher {
    /// Starts watching. `on_event` is called on the watcher's own thread.
    pub fn start(repository: &Repository, on_event: impl Fn(WatchEvent) + Send + 'static) -> Result<Self, GitError> {
        let relevance = Relevance { root: repository.root().to_path_buf(), git_dir: repository.git_dir()? };
        let root = relevance.root.clone();
        let git_dir = relevance.git_dir.clone();

        let handler = move |result: DebounceEventResult| match result {
            Ok(events) => {
                let paths = events.iter().flat_map(|e| e.event.paths.iter().map(PathBuf::as_path));
                if let Some(changed) = relevance.relevant(paths) {
                    on_event(WatchEvent::Changed(changed));
                }
            }
            Err(errors) => {
                let message = errors.first().map(|e| e.to_string()).unwrap_or_else(|| "file watcher error".into());
                on_event(WatchEvent::Error(message));
            }
        };

        // NoCache: the default file-id cache walks the whole tree on start (slow with node_modules).
        let mut debouncer =
            new_debouncer_opt::<_, RecommendedWatcher, NoCache>(Config::default().with_timeout(DEBOUNCE), handler, NoCache)
                .map_err(|e| GitError(format!("could not start the file watcher: {e}")))?;
        debouncer
            .watch(&root, RecursiveMode::Recursive)
            .map_err(|e| GitError(format!("could not watch {}: {e}", root.display())))?;
        if !git_dir.starts_with(&root) {
            debouncer
                .watch(&git_dir, RecursiveMode::Recursive)
                .map_err(|e| GitError(format!("could not watch {}: {e}", git_dir.display())))?;
        }
        Ok(Self { _debouncer: debouncer })
    }
}

/// Decides whether a batch of changed paths matters.
struct Relevance {
    root: PathBuf,
    git_dir: PathBuf,
}

impl Relevance {
    /// `Some(changed work-tree files)` when the batch matters, `None` when it's all noise.
    fn relevant<'a>(&self, paths: impl Iterator<Item = &'a Path>) -> Option<Vec<String>> {
        let mut git_state_changed = false;
        let mut worktree = Vec::new();
        for path in paths {
            if let Ok(inside_git) = path.strip_prefix(&self.git_dir) {
                git_state_changed |= is_relevant_git_path(&slash_path(inside_git));
            } else if let Ok(relative) = path.strip_prefix(&self.root) {
                let relative = slash_path(relative);
                if !relative.is_empty() {
                    worktree.push(relative);
                }
            }
        }
        worktree.sort();
        worktree.dedup();
        if !worktree.is_empty() {
            match git::check_ignore(&worktree, &self.root) {
                Ok(ignored) => worktree.retain(|p| !ignored.contains(p)),
                Err(_) => {} // when in doubt, keep them all
            }
        }
        (git_state_changed || !worktree.is_empty()).then_some(worktree)
    }

    #[cfg(test)]
    fn any_relevant<'a>(&self, paths: impl Iterator<Item = &'a Path>) -> bool {
        self.relevant(paths).is_some()
    }
}

/// Files inside the git directory whose changes affect status, branch or ahead/behind.
fn is_relevant_git_path(path: &str) -> bool {
    if path.ends_with(".lock") {
        return false; // the rename to the real file follows
    }
    matches!(
        path,
        "index" | "HEAD" | "ORIG_HEAD" | "MERGE_HEAD" | "REBASE_HEAD" | "CHERRY_PICK_HEAD" | "REVERT_HEAD"
            | "packed-refs" | "config" | "info/exclude"
    ) || path.starts_with("refs/")
        || path.starts_with("rebase-merge/")
        || path.starts_with("rebase-apply/")
}

fn slash_path(path: &Path) -> String {
    path.components()
        .map(|c| c.as_os_str().to_string_lossy())
        .collect::<Vec<_>>()
        .join("/")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::repository::tests::temp_repo;
    use std::sync::mpsc;

    #[test]
    fn git_directory_noise_is_ignored() {
        assert!(is_relevant_git_path("index"));
        assert!(is_relevant_git_path("HEAD"));
        assert!(is_relevant_git_path("refs/heads/main"));
        assert!(is_relevant_git_path("refs/remotes/origin/main"));
        assert!(is_relevant_git_path("MERGE_HEAD"));
        assert!(!is_relevant_git_path("index.lock"));
        assert!(!is_relevant_git_path("refs/heads/main.lock"));
        assert!(!is_relevant_git_path("objects/ab/cdef"));
        assert!(!is_relevant_git_path("logs/HEAD"));
        assert!(!is_relevant_git_path("FETCH_HEAD"));
    }

    #[test]
    fn gitignored_paths_are_not_relevant() {
        let temp = temp_repo();
        let root = Repository::new(&temp.0);
        std::fs::write(temp.0.join(".gitignore"), "target/\n*.log\n").unwrap();
        let relevance = Relevance { root: root.root().to_path_buf(), git_dir: root.git_dir().unwrap() };
        let at = |p: &str| root.root().join(p);

        assert!(!relevance.any_relevant([at("target/debug/app").as_path(), at("build.log").as_path()].into_iter()));
        assert!(relevance.any_relevant([at("target/x").as_path(), at("src/main.rs").as_path()].into_iter()));
        assert!(!relevance.any_relevant([relevance.git_dir.join("objects/ab/cd").as_path()].into_iter()));
        assert!(relevance.any_relevant([relevance.git_dir.join("index").as_path()].into_iter()));
    }

    /// End to end: writing a file produces a `Changed` event; writing an ignored one doesn't.
    #[test]
    fn reports_changes_to_tracked_and_new_files() {
        let temp = temp_repo();
        std::fs::write(temp.0.join(".gitignore"), "ignored/\n").unwrap();
        std::fs::create_dir_all(temp.0.join("ignored")).unwrap();
        let repository = Repository::new(&temp.0);

        let (tx, rx) = mpsc::channel();
        let _watcher = RepoWatcher::start(&repository, move |event| {
            let _ = tx.send(event);
        })
        .unwrap();
        // Let FSEvents start up, then discard anything from setup.
        std::thread::sleep(Duration::from_millis(500));
        while rx.try_recv().is_ok() {}

        std::fs::write(temp.0.join("ignored/noise.txt"), "x").unwrap();
        assert!(
            rx.recv_timeout(Duration::from_millis(800)).is_err(),
            "an ignored file must not trigger a refresh"
        );

        std::fs::write(temp.0.join("new.txt"), "hello").unwrap();
        match rx.recv_timeout(Duration::from_secs(5)) {
            Ok(WatchEvent::Changed(paths)) => assert!(paths.contains(&"new.txt".to_string()), "{paths:?}"),
            other => panic!("expected a change with new.txt, got {other:?}"),
        }
    }
}
