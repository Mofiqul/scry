//! Working-tree status from `git status --porcelain=v2 -z --branch`, grouped like VS Code's
//! Source Control view: Staged Changes / Changes / Merge Changes.

/// What happened to a file, as shown by the status letter.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, serde::Serialize, serde::Deserialize)]
pub enum FileStatus {
    Modified,
    TypeChanged,
    Added,
    Deleted,
    Renamed,
    Copied,
    Untracked,
    /// Unmerged path (merge or rebase conflict).
    Conflicted,
}

impl FileStatus {
    /// VS Code's status letter.
    pub fn letter(self) -> char {
        match self {
            FileStatus::Modified => 'M',
            FileStatus::TypeChanged => 'T',
            FileStatus::Added => 'A',
            FileStatus::Deleted => 'D',
            FileStatus::Renamed => 'R',
            FileStatus::Copied => 'C',
            FileStatus::Untracked => 'U',
            FileStatus::Conflicted => '!',
        }
    }

    fn from_code(code: char) -> Option<Self> {
        match code {
            'M' => Some(FileStatus::Modified),
            'T' => Some(FileStatus::TypeChanged),
            'A' => Some(FileStatus::Added),
            'D' => Some(FileStatus::Deleted),
            'R' => Some(FileStatus::Renamed),
            'C' => Some(FileStatus::Copied),
            _ => None, // '.' = unmodified on that side
        }
    }
}

/// Which section of the Source Control view a change belongs to.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, serde::Serialize, serde::Deserialize)]
pub enum Group {
    /// Conflicts, listed first like VS Code.
    Merge,
    /// In the index (HEAD → index).
    Staged,
    /// In the working tree (index → working tree), including untracked files.
    Changes,
}

/// One row in the file list. A file that is both staged and modified again appears twice,
/// once in Staged and once in Changes.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct Change {
    /// Path relative to the repository root, `/`-separated.
    pub path: String,
    /// The old path for renames and copies.
    pub orig_path: Option<String>,
    pub status: FileStatus,
    pub group: Group,
}

/// Branch line of `git status --branch`.
#[derive(Debug, Clone, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct BranchInfo {
    /// `None` when HEAD is detached.
    pub head: Option<String>,
    /// Commit id, or `None` before the first commit.
    pub oid: Option<String>,
    pub upstream: Option<String>,
    pub ahead: u32,
    pub behind: u32,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct Status {
    pub branch: BranchInfo,
    /// Sorted by group (Merge, Staged, Changes), then path.
    pub changes: Vec<Change>,
}

/// Counts for the status bar and tab badge.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct Counts {
    pub modified: usize,
    pub added: usize,
    pub deleted: usize,
    pub conflicted: usize,
    /// Distinct changed paths (a file staged *and* modified counts once).
    pub files: usize,
}

impl Status {
    pub fn group(&self, group: Group) -> impl Iterator<Item = &Change> {
        self.changes.iter().filter(move |c| c.group == group)
    }

    pub fn counts(&self) -> Counts {
        let mut counts = Counts::default();
        let mut paths = std::collections::HashSet::new();
        for change in &self.changes {
            paths.insert(change.path.as_str());
            match change.status {
                FileStatus::Modified | FileStatus::TypeChanged | FileStatus::Renamed | FileStatus::Copied => {
                    counts.modified += 1
                }
                FileStatus::Added | FileStatus::Untracked => counts.added += 1,
                FileStatus::Deleted => counts.deleted += 1,
                FileStatus::Conflicted => counts.conflicted += 1,
            }
        }
        counts.files = paths.len();
        counts
    }
}

/// Parses the output of `git status --porcelain=v2 -z --branch [--untracked-files=all]`.
///
/// Format: NUL-terminated records. Headers start with `# `; entries are
/// `1 XY …8 fields… path`, `2 XY …9 fields… path\0orig_path`, `u XY …10 fields… path`,
/// `? path` and `! path`. Paths are the last field and may contain spaces.
pub fn parse_porcelain_v2(output: &str) -> Status {
    let mut status = Status::default();
    let mut records = output.split('\0');

    while let Some(record) = records.next() {
        if record.is_empty() {
            continue;
        }
        if let Some(header) = record.strip_prefix("# ") {
            parse_header(header, &mut status.branch);
            continue;
        }
        let kind = record.as_bytes()[0];
        match kind {
            b'1' => {
                let Some((xy, path)) = fields(record, 8) else { continue };
                push_entry(&mut status.changes, xy, path, None);
            }
            b'2' => {
                let Some((xy, path)) = fields(record, 9) else { continue };
                // The original path is the next NUL-separated record.
                let orig = records.next().map(str::to_string);
                push_entry(&mut status.changes, xy, path, orig);
            }
            b'u' => {
                if let Some((_, path)) = fields(record, 10) {
                    status.changes.push(Change {
                        path: path.to_string(),
                        orig_path: None,
                        status: FileStatus::Conflicted,
                        group: Group::Merge,
                    });
                }
            }
            b'?' => {
                if let Some(path) = record.strip_prefix("? ") {
                    status.changes.push(Change {
                        path: path.to_string(),
                        orig_path: None,
                        status: FileStatus::Untracked,
                        group: Group::Changes,
                    });
                }
            }
            _ => {} // '!' ignored files, unknown records
        }
    }

    status.changes.sort_by(|a, b| (a.group, &a.path).cmp(&(b.group, &b.path)));
    status
}

/// Splits `<kind> <XY> <n-1 more fields> <path>` and returns (XY, path).
fn fields(record: &str, fields_before_path: usize) -> Option<(&str, &str)> {
    let mut parts = record.splitn(fields_before_path + 1, ' ');
    let _kind = parts.next()?;
    let xy = parts.next()?;
    for _ in 2..fields_before_path {
        parts.next()?;
    }
    let path = parts.next()?;
    (xy.len() == 2 && !path.is_empty()).then_some((xy, path))
}

/// An ordinary or renamed entry: X (index side) goes to Staged, Y (worktree side) to Changes.
fn push_entry(changes: &mut Vec<Change>, xy: &str, path: &str, orig: Option<String>) {
    let mut chars = xy.chars();
    let (x, y) = (chars.next().unwrap_or('.'), chars.next().unwrap_or('.'));
    if let Some(status) = FileStatus::from_code(x) {
        let orig_path = matches!(status, FileStatus::Renamed | FileStatus::Copied).then(|| orig.clone()).flatten();
        changes.push(Change { path: path.to_string(), orig_path, status, group: Group::Staged });
    }
    if let Some(status) = FileStatus::from_code(y) {
        let orig_path = matches!(status, FileStatus::Renamed | FileStatus::Copied).then_some(orig).flatten();
        changes.push(Change { path: path.to_string(), orig_path, status, group: Group::Changes });
    }
}

fn parse_header(header: &str, branch: &mut BranchInfo) {
    let (key, value) = header.split_once(' ').unwrap_or((header, ""));
    match key {
        "branch.oid" => branch.oid = (value != "(initial)").then(|| value.to_string()),
        "branch.head" => branch.head = (value != "(detached)").then(|| value.to_string()),
        "branch.upstream" => branch.upstream = Some(value.to_string()),
        "branch.ab" => {
            for part in value.split(' ') {
                if let Some(n) = part.strip_prefix('+') {
                    branch.ahead = n.parse().unwrap_or(0);
                } else if let Some(n) = part.strip_prefix('-') {
                    branch.behind = n.parse().unwrap_or(0);
                }
            }
        }
        _ => {}
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const OID: &str = "1111111111111111111111111111111111111111";

    fn ordinary(xy: &str, path: &str) -> String {
        format!("1 {xy} N... 100644 100644 100644 {OID} {OID} {path}\0")
    }

    #[test]
    fn parses_branch_headers() {
        let out = format!(
            "# branch.oid {OID}\0# branch.head main\0# branch.upstream origin/main\0# branch.ab +2 -1\0"
        );
        let status = parse_porcelain_v2(&out);
        assert_eq!(status.branch.head.as_deref(), Some("main"));
        assert_eq!(status.branch.oid.as_deref(), Some(OID));
        assert_eq!(status.branch.upstream.as_deref(), Some("origin/main"));
        assert_eq!((status.branch.ahead, status.branch.behind), (2, 1));
    }

    #[test]
    fn parses_initial_and_detached_heads() {
        let status = parse_porcelain_v2("# branch.oid (initial)\0# branch.head (detached)\0");
        assert_eq!(status.branch.oid, None);
        assert_eq!(status.branch.head, None);
    }

    #[test]
    fn splits_staged_and_unstaged_sides() {
        let status = parse_porcelain_v2(&ordinary("MM", "src/lib.rs"));
        assert_eq!(status.changes.len(), 2);
        assert_eq!(status.group(Group::Staged).next().unwrap().status, FileStatus::Modified);
        assert_eq!(status.group(Group::Changes).next().unwrap().status, FileStatus::Modified);
        assert_eq!(status.counts().files, 1, "same path counts once");
    }

    #[test]
    fn maps_status_codes() {
        let out = [ordinary("A.", "new.rs"), ordinary(".D", "gone.rs"), ordinary(".T", "link")].concat();
        let status = parse_porcelain_v2(&out);
        let find = |p: &str| status.changes.iter().find(|c| c.path == p).unwrap();
        assert_eq!((find("new.rs").status, find("new.rs").group), (FileStatus::Added, Group::Staged));
        assert_eq!((find("gone.rs").status, find("gone.rs").group), (FileStatus::Deleted, Group::Changes));
        assert_eq!(find("link").status, FileStatus::TypeChanged);
    }

    #[test]
    fn keeps_spaces_and_unicode_in_paths() {
        let status = parse_porcelain_v2(&ordinary(".M", "docs/read me ü 日本.md"));
        assert_eq!(status.changes[0].path, "docs/read me ü 日本.md");
    }

    #[test]
    fn parses_renames_with_original_path() {
        let out = format!("2 R. N... 100644 100644 100644 {OID} {OID} R100 new name.rs\0old name.rs\0");
        let status = parse_porcelain_v2(&out);
        assert_eq!(status.changes.len(), 1);
        let change = &status.changes[0];
        assert_eq!(change.status, FileStatus::Renamed);
        assert_eq!(change.path, "new name.rs");
        assert_eq!(change.orig_path.as_deref(), Some("old name.rs"));
        assert_eq!(change.group, Group::Staged);
    }

    #[test]
    fn rename_record_does_not_swallow_the_next_entry() {
        let out = format!(
            "2 R. N... 100644 100644 100644 {OID} {OID} R100 b.rs\0a.rs\0{}",
            ordinary(".M", "c.rs")
        );
        let paths: Vec<_> = parse_porcelain_v2(&out).changes.into_iter().map(|c| c.path).collect();
        assert_eq!(paths, ["b.rs", "c.rs"]);
    }

    #[test]
    fn parses_conflicts_and_untracked() {
        let out = format!("u UU N... 100644 100644 100644 100644 {OID} {OID} {OID} conflict.rs\0? new file.txt\0! ignored.log\0");
        let status = parse_porcelain_v2(&out);
        assert_eq!(status.changes.len(), 2, "ignored files are skipped");
        assert_eq!(status.changes[0].group, Group::Merge, "conflicts sort first");
        assert_eq!(status.changes[0].status, FileStatus::Conflicted);
        assert_eq!(status.changes[1].status, FileStatus::Untracked);
        assert_eq!(status.changes[1].path, "new file.txt");
    }

    #[test]
    fn counts_by_kind() {
        let out = [
            ordinary(".M", "a"),
            ordinary("A.", "b"),
            ordinary(".D", "c"),
            "? d\0".to_string(),
        ]
        .concat();
        let counts = parse_porcelain_v2(&out).counts();
        assert_eq!((counts.modified, counts.added, counts.deleted, counts.files), (1, 2, 1, 4));
    }

    #[test]
    fn ignores_garbage() {
        assert_eq!(parse_porcelain_v2("").changes.len(), 0);
        assert_eq!(parse_porcelain_v2("1 M\0zzz\0").changes.len(), 0);
    }
}
