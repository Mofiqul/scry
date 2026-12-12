//! The two sides of a change, ready to diff (spec 8.1).
//!
//! - Staged:  HEAD (original path for renames) → index
//! - Changes: index → working tree (untracked: nothing → working tree)
//! - Merge:   HEAD → working tree (the file with conflict markers)

use std::path::Path;

use crate::git;
use crate::status::{Change, FileStatus, Group};

/// Files larger than this aren't diffed (spec 8.1).
pub const MAX_DIFF_BYTES: usize = 2 * 1024 * 1024;

/// One side of a diff.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum Side {
    Text(String),
    /// The file doesn't exist on this side (added or deleted).
    Missing,
    Binary,
    TooLarge(usize),
}

impl Side {
    fn from_bytes(bytes: Vec<u8>) -> Self {
        if bytes.len() > MAX_DIFF_BYTES {
            Side::TooLarge(bytes.len())
        } else if looks_binary(&bytes) {
            Side::Binary
        } else {
            Side::Text(String::from_utf8_lossy(&bytes).into_owned())
        }
    }

    /// Text to diff: a missing side is empty.
    pub fn text(&self) -> Option<&str> {
        match self {
            Side::Text(text) => Some(text),
            Side::Missing => Some(""),
            Side::Binary | Side::TooLarge(_) => None,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct Contents {
    pub old: Side,
    pub new: Side,
}

/// Same heuristic as git: a NUL byte in the first 8000 bytes means binary.
fn looks_binary(bytes: &[u8]) -> bool {
    bytes.iter().take(8000).any(|&b| b == 0)
}

/// Reads a blob such as `HEAD:path` or `:path`. A missing blob (new file, unborn HEAD) is `Missing`.
fn blob(root: &Path, spec: &str) -> Side {
    match git::run_bytes(&["cat-file", "blob", spec], root) {
        Ok(bytes) => Side::from_bytes(bytes),
        Err(_) => Side::Missing,
    }
}

/// The file's version in the index (the git gutter's base); `None` when it isn't tracked, isn't
/// text, or is too large.
pub fn index_text(root: &Path, path: &str) -> Option<String> {
    match blob(root, &format!(":{path}")) {
        Side::Text(text) => Some(text),
        _ => None,
    }
}

fn worktree(root: &Path, path: &str) -> Side {
    let full = root.join(path);
    match std::fs::metadata(&full) {
        Ok(meta) if meta.len() as usize > MAX_DIFF_BYTES => Side::TooLarge(meta.len() as usize),
        Ok(meta) if meta.is_file() => std::fs::read(&full).map(Side::from_bytes).unwrap_or(Side::Missing),
        // Directories (e.g. submodules) and broken links: nothing to show as text.
        Ok(_) => Side::Binary,
        Err(_) => Side::Missing,
    }
}

pub fn load(root: &Path, change: &Change) -> Contents {
    let path = change.path.as_str();
    let old_path = change.orig_path.as_deref().unwrap_or(path);
    match change.group {
        Group::Staged => Contents {
            old: if change.status == FileStatus::Added { Side::Missing } else { blob(root, &format!("HEAD:{old_path}")) },
            new: if change.status == FileStatus::Deleted { Side::Missing } else { blob(root, &format!(":{path}")) },
        },
        Group::Changes => Contents {
            old: if change.status == FileStatus::Untracked { Side::Missing } else { blob(root, &format!(":{old_path}")) },
            new: if change.status == FileStatus::Deleted { Side::Missing } else { worktree(root, path) },
        },
        Group::Merge => Contents { old: blob(root, &format!("HEAD:{path}")), new: worktree(root, path) },
    }
}

/// A file's change in a commit (the Graph): its version in the commit's first parent and in the
/// commit.
pub fn load_commit(root: &Path, commit: &str, change: &Change) -> Contents {
    let path = change.path.as_str();
    let old_path = change.orig_path.as_deref().unwrap_or(path);
    Contents {
        old: if change.status == FileStatus::Added { Side::Missing } else { blob(root, &format!("{commit}^:{old_path}")) },
        new: if change.status == FileStatus::Deleted { Side::Missing } else { blob(root, &format!("{commit}:{path}")) },
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::repository::tests::temp_repo;
    use crate::Repository;

    fn git(dir: &Path, args: &[&str]) {
        git::run(args, dir).unwrap();
    }

    fn commit_all(dir: &Path) {
        git(dir, &["add", "-A"]);
        git(dir, &["-c", "user.name=Scry", "-c", "user.email=scry@example.com", "commit", "--quiet", "-m", "c"]);
    }

    fn find<'a>(changes: &'a [Change], path: &str, group: Group) -> &'a Change {
        changes.iter().find(|c| c.path == path && c.group == group).expect("change not found")
    }

    #[test]
    fn staged_and_unstaged_sides() {
        let temp = temp_repo();
        let dir = &temp.0;
        std::fs::write(dir.join("a.txt"), "one\n").unwrap();
        commit_all(dir);
        std::fs::write(dir.join("a.txt"), "two\n").unwrap();
        git(dir, &["add", "a.txt"]);
        std::fs::write(dir.join("a.txt"), "three\n").unwrap();

        let status = Repository::new(dir).status().unwrap();
        let staged = load(dir, find(&status.changes, "a.txt", Group::Staged));
        assert_eq!(staged, Contents { old: Side::Text("one\n".into()), new: Side::Text("two\n".into()) });
        let unstaged = load(dir, find(&status.changes, "a.txt", Group::Changes));
        assert_eq!(unstaged, Contents { old: Side::Text("two\n".into()), new: Side::Text("three\n".into()) });
    }

    #[test]
    fn untracked_and_deleted_files() {
        let temp = temp_repo();
        let dir = &temp.0;
        std::fs::write(dir.join("gone.txt"), "bye\n").unwrap();
        commit_all(dir);
        std::fs::remove_file(dir.join("gone.txt")).unwrap();
        std::fs::write(dir.join("new file.txt"), "hi\n").unwrap();

        let status = Repository::new(dir).status().unwrap();
        let new = load(dir, find(&status.changes, "new file.txt", Group::Changes));
        assert_eq!(new, Contents { old: Side::Missing, new: Side::Text("hi\n".into()) });
        let gone = load(dir, find(&status.changes, "gone.txt", Group::Changes));
        assert_eq!(gone, Contents { old: Side::Text("bye\n".into()), new: Side::Missing });
    }

    #[test]
    fn staged_file_in_unborn_repository() {
        let temp = temp_repo();
        let dir = &temp.0;
        std::fs::write(dir.join("first.txt"), "x\n").unwrap();
        git(dir, &["add", "first.txt"]);

        let status = Repository::new(dir).status().unwrap();
        let change = find(&status.changes, "first.txt", Group::Staged);
        assert_eq!(change.status, FileStatus::Added);
        assert_eq!(load(dir, change), Contents { old: Side::Missing, new: Side::Text("x\n".into()) });
    }

    #[test]
    fn renamed_file_uses_original_path_for_old_side() {
        let temp = temp_repo();
        let dir = &temp.0;
        std::fs::write(dir.join("old.txt"), "same content here\n").unwrap();
        commit_all(dir);
        git(dir, &["mv", "old.txt", "new.txt"]);

        let status = Repository::new(dir).status().unwrap();
        let change = find(&status.changes, "new.txt", Group::Staged);
        assert_eq!(change.status, FileStatus::Renamed);
        assert_eq!(change.orig_path.as_deref(), Some("old.txt"));
        let contents = load(dir, change);
        assert_eq!(contents.old, contents.new);
    }

    #[test]
    fn detects_binary_files() {
        let temp = temp_repo();
        let dir = &temp.0;
        std::fs::write(dir.join("image.bin"), [0x89, b'P', b'N', b'G', 0, 1, 2]).unwrap();
        let status = Repository::new(dir).status().unwrap();
        assert_eq!(load(dir, find(&status.changes, "image.bin", Group::Changes)).new, Side::Binary);
    }

    #[test]
    fn reports_branch_and_counts_from_real_repo() {
        let temp = temp_repo();
        let dir = &temp.0;
        std::fs::write(dir.join("a.txt"), "a\n").unwrap();
        commit_all(dir);
        std::fs::write(dir.join("a.txt"), "b\n").unwrap();
        std::fs::write(dir.join("b.txt"), "b\n").unwrap();

        let status = Repository::new(dir).status().unwrap();
        assert_eq!(status.branch.head.as_deref(), Some("main"));
        let counts = status.counts();
        assert_eq!((counts.modified, counts.added, counts.files), (1, 1, 2));
    }
}
