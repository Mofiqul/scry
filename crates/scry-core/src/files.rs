//! The Explorer's file list (spec 7.1): every file in the work tree, with
//! gitignored ones marked so the tree can dim them.
//!
//! Tracked and untracked files come from `git ls-files`; gitignored paths come from
//! `git ls-files --ignored --directory`, so a big ignored folder like `target/` arrives as one
//! entry and is only read from disk (with [`Repository::list_dir`]) when the user opens it.

use crate::git::{self, GitError};
use crate::repository::Repository;

/// One path in the work tree, relative to the root, `/`-separated (no trailing slash).
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct FileEntry {
    pub path: String,
    /// Matched by `.gitignore` (or inside an ignored folder).
    pub ignored: bool,
    /// A folder whose contents aren't listed yet (ignored folders, nested repositories,
    /// submodules): read with [`Repository::list_dir`] when opened.
    pub is_dir: bool,
}

fn split_z(output: &str) -> impl Iterator<Item = &str> {
    output.split('\0').filter(|p| !p.is_empty())
}

impl Repository {
    /// Every file in the work tree. Tracked files deleted from disk are left out (they're not
    /// there to open); ignored folders come back as a single `is_dir` entry each.
    pub fn files(&self) -> Result<Vec<FileEntry>, GitError> {
        let root = self.root();
        let listed = git::run(&["ls-files", "-z", "--cached", "--others", "--exclude-standard", "--deduplicate"], root)?;
        let ignored = git::run(&["ls-files", "-z", "--others", "--ignored", "--exclude-standard", "--directory"], root)?;

        let mut entries = Vec::new();
        for (output, ignored) in [(&listed, false), (&ignored, true)] {
            for path in split_z(output) {
                let trimmed = path.trim_end_matches('/');
                // Nested repositories and ignored folders end in `/`; submodules are folders
                // listed as files.
                let is_dir = path.ends_with('/') || root.join(trimmed).is_dir();
                if !is_dir && std::fs::symlink_metadata(root.join(trimmed)).is_err() {
                    continue; // deleted from disk
                }
                entries.push(FileEntry { path: trimmed.to_string(), ignored, is_dir });
            }
        }
        entries.sort_by(|a, b| a.path.cmp(&b.path));
        entries.dedup_by(|a, b| a.path == b.path);
        Ok(entries)
    }

    /// The direct contents of a folder from disk (for folders listed as `is_dir`). Entries are
    /// marked `ignored` like the folder; `.git` is skipped.
    pub fn list_dir(&self, path: &str, ignored: bool) -> Vec<FileEntry> {
        let Ok(read) = std::fs::read_dir(self.root().join(path)) else { return Vec::new() };
        let mut entries: Vec<FileEntry> = read
            .flatten()
            .filter_map(|entry| {
                let name = entry.file_name().to_string_lossy().into_owned();
                (name != ".git").then(|| FileEntry {
                    path: join(path, &name),
                    ignored,
                    is_dir: entry.file_type().map(|t| t.is_dir()).unwrap_or(false),
                })
            })
            .collect();
        entries.sort_by(|a, b| a.path.cmp(&b.path));
        entries
    }
}

fn join(dir: &str, name: &str) -> String {
    if dir.is_empty() { name.to_string() } else { format!("{dir}/{name}") }
}

/// Whether `path` is `dir` itself or inside it (`src` contains `src/a.rs`, not `srcx/a.rs`).
pub fn is_within(path: &str, dir: &str) -> bool {
    dir.is_empty() || path == dir || path.strip_prefix(dir).is_some_and(|rest| rest.starts_with('/'))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::repository::tests::temp_repo;
    use std::path::Path;

    fn git(dir: &Path, args: &[&str]) {
        let mut full = vec!["-c", "user.name=Scry", "-c", "user.email=scry@example.com"];
        full.extend_from_slice(args);
        git::run(&full, dir).unwrap();
    }

    #[test]
    fn lists_tracked_untracked_and_ignored_files() {
        let temp = temp_repo();
        let root = &temp.0;
        std::fs::create_dir_all(root.join("src/ui")).unwrap();
        std::fs::create_dir_all(root.join("target/debug")).unwrap();
        std::fs::write(root.join(".gitignore"), "target/\n*.log\n").unwrap();
        std::fs::write(root.join("src/main.rs"), "fn main() {}\n").unwrap();
        std::fs::write(root.join("src/ui/tab.rs"), "\n").unwrap();
        std::fs::write(root.join("gone.txt"), "x\n").unwrap();
        git(root, &["add", "."]);
        git(root, &["commit", "--quiet", "-m", "init"]);
        std::fs::remove_file(root.join("gone.txt")).unwrap(); // deleted on disk
        std::fs::write(root.join("new.txt"), "n\n").unwrap(); // untracked
        std::fs::write(root.join("build.log"), "l\n").unwrap(); // ignored file
        std::fs::write(root.join("target/debug/app"), "bin\n").unwrap(); // inside an ignored folder

        let repository = Repository::new(root);
        let entries = repository.files().unwrap();
        let summary: Vec<(&str, bool, bool)> = entries.iter().map(|e| (e.path.as_str(), e.ignored, e.is_dir)).collect();
        assert_eq!(
            summary,
            [
                (".gitignore", false, false),
                ("build.log", true, false),
                ("new.txt", false, false),
                ("src/main.rs", false, false),
                ("src/ui/tab.rs", false, false),
                ("target", true, true),
            ],
            "deleted files are left out; the ignored folder is one entry"
        );

        let inside = repository.list_dir("target", true);
        assert_eq!(inside, [FileEntry { path: "target/debug".into(), ignored: true, is_dir: true }]);
    }

    #[test]
    fn within_matches_whole_path_segments() {
        assert!(is_within("src/a.rs", "src"));
        assert!(is_within("src", "src"));
        assert!(!is_within("srcx/a.rs", "src"));
        assert!(is_within("anything", ""));
    }
}
