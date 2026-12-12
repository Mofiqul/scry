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
    ///
    /// The root may be a folder inside the work tree (paths are then relative to it), or a folder
    /// outside git: its own entries then come back from disk, folders as `is_dir` (spec 7.1).
    pub fn files(&self) -> Result<Vec<FileEntry>, GitError> {
        let root = self.root();
        let listed = match git::run(&["ls-files", "-z", "--cached", "--others", "--exclude-standard", "--deduplicate"], root) {
            Ok(listed) => listed,
            Err(e) if e.0.to_lowercase().contains("not a git repository") => return Ok(self.list_dir("", false)),
            Err(e) => return Err(e),
        };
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

/// Files under `root` for Quick Open outside git (spec 9.4): relative paths, dot-folders and
/// dot-files skipped, at most `cap`, breadth first so the nearest files come first.
pub fn walk(root: &std::path::Path, cap: usize) -> Vec<String> {
    let mut files = Vec::new();
    let mut queue = std::collections::VecDeque::from([String::new()]);
    while let Some(dir) = queue.pop_front() {
        let Ok(read) = std::fs::read_dir(root.join(&dir)) else { continue };
        let mut entries: Vec<_> = read.flatten().collect();
        entries.sort_by_key(|e| e.file_name());
        for entry in entries {
            let name = entry.file_name().to_string_lossy().into_owned();
            if name.starts_with('.') {
                continue;
            }
            let path = join(&dir, &name);
            match entry.file_type() {
                Ok(t) if t.is_dir() => queue.push_back(path),
                Ok(_) => {
                    files.push(path);
                    if files.len() >= cap {
                        return files;
                    }
                }
                Err(_) => {}
            }
        }
    }
    files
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
    fn lists_a_subfolder_and_a_plain_folder() {
        let temp = temp_repo();
        let root = &temp.0;
        std::fs::create_dir_all(root.join("src/ui")).unwrap();
        std::fs::write(root.join("src/ui/tab.rs"), "\n").unwrap();
        std::fs::write(root.join("top.txt"), "\n").unwrap();
        // A folder inside the work tree: paths relative to it, nothing from outside it.
        let paths: Vec<String> = Repository::new(root.join("src")).files().unwrap().into_iter().map(|e| e.path).collect();
        assert_eq!(paths, ["ui/tab.rs"]);

        // Outside git: the folder's own entries, folders to be read when opened.
        let plain = std::env::temp_dir().join(format!("scry-plain-files-{}", std::process::id()));
        std::fs::create_dir_all(plain.join("docs/deep")).unwrap();
        std::fs::write(plain.join("a.txt"), "a").unwrap();
        std::fs::write(plain.join("docs/deep/b.txt"), "b").unwrap();
        std::fs::create_dir_all(plain.join(".hidden")).unwrap();
        std::fs::write(plain.join(".hidden/c.txt"), "c").unwrap();
        let entries = Repository::new(&plain).files().unwrap();
        let summary: Vec<(&str, bool)> = entries.iter().map(|e| (e.path.as_str(), e.is_dir)).collect();
        assert_eq!(summary, [(".hidden", true), ("a.txt", false), ("docs", true)]);
        assert_eq!(walk(&plain, 10), ["a.txt", "docs/deep/b.txt"]);
        assert_eq!(walk(&plain, 1), ["a.txt"]);
        let _ = std::fs::remove_dir_all(&plain);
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
