//! Source control actions (spec 6.4, 6.6): stage, unstage, discard and commit,
//! run through the `git` CLI. Paths are passed with `--literal-pathspecs`, so names like `*.rs`
//! or `:(top)x` mean exactly that file.

use std::path::Path;

use crate::git::{self, GitError};
use crate::repository::Repository;
use crate::status::{Change, FileStatus};

/// How to commit (see [`Repository::commit`]).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct CommitOptions {
    pub stage_all: bool,
    pub amend: bool,
}

/// Every path a change touches (a rename's old path too, so unstaging it restores both sides).
fn paths(changes: &[Change]) -> Vec<&str> {
    let mut paths: Vec<&str> = changes
        .iter()
        .flat_map(|c| std::iter::once(c.path.as_str()).chain(c.orig_path.as_deref()))
        .collect();
    paths.sort_unstable();
    paths.dedup();
    paths
}

/// `git --literal-pathspecs <args> -- <paths>`.
fn run_with_paths(repository: &Repository, args: &[&str], paths: &[&str]) -> Result<(), GitError> {
    if paths.is_empty() {
        return Ok(());
    }
    let mut full = vec!["--literal-pathspecs"];
    full.extend_from_slice(args);
    full.push("--");
    full.extend_from_slice(paths);
    git::run(&full, repository.root()).map(|_| ())
}

impl Repository {
    /// Adds the changes to the index: new and modified files, deletions, resolved conflicts.
    pub fn stage(&self, changes: &[Change]) -> Result<(), GitError> {
        run_with_paths(self, &["add", "--all"], &paths(changes))
    }

    /// Takes the changes out of the index, keeping the working tree as it is.
    pub fn unstage(&self, changes: &[Change]) -> Result<(), GitError> {
        let paths = paths(changes);
        if self.has_head() {
            run_with_paths(self, &["restore", "--staged"], &paths)
        } else {
            // Before the first commit there's nothing to restore from: just forget the files.
            run_with_paths(self, &["rm", "--cached", "-r", "--quiet"], &paths)
        }
    }

    /// Throws away working-tree changes: tracked files go back to their staged (index) version;
    /// untracked files are handed to `remove_untracked` (the app moves them to the Trash).
    pub fn discard(
        &self,
        changes: &[Change],
        remove_untracked: impl Fn(&Path) -> std::io::Result<()>,
    ) -> Result<(), GitError> {
        let (untracked, tracked): (Vec<Change>, Vec<Change>) =
            changes.iter().cloned().partition(|c| c.status == FileStatus::Untracked);
        run_with_paths(self, &["restore", "--worktree"], &paths(&tracked))?;
        for change in &untracked {
            let path = self.root().join(&change.path);
            remove_untracked(&path).map_err(|e| GitError(format!("could not remove {}: {e}", change.path)))?;
        }
        Ok(())
    }

    /// Commits the index with `message`. Returns the new commit's short id.
    /// - `stage_all` stages everything first (untracked files included);
    /// - `amend` rewrites the last commit instead; an empty message keeps its old message.
    pub fn commit(&self, message: &str, options: CommitOptions) -> Result<String, GitError> {
        if options.stage_all {
            git::run(&["add", "--all"], self.root())?;
        }
        let mut args = vec!["commit", "--quiet"];
        if options.amend {
            args.push("--amend");
        }
        if options.amend && message.trim().is_empty() {
            args.push("--no-edit");
        } else {
            args.extend(["-m", message]);
        }
        git::run(&args, self.root())?;
        Ok(git::run(&["rev-parse", "--short", "HEAD"], self.root())?.trim().to_string())
    }

    /// Pushes the current branch. Without an upstream it's published to `origin` (or the only
    /// remote) with `--set-upstream`. Returns where it went, e.g. `origin/main`.
    pub fn push(&self) -> Result<String, GitError> {
        let upstream = |repo: &Self| {
            git::run(&["rev-parse", "--abbrev-ref", "--symbolic-full-name", "@{upstream}"], repo.root())
                .map(|s| s.trim().to_string())
        };
        if let Ok(upstream) = upstream(self) {
            git::run(&["push", "--quiet"], self.root())?;
            return Ok(upstream);
        }
        let remotes: Vec<String> = git::run(&["remote"], self.root())?.lines().map(str::to_string).collect();
        let remote = if remotes.iter().any(|r| r == "origin") {
            "origin".to_string()
        } else if let [only] = remotes.as_slice() {
            only.clone()
        } else if remotes.is_empty() {
            return Err(GitError("this repository has no remote to push to".into()));
        } else {
            return Err(GitError(format!("no upstream branch, and several remotes ({}): push from a terminal", remotes.join(", "))));
        };
        git::run(&["push", "--quiet", "--set-upstream", &remote, "HEAD"], self.root())?;
        Ok(upstream(self).unwrap_or(remote))
    }

    fn has_head(&self) -> bool {
        git::run(&["rev-parse", "--verify", "--quiet", "HEAD"], self.root()).is_ok()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::repository::tests::temp_repo;
    use crate::status::Group;

    fn git(dir: &Path, args: &[&str]) {
        let mut full = vec!["-c", "user.name=Scry", "-c", "user.email=scry@example.com"];
        full.extend_from_slice(args);
        git::run(&full, dir).unwrap();
    }

    /// `(group, status letter, path)` for each change, for compact assertions.
    fn summary(repository: &Repository) -> Vec<(Group, char, String)> {
        repository.status().unwrap().changes.into_iter().map(|c| (c.group, c.status.letter(), c.path)).collect()
    }

    fn find(repository: &Repository, group: Group, path: &str) -> Change {
        repository.status().unwrap().changes.into_iter().find(|c| c.group == group && c.path == path).unwrap()
    }

    /// A repo with one committed file, `tracked.txt`.
    fn repo_with_commit() -> (crate::repository::tests::TempDir, Repository) {
        let temp = temp_repo();
        std::fs::write(temp.0.join("tracked.txt"), "one\n").unwrap();
        git(&temp.0, &["add", "tracked.txt"]);
        git(&temp.0, &["commit", "--quiet", "-m", "first"]);
        let repository = Repository::new(&temp.0);
        (temp, repository)
    }

    #[test]
    fn stage_and_unstage_modified_new_and_deleted_files() {
        let (temp, repository) = repo_with_commit();
        std::fs::write(temp.0.join("tracked.txt"), "two\n").unwrap();
        std::fs::write(temp.0.join("new *.txt"), "x\n").unwrap(); // a glob character, taken literally
        std::fs::write(temp.0.join("new other.txt"), "y\n").unwrap();

        let changes: Vec<Change> = repository.status().unwrap().changes;
        let modified = changes.iter().find(|c| c.path == "tracked.txt").unwrap().clone();
        let starry = changes.iter().find(|c| c.path == "new *.txt").unwrap().clone();
        repository.stage(&[modified, starry]).unwrap();
        assert_eq!(
            summary(&repository),
            [
                (Group::Staged, 'A', "new *.txt".to_string()),
                (Group::Staged, 'M', "tracked.txt".to_string()),
                (Group::Changes, 'U', "new other.txt".to_string()),
            ],
            "only the named files are staged, and `*` didn't match the other new file"
        );

        let staged: Vec<Change> = repository.status().unwrap().group(Group::Staged).cloned().collect();
        repository.unstage(&staged).unwrap();
        assert!(summary(&repository).iter().all(|(group, _, _)| *group == Group::Changes));
        assert_eq!(std::fs::read_to_string(temp.0.join("tracked.txt")).unwrap(), "two\n", "work kept");

        std::fs::remove_file(temp.0.join("tracked.txt")).unwrap();
        repository.stage(&[find(&repository, Group::Changes, "tracked.txt")]).unwrap();
        assert!(summary(&repository).contains(&(Group::Staged, 'D', "tracked.txt".to_string())));
    }

    #[test]
    fn unstage_works_before_the_first_commit() {
        let temp = temp_repo();
        std::fs::write(temp.0.join("a.txt"), "a\n").unwrap();
        git(&temp.0, &["add", "a.txt"]);
        let repository = Repository::new(&temp.0);
        repository.unstage(&[find(&repository, Group::Staged, "a.txt")]).unwrap();
        assert_eq!(summary(&repository), [(Group::Changes, 'U', "a.txt".to_string())]);
        assert!(temp.0.join("a.txt").exists());
    }

    #[test]
    fn discard_restores_tracked_files_and_hands_untracked_ones_over() {
        let (temp, repository) = repo_with_commit();
        std::fs::write(temp.0.join("tracked.txt"), "changed\n").unwrap();
        std::fs::write(temp.0.join("scratch.txt"), "new\n").unwrap();
        let changes = repository.status().unwrap().changes;

        let removed = std::cell::RefCell::new(Vec::new());
        repository
            .discard(&changes, |path| {
                removed.borrow_mut().push(path.file_name().unwrap().to_string_lossy().into_owned());
                std::fs::remove_file(path)
            })
            .unwrap();
        assert_eq!(std::fs::read_to_string(temp.0.join("tracked.txt")).unwrap(), "one\n");
        assert_eq!(*removed.borrow(), ["scratch.txt"], "untracked files go through the callback only");
        assert!(summary(&repository).is_empty());
    }

    #[test]
    fn discard_keeps_staged_work() {
        let (temp, repository) = repo_with_commit();
        std::fs::write(temp.0.join("tracked.txt"), "staged\n").unwrap();
        git(&temp.0, &["add", "tracked.txt"]);
        std::fs::write(temp.0.join("tracked.txt"), "staged then edited\n").unwrap();
        repository.discard(&[find(&repository, Group::Changes, "tracked.txt")], |_| Ok(())).unwrap();
        assert_eq!(std::fs::read_to_string(temp.0.join("tracked.txt")).unwrap(), "staged\n", "back to the index");
        assert_eq!(summary(&repository), [(Group::Staged, 'M', "tracked.txt".to_string())]);
    }

    #[test]
    fn commit_staged_or_everything() {
        let (temp, repository) = repo_with_commit();
        git(&temp.0, &["config", "user.name", "Scry"]);
        git(&temp.0, &["config", "user.email", "scry@example.com"]);
        std::fs::write(temp.0.join("tracked.txt"), "two\n").unwrap();
        std::fs::write(temp.0.join("new.txt"), "n\n").unwrap();
        repository.stage(&[find(&repository, Group::Changes, "tracked.txt")]).unwrap();

        let id = repository.commit("Change tracked", CommitOptions::default()).unwrap();
        assert!(!id.is_empty());
        assert_eq!(summary(&repository), [(Group::Changes, 'U', "new.txt".to_string())], "only staged work committed");
        assert_eq!(git::run(&["log", "-1", "--format=%s"], &temp.0).unwrap().trim(), "Change tracked");

        repository.commit("Add the rest", CommitOptions { stage_all: true, amend: false }).unwrap();
        assert!(summary(&repository).is_empty(), "stage_all includes untracked files");
        assert!(repository.commit("Nothing", CommitOptions::default()).is_err(), "nothing to commit is an error");
    }

    fn last_subject(dir: &Path) -> String {
        git::run(&["log", "-1", "--format=%s"], dir).unwrap().trim().to_string()
    }

    #[test]
    fn amend_rewrites_the_last_commit_keeping_its_message_when_empty() {
        let (temp, repository) = repo_with_commit();
        git(&temp.0, &["config", "user.name", "Scry"]);
        git(&temp.0, &["config", "user.email", "scry@example.com"]);
        let count = || git::run(&["rev-list", "--count", "HEAD"], &temp.0).unwrap().trim().to_string();

        std::fs::write(temp.0.join("tracked.txt"), "fixed\n").unwrap();
        repository.stage(&[find(&repository, Group::Changes, "tracked.txt")]).unwrap();
        repository.commit("", CommitOptions { amend: true, ..Default::default() }).unwrap();
        assert_eq!((count(), last_subject(&temp.0)), ("1".into(), "first".into()), "same commit, old message");
        assert!(summary(&repository).is_empty(), "the staged fix went into it");

        repository.commit("Better message", CommitOptions { amend: true, ..Default::default() }).unwrap();
        assert_eq!((count(), last_subject(&temp.0)), ("1".into(), "Better message".into()));
    }

    #[test]
    fn push_publishes_a_new_branch_then_pushes_to_its_upstream() {
        let (temp, repository) = repo_with_commit();
        git(&temp.0, &["config", "user.name", "Scry"]);
        git(&temp.0, &["config", "user.email", "scry@example.com"]);
        assert!(repository.push().unwrap_err().0.contains("no remote"));

        let remote = crate::repository::tests::TempDir::new("scry-remote");
        git::run(&["init", "--quiet", "--bare"], &remote.0).unwrap();
        git(&temp.0, &["remote", "add", "origin", remote.0.to_str().unwrap()]);
        assert_eq!(repository.push().unwrap(), "origin/main", "published with an upstream");

        std::fs::write(temp.0.join("tracked.txt"), "two\n").unwrap();
        repository.commit("Second", CommitOptions { stage_all: true, amend: false }).unwrap();
        assert_eq!(repository.push().unwrap(), "origin/main");
        assert_eq!(git::run(&["log", "-1", "--format=%s", "main"], &remote.0).unwrap().trim(), "Second");
    }
}
