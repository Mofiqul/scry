use std::path::{Path, PathBuf};

use crate::content::{self, Contents};
use crate::git::{self, GitError};
use crate::status::{self, Change, Status};

/// A git working tree, identified by its top-level folder.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct Repository {
    root: PathBuf,
}

/// What HEAD points at.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum Head {
    Branch(String),
    /// Detached HEAD, carrying the short commit SHA.
    Detached(String),
}

impl Head {
    pub fn display_name(&self) -> &str {
        match self {
            Head::Branch(name) | Head::Detached(name) => name,
        }
    }
}

/// A project's folder (spec 3.1): any existing folder, and the repository containing it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Folder {
    pub root: PathBuf,
    pub name: String,
    pub git_root: Option<PathBuf>,
}

/// Opens a folder as a project (a file opens the folder it's in); git is optional.
pub fn open_folder(path: &Path) -> Result<Folder, String> {
    let path = if path.is_file() { path.parent().unwrap_or(path) } else { path };
    if !path.is_dir() {
        return Err(format!("{} does not exist", path.display()));
    }
    let folder = Repository::new(path);
    Ok(Folder { name: folder.name(), git_root: Repository::discover_root(folder.root()), root: folder.root })
}

impl Repository {
    pub fn new(root: impl Into<PathBuf>) -> Self {
        let root = root.into();
        let root = root.canonicalize().unwrap_or(root);
        Self { root }
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    /// The folder name, used as the tab title.
    pub fn name(&self) -> String {
        self.root
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_else(|| self.root.display().to_string())
    }

    /// Finds the repository containing `path` (a folder or a file anywhere inside the work tree).
    pub fn discover(path: &Path) -> Result<Self, GitError> {
        let metadata = path
            .metadata()
            .map_err(|_| GitError(format!("{} does not exist", path.display())))?;
        let dir = if metadata.is_dir() {
            path
        } else {
            path.parent().unwrap_or(path)
        };

        let top = git::run(&["rev-parse", "--show-toplevel"], dir).map_err(|e| {
            if e.0.to_lowercase().contains("not a git repository") {
                GitError(format!("{} is not inside a Git repository", dir.display()))
            } else {
                e
            }
        })?;
        let top = top.trim_end_matches(['\n', '\r']);
        if top.is_empty() {
            return Err(GitError(format!("{} is not inside a Git working tree", dir.display())));
        }
        Ok(Self::new(top))
    }

    /// The top of the repository containing `path`, or `None` when it isn't in one (or doesn't
    /// exist): a project can be any folder (spec 3.1).
    pub fn discover_root(path: &Path) -> Option<PathBuf> {
        Self::discover(path).ok().map(|repo| repo.root)
    }

    /// Current status, grouped for the file list. Includes every untracked file (not just folders).
    pub fn status(&self) -> Result<Status, GitError> {
        let out = git::run(
            &["status", "--porcelain=v2", "-z", "--branch", "--untracked-files=all"],
            &self.root,
        )?;
        Ok(status::parse_porcelain_v2(&out))
    }

    /// The old and new text of a change, ready to diff.
    pub fn contents(&self, change: &Change) -> Contents {
        content::load(&self.root, change)
    }

    /// The repository's git directory (usually `<root>/.git`; elsewhere for worktrees and submodules).
    pub fn git_dir(&self) -> Result<PathBuf, GitError> {
        let dir = git::run(&["rev-parse", "--absolute-git-dir"], &self.root)?;
        let dir = PathBuf::from(dir.trim_end_matches(['\n', '\r']));
        Ok(dir.canonicalize().unwrap_or(dir))
    }

    /// The checked-out branch, or the short SHA when HEAD is detached.
    /// Works in a fresh repository with no commits (reports the unborn branch).
    pub fn head(&self) -> Result<Head, GitError> {
        if let Ok(name) = git::run(&["symbolic-ref", "--quiet", "--short", "HEAD"], &self.root) {
            let name = name.trim();
            if !name.is_empty() {
                return Ok(Head::Branch(name.to_string()));
            }
        }
        let sha = git::run(&["rev-parse", "--short", "HEAD"], &self.root)?;
        Ok(Head::Detached(sha.trim().to_string()))
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};

    /// A throwaway folder in the temp directory, removed on drop.
    pub struct TempDir(pub PathBuf);

    impl TempDir {
        pub fn new(prefix: &str) -> Self {
            static COUNTER: AtomicUsize = AtomicUsize::new(0);
            let unique = format!(
                "{prefix}-{}-{}",
                std::process::id(),
                COUNTER.fetch_add(1, Ordering::Relaxed)
            );
            let path = std::env::temp_dir().join(unique);
            std::fs::create_dir_all(&path).unwrap();
            Self(path)
        }
    }

    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    /// A throwaway git repository on branch `main`.
    pub fn temp_repo() -> TempDir {
        let dir = TempDir::new("scry-test");
        git::run(&["init", "--quiet", "--initial-branch=main"], &dir.0).unwrap();
        // Independent of the developer's global config: no GPG signing in test commits.
        git::run(&["config", "commit.gpgsign", "false"], &dir.0).unwrap();
        dir
    }

    fn commit(dir: &Path, message: &str) {
        git::run(
            &["-c", "user.name=Scry", "-c", "user.email=scry@example.com",
              "commit", "--quiet", "--allow-empty", "-m", message],
            dir,
        )
        .unwrap();
    }

    #[test]
    fn discovers_root_from_subdirectory() {
        let temp = temp_repo();
        let sub = temp.0.join("a/b");
        std::fs::create_dir_all(&sub).unwrap();

        let repo = Repository::discover(&sub).unwrap();
        assert_eq!(repo, Repository::new(&temp.0));
        assert_eq!(repo.name(), temp.0.file_name().unwrap().to_string_lossy());
    }

    #[test]
    fn discovers_root_from_file() {
        let temp = temp_repo();
        let file = temp.0.join("README.md");
        std::fs::write(&file, "hi").unwrap();

        assert_eq!(Repository::discover(&file).unwrap(), Repository::new(&temp.0));
    }

    #[test]
    fn rejects_folder_outside_repository() {
        let dir = TempDir::new("scry-plain");
        assert!(Repository::discover(&dir.0).is_err());
    }

    #[test]
    fn rejects_missing_path() {
        assert!(Repository::discover(Path::new("/nonexistent/scry-missing")).is_err());
    }

    #[test]
    fn reports_unborn_branch() {
        let temp = temp_repo();
        assert_eq!(Repository::new(&temp.0).head().unwrap(), Head::Branch("main".into()));
    }

    #[test]
    fn reports_detached_head() {
        let temp = temp_repo();
        commit(&temp.0, "first");
        git::run(&["checkout", "--quiet", "--detach"], &temp.0).unwrap();

        match Repository::new(&temp.0).head().unwrap() {
            Head::Detached(sha) => assert!(!sha.is_empty()),
            other => panic!("expected detached HEAD, got {other:?}"),
        }
    }
}
