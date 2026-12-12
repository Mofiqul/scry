//! The Source Control Graph (spec 6.7): commit history with ref labels, the lanes to draw it
//! with, and a commit's changed files.

use std::path::Path;

use crate::git::{self, GitError};
use crate::status::{Change, FileStatus, Group};

/// How many commits the graph shows.
pub const LIMIT: usize = 200;

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum RefKind {
    /// The checked-out branch (`HEAD -> main`), or `HEAD` itself when detached.
    Head,
    Branch,
    Remote,
    Tag,
}

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct Ref {
    pub kind: RefKind,
    /// Short name: `main`, `origin/main`, `v1.0`.
    pub name: String,
}

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct Commit {
    pub id: String,
    pub parents: Vec<String>,
    pub refs: Vec<Ref>,
    pub author: String,
    /// Unix seconds.
    pub time: i64,
    pub subject: String,
}

impl Commit {
    pub fn short_id(&self) -> &str {
        &self.id[..self.id.len().min(7)]
    }

    pub fn is_head(&self) -> bool {
        self.refs.iter().any(|r| r.kind == RefKind::Head)
    }
}

/// The history of HEAD and its upstream, newest first (topological), up to `LIMIT` commits.
/// Empty for a repository without commits.
pub fn log(root: &Path) -> Result<Vec<Commit>, GitError> {
    if git::run(&["rev-parse", "--verify", "--quiet", "HEAD"], root).is_err() {
        return Ok(Vec::new());
    }
    let limit = format!("-n{LIMIT}");
    let mut args = vec![
        "log",
        "--topo-order",
        "--decorate=full",
        limit.as_str(),
        "--format=%H%x1f%P%x1f%D%x1f%an%x1f%at%x1f%s%x1e",
        "HEAD",
    ];
    let upstream = git::run(&["rev-parse", "--abbrev-ref", "--symbolic-full-name", "@{upstream}"], root).ok();
    let upstream = upstream.map(|u| u.trim().to_string()).filter(|u| !u.is_empty());
    if let Some(upstream) = &upstream {
        args.push(upstream);
    }
    args.push("--");
    Ok(parse_log(&git::run(&args, root)?))
}

fn parse_log(output: &str) -> Vec<Commit> {
    output
        .split('\u{1e}')
        .filter_map(|record| {
            let mut fields = record.trim_start_matches('\n').split('\u{1f}');
            let id = fields.next()?.trim().to_string();
            if id.is_empty() {
                return None;
            }
            let parents = fields.next()?.split_whitespace().map(str::to_string).collect();
            let refs = parse_refs(fields.next()?);
            let author = fields.next()?.to_string();
            let time = fields.next()?.trim().parse().unwrap_or(0);
            let subject = fields.next()?.trim_end().to_string();
            Some(Commit { id, parents, refs, author, time, subject })
        })
        .collect()
}

/// `%D` with full ref names: `HEAD -> refs/heads/main, refs/remotes/origin/main, tag: refs/tags/v1`.
fn parse_refs(decorations: &str) -> Vec<Ref> {
    let mut refs = Vec::new();
    for item in decorations.split(", ").map(str::trim).filter(|s| !s.is_empty()) {
        let (kind, name) = if let Some(branch) = item.strip_prefix("HEAD -> ") {
            (RefKind::Head, branch.trim_start_matches("refs/heads/"))
        } else if item == "HEAD" {
            (RefKind::Head, "HEAD")
        } else if let Some(tag) = item.strip_prefix("tag: ") {
            (RefKind::Tag, tag.trim_start_matches("refs/tags/"))
        } else if let Some(remote) = item.strip_prefix("refs/remotes/") {
            if remote.ends_with("/HEAD") {
                continue; // origin/HEAD: noise
            }
            (RefKind::Remote, remote)
        } else if let Some(branch) = item.strip_prefix("refs/heads/") {
            (RefKind::Branch, branch)
        } else {
            continue; // stashes, notes…
        };
        refs.push(Ref { kind, name: name.to_string() });
    }
    refs
}

/// Which half of a row a line is in: from the top edge (at `from`) to the dot's height (at
/// `to`), or from the dot's height (at `from`) to the bottom edge (at `to`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Half {
    Top,
    Bottom,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Line {
    pub half: Half,
    pub from: usize,
    pub to: usize,
    /// Lane color index (0..COLORS).
    pub color: usize,
}

/// One commit's row of the graph.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Row {
    /// The dot's lane and color.
    pub node: usize,
    pub color: usize,
    pub lines: Vec<Line>,
    /// Lanes used in this row (for its width).
    pub width: usize,
}

/// VS Code's graph cycles five lane colors.
pub const COLORS: usize = 5;

/// Lays out lanes for commits in topological order: each commit takes the lane that was waiting
/// for it (or a free one); its first parent continues that lane, further parents branch out to
/// other lanes (or join lanes already waiting for them); lanes passing by go straight down.
pub fn layout(commits: &[Commit]) -> Vec<Row> {
    let mut lanes: Vec<Option<(String, usize)>> = Vec::new();
    let mut next_color = 0;
    let mut new_color = || {
        let color = next_color % COLORS;
        next_color += 1;
        color
    };
    let mut rows = Vec::with_capacity(commits.len());
    for commit in commits {
        let mut lines = Vec::new();
        let waiting = lanes.iter().position(|l| l.as_ref().is_some_and(|(id, _)| *id == commit.id));
        let node = waiting.unwrap_or_else(|| match lanes.iter().position(Option::is_none) {
            Some(free) => free,
            None => {
                lanes.push(None);
                lanes.len() - 1
            }
        });
        let color = match &lanes[node] {
            Some((_, color)) if waiting.is_some() => *color,
            _ => new_color(),
        };
        let width_above = lanes.len();
        // Top half: lanes waiting for this commit come into the dot; the others pass by.
        let mut passing = Vec::new();
        for (i, lane) in lanes.iter_mut().enumerate() {
            let Some((id, lane_color)) = lane.clone() else { continue };
            if id == commit.id {
                lines.push(Line { half: Half::Top, from: i, to: node, color: lane_color });
                if i != node {
                    *lane = None;
                }
            } else {
                lines.push(Line { half: Half::Top, from: i, to: i, color: lane_color });
                passing.push(i);
            }
        }
        // Bottom half: out to the parents.
        lanes[node] = None;
        for (k, parent) in commit.parents.iter().enumerate() {
            if let Some(p) = lanes.iter().position(|l| l.as_ref().is_some_and(|(id, _)| id == parent)) {
                let lane_color = lanes[p].as_ref().map_or(color, |(_, c)| *c);
                lines.push(Line { half: Half::Bottom, from: node, to: p, color: lane_color });
            } else if k == 0 {
                lanes[node] = Some((parent.clone(), color));
                lines.push(Line { half: Half::Bottom, from: node, to: node, color });
            } else {
                let slot = match lanes.iter().enumerate().position(|(i, l)| l.is_none() && i != node) {
                    Some(free) => free,
                    None => {
                        lanes.push(None);
                        lanes.len() - 1
                    }
                };
                let branch_color = new_color();
                lanes[slot] = Some((parent.clone(), branch_color));
                lines.push(Line { half: Half::Bottom, from: node, to: slot, color: branch_color });
            }
        }
        for i in passing {
            if let Some((_, lane_color)) = &lanes[i] {
                lines.push(Line { half: Half::Bottom, from: i, to: i, color: *lane_color });
            }
        }
        let width = width_above.max(lanes.len()).max(node + 1);
        while matches!(lanes.last(), Some(None)) {
            lanes.pop();
        }
        rows.push(Row { node, color, lines, width });
    }
    rows
}

/// The files a commit changed, against its first parent (everything, for a root commit).
pub fn commit_files(root: &Path, id: &str) -> Result<Vec<Change>, GitError> {
    let output = git::run(&["diff-tree", "--no-commit-id", "-m", "--first-parent", "-r", "-M", "--root", "--name-status", "-z", id], root)?;
    let mut fields = output.split('\0').filter(|f| !f.is_empty());
    let mut changes = Vec::new();
    while let Some(code) = fields.next() {
        let status = match code.chars().next() {
            Some('A') => FileStatus::Added,
            Some('D') => FileStatus::Deleted,
            Some('R') => FileStatus::Renamed,
            Some('C') => FileStatus::Copied,
            Some('T') => FileStatus::TypeChanged,
            _ => FileStatus::Modified,
        };
        let first = fields.next().unwrap_or_default().to_string();
        let (path, orig_path) = if matches!(status, FileStatus::Renamed | FileStatus::Copied) {
            (fields.next().unwrap_or_default().to_string(), Some(first))
        } else {
            (first, None)
        };
        // The group doesn't apply to a commit's files; `Staged` reads as "committed".
        changes.push(Change { path, orig_path, status, group: Group::Staged });
    }
    Ok(changes)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::repository::tests::temp_repo;

    fn commit(id: &str, parents: &[&str]) -> Commit {
        Commit { id: id.into(), parents: parents.iter().map(|p| p.to_string()).collect(), refs: vec![], author: String::new(), time: 0, subject: String::new() }
    }

    #[test]
    fn parses_log_records_and_refs() {
        let output = "aaa\u{1f}bbb ccc\u{1f}HEAD -> refs/heads/main, refs/remotes/origin/main, refs/remotes/origin/HEAD, tag: refs/tags/v1\u{1f}Ann\u{1f}1700000000\u{1f}Merge it\u{1e}\nbbb\u{1f}\u{1f}\u{1f}Bob\u{1f}1690000000\u{1f}First\u{1e}\n";
        let commits = parse_log(output);
        assert_eq!(commits.len(), 2);
        assert_eq!(commits[0].parents, ["bbb", "ccc"]);
        assert_eq!(
            commits[0].refs,
            [
                Ref { kind: RefKind::Head, name: "main".into() },
                Ref { kind: RefKind::Remote, name: "origin/main".into() },
                Ref { kind: RefKind::Tag, name: "v1".into() },
            ]
        );
        assert!(commits[0].is_head());
        assert_eq!((commits[1].subject.as_str(), commits[1].time, commits[1].refs.len()), ("First", 1690000000, 0));
    }

    #[test]
    fn lanes_for_a_branch_and_merge() {
        // m merges b into a; a and b both come from r.
        //   m      lane 0
        //   |\
        //   a |    lane 0
        //   | b    lane 1
        //   |/
        //   r      lane 0
        let commits = [commit("m", &["a", "b"]), commit("a", &["r"]), commit("b", &["r"]), commit("r", &[])];
        let rows = layout(&commits);
        let nodes: Vec<usize> = rows.iter().map(|r| r.node).collect();
        assert_eq!(nodes, [0, 0, 1, 0]);
        // The merge branches out to lane 1, in a new color.
        assert!(rows[0].lines.contains(&Line { half: Half::Bottom, from: 0, to: 1, color: 1 }));
        // b's lane passes a by, then b joins r's lane (lane 0) on the way down.
        assert!(rows[1].lines.contains(&Line { half: Half::Top, from: 1, to: 1, color: 1 }));
        assert!(rows[2].lines.contains(&Line { half: Half::Bottom, from: 1, to: 0, color: 0 }));
        assert_eq!(rows.iter().map(|r| r.width).max(), Some(2));
        assert!(rows[3].lines.iter().all(|l| l.half == Half::Top), "the root commit ends its lane");
    }

    #[test]
    fn real_history_and_commit_files() {
        let temp = temp_repo();
        let dir = &temp.0;
        let git = |args: &[&str]| git::run(args, dir).unwrap();
        let commit_all = |message: &str| {
            git(&["add", "-A"]);
            git(&["-c", "user.name=Scry", "-c", "user.email=scry@example.com", "commit", "--quiet", "-m", message]);
        };
        assert_eq!(log(dir).unwrap(), vec![], "no commits yet");
        std::fs::write(dir.join("a.txt"), "one\n").unwrap();
        commit_all("first");
        std::fs::write(dir.join("a.txt"), "two\n").unwrap();
        std::fs::write(dir.join("b.txt"), "new\n").unwrap();
        commit_all("second");
        git(&["-c", "tag.gpgSign=false", "tag", "v1"]);
        let commits = log(dir).unwrap();
        assert_eq!(commits.iter().map(|c| c.subject.as_str()).collect::<Vec<_>>(), ["second", "first"]);
        assert_eq!(commits[0].refs, [Ref { kind: RefKind::Head, name: "main".into() }, Ref { kind: RefKind::Tag, name: "v1".into() }]);
        let files = commit_files(dir, &commits[0].id).unwrap();
        let summary: Vec<(String, FileStatus)> = files.iter().map(|c| (c.path.clone(), c.status)).collect();
        assert_eq!(summary, [("a.txt".to_string(), FileStatus::Modified), ("b.txt".to_string(), FileStatus::Added)]);
        let first = commit_files(dir, &commits[1].id).unwrap();
        assert_eq!(first.iter().map(|c| c.status).collect::<Vec<_>>(), [FileStatus::Added], "the root commit adds everything");
    }
}
