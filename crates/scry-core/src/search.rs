//! Finding and replacing text (spec 6.8, 9.9): one query (match case, whole word, regular
//! expression) for the find bar in a file and the Search view across the project, and the
//! project's files to search, listed as Quick Open lists them (9.4).

use std::collections::HashSet;
use std::ops::Range;
use std::path::Path;

use regex::Regex;
use serde::{Deserialize, Serialize};

/// The most matches a project search returns (spec 6.8).
pub const MAX_MATCHES: usize = 20_000;
/// The most files listed outside git, as Quick Open (9.4).
pub const MAX_FILES: usize = 20_000;
/// A file with a NUL in its first bytes is binary, and skipped.
const BINARY_SNIFF: usize = 8 * 1024;
/// Characters of a match's line kept around it for the results list.
const PREVIEW_BEFORE: usize = 40;
const PREVIEW_MAX: usize = 240;

/// What to look for.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Query {
    pub text: String,
    /// Match case; off is smart-case (case-insensitive unless the text has a capital, 10.2).
    pub case: bool,
    pub word: bool,
    pub regex: bool,
}

impl Query {
    pub fn is_empty(&self) -> bool {
        self.text.is_empty()
    }

    /// The query as a regular expression (`^` / `$` at line ends); an invalid one's error.
    pub fn compile(&self) -> Result<Regex, String> {
        let mut pattern = if self.regex { self.text.clone() } else { regex::escape(&self.text) };
        if self.word {
            pattern = format!(r"\b(?:{pattern})\b");
        }
        let insensitive = !self.case && !self.text.chars().any(char::is_uppercase);
        let flags = if insensitive { "(?mi)" } else { "(?m)" };
        Regex::new(&format!("{flags}{pattern}")).map_err(|e| match e {
            regex::Error::Syntax(message) => message.lines().last().unwrap_or("Invalid regular expression").trim().to_string(),
            other => other.to_string(),
        })
    }
}

/// The Search view's fields and toggles, as the session keeps them per project (spec 6.8).
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct SearchFields {
    pub query: Query,
    pub replace: String,
    pub include: String,
    pub exclude: String,
}

/// Every match in `text` (byte ranges, non-empty), up to `cap`.
pub fn find_in_text(re: &Regex, text: &str, cap: usize) -> Vec<Range<usize>> {
    re.find_iter(text).filter(|m| !m.is_empty()).take(cap).map(|m| m.range()).collect()
}

/// `text` with the matches at `ranges` replaced: `$1`, `${name}` expanded with a regular
/// expression, the replacement taken as it is otherwise. Ranges that aren't matches of `re` in
/// `text` (the text changed since) are left alone. Returns the text and how many were replaced.
pub fn replace_in_text(re: &Regex, text: &str, ranges: &[Range<usize>], replacement: &str, expand: bool) -> (String, usize) {
    let wanted: HashSet<(usize, usize)> = ranges.iter().map(|r| (r.start, r.end)).collect();
    let mut out = String::with_capacity(text.len());
    let mut last = 0;
    let mut count = 0;
    for caps in re.captures_iter(text) {
        let m = caps.get(0).expect("group 0");
        if m.is_empty() || !wanted.contains(&(m.start(), m.end())) {
            continue;
        }
        out.push_str(&text[last..m.start()]);
        if expand {
            caps.expand(replacement, &mut out);
        } else {
            out.push_str(replacement);
        }
        last = m.end();
        count += 1;
    }
    out.push_str(&text[last..]);
    (out, count)
}

/// One match in a file, for the results list.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Match {
    /// Bytes in the file.
    pub range: Range<usize>,
    /// 0-based line of its start, and its byte column there.
    pub line: u32,
    pub column: usize,
    /// Its line (cut down around it when long), and the match within that.
    pub preview: String,
    pub preview_match: Range<usize>,
}

/// A file's matches.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct FileMatches {
    /// Relative to the searched folder.
    pub path: String,
    pub matches: Vec<Match>,
}

/// A search's results.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct SearchResult {
    pub files: Vec<FileMatches>,
    /// It stopped at the cap.
    pub truncated: bool,
}

impl SearchResult {
    pub fn match_count(&self) -> usize {
        self.files.iter().map(|f| f.matches.len()).sum()
    }
}

/// The matches in one file's text, with their lines, up to `cap`.
pub fn matches_in_text(re: &Regex, text: &str, cap: usize) -> Vec<Match> {
    let ranges = find_in_text(re, text, cap);
    let mut matches = Vec::with_capacity(ranges.len());
    // Walk the lines once, in step with the (ordered) matches.
    let (mut line, mut line_start) = (0u32, 0usize);
    for range in ranges {
        while let Some(newline) = text[line_start..range.start].find('\n') {
            line_start += newline + 1;
            line += 1;
        }
        let line_end = text[line_start..].find('\n').map_or(text.len(), |i| line_start + i);
        let line_text = text[line_start..line_end].trim_end_matches('\r');
        let column = range.start - line_start;
        let end_in_line = (range.end - line_start).min(line_text.len()).max(column);
        let (preview, preview_match) = preview(line_text, column..end_in_line);
        matches.push(Match { range, line, column, preview, preview_match });
    }
    matches
}

/// A line cut to fit the results list, keeping the match and some text before it.
fn preview(line: &str, m: Range<usize>) -> (String, Range<usize>) {
    let floor = |mut i: usize| {
        while !line.is_char_boundary(i) {
            i -= 1;
        }
        i
    };
    let mut start = floor(m.start.saturating_sub(PREVIEW_BEFORE));
    // Start at a word when cutting, and without leading blanks.
    if start > 0
        && let Some(space) = line[start..m.start].find(' ')
    {
        start += space + 1;
    }
    let start = start + (line[start..m.start].len() - line[start..m.start].trim_start().len());
    let end = floor((start + PREVIEW_MAX).max(m.end).min(line.len()));
    let prefix = if line[..start].trim().is_empty() { "" } else { "…" };
    let text = format!("{prefix}{}", &line[start..end]);
    let shift = prefix.len();
    (text, m.start - start + shift..m.end.min(end) - start + shift)
}

/// Whether a file is binary (a NUL in its first bytes).
pub fn is_binary(bytes: &[u8]) -> bool {
    bytes[..bytes.len().min(BINARY_SNIFF)].contains(&0)
}

/// Whether `path` passes "files to include" / "files to exclude": comma-separated terms in the
/// Source Control filter's syntax (spec 6.2); any include term, and no exclude term.
pub fn path_included(path: &str, include: &str, exclude: &str) -> bool {
    let terms = |list: &str| list.split(',').map(str::trim).filter(|t| !t.is_empty()).map(str::to_string).collect::<Vec<_>>();
    let (include, exclude) = (terms(include), terms(exclude));
    (include.is_empty() || include.iter().any(|t| crate::filter::matches(path, t))) && !exclude.iter().any(|t| crate::filter::matches(path, t))
}

/// The files under `root` to search, relative to it: git's (tracked and untracked, ignored ones
/// left out) inside a repository, else the folder's (dot-folders skipped, at most
/// [`MAX_FILES`]), as Quick Open lists them (spec 9.4).
pub fn searchable_files(root: &Path) -> Vec<String> {
    match crate::git::run(&["ls-files", "-z", "--cached", "--others", "--exclude-standard", "--deduplicate"], root) {
        Ok(listed) => {
            let mut files: Vec<String> = listed.split('\0').filter(|p| !p.is_empty() && !p.ends_with('/')).map(str::to_string).collect();
            files.sort();
            files.dedup();
            files
        }
        Err(_) => crate::files::walk(root, MAX_FILES),
    }
}

/// Searches the files under `root` (`files`, else [`searchable_files`]), skipping binary files,
/// files over [`crate::file_ops::MAX_EDIT_SIZE`], folders and files that are gone. Stops at `cap`
/// matches.
pub fn search_files(root: &Path, files: Option<Vec<String>>, query: &Query, include: &str, exclude: &str, cap: usize) -> Result<SearchResult, String> {
    if query.is_empty() {
        return Ok(SearchResult::default());
    }
    let re = query.compile()?;
    let files = files.unwrap_or_else(|| searchable_files(root));
    let mut result = SearchResult::default();
    let mut left = cap;
    for path in files.into_iter().filter(|p| path_included(p, include, exclude)) {
        let full = root.join(&path);
        let Ok(meta) = std::fs::metadata(&full) else { continue };
        if !meta.is_file() || meta.len() > crate::file_ops::MAX_EDIT_SIZE {
            continue;
        }
        let Ok(bytes) = std::fs::read(&full) else { continue };
        if is_binary(&bytes) {
            continue;
        }
        let text = String::from_utf8_lossy(&bytes);
        // One more than fits tells that there were more.
        let mut matches = matches_in_text(&re, &text, left + 1);
        if matches.len() > left {
            matches.truncate(left);
            result.truncated = true;
        }
        left -= matches.len();
        if !matches.is_empty() {
            result.files.push(FileMatches { path, matches });
        }
        if left == 0 {
            result.truncated = true;
            break;
        }
    }
    Ok(result)
}

/// Replaces the matches at `ranges` in a file on disk (spec 6.8, Replace All for files that
/// aren't open): only those still matching. Returns how many were replaced.
pub fn replace_in_file(path: &Path, query: &Query, ranges: &[Range<usize>], replacement: &str) -> Result<usize, String> {
    let re = query.compile()?;
    let text = std::fs::read_to_string(path).map_err(|e| format!("{}: {e}", path.display()))?;
    let (new, count) = replace_in_text(&re, &text, ranges, replacement, query.regex);
    if count > 0 {
        crate::file_ops::write_atomic(path, &new).map_err(|e| format!("{}: {e}", path.display()))?;
    }
    Ok(count)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn q(text: &str) -> Query {
        Query { text: text.into(), ..Default::default() }
    }

    fn found(query: &Query, text: &str) -> Vec<&'static str> {
        let re = query.compile().unwrap();
        find_in_text(&re, text, usize::MAX).into_iter().map(|r| &*text[r].to_string().leak()).collect()
    }

    #[test]
    fn smart_case_unless_match_case() {
        assert_eq!(found(&q("foo"), "foo Foo FOO"), ["foo", "Foo", "FOO"]);
        assert_eq!(found(&q("Foo"), "foo Foo FOO"), ["Foo"], "a capital makes it case-sensitive");
        assert_eq!(found(&Query { case: true, ..q("foo") }, "foo Foo"), ["foo"]);
    }

    #[test]
    fn whole_words_and_literal_text() {
        assert_eq!(found(&Query { word: true, ..q("in") }, "in inside main in."), ["in", "in"]);
        assert_eq!(found(&q("a.b"), "a.b axb"), ["a.b"], "literal: . is a dot");
        assert_eq!(found(&q("(x)"), "f(x)"), ["(x)"]);
    }

    #[test]
    fn regular_expressions() {
        let re = Query { regex: true, ..q(r"fn (\w+)") };
        assert_eq!(found(&re, "fn main() {}\nfn run()"), ["fn main", "fn run"]);
        assert_eq!(found(&Query { regex: true, ..q("^b") }, "a\nb\nab"), ["b"], "^ at line starts");
        assert!(Query { regex: true, ..q("(") }.compile().is_err());
    }

    #[test]
    fn replace_expands_captures_only_with_regex() {
        let text = "fn main() {}\nfn run()";
        let re_query = Query { regex: true, ..q(r"fn (\w+)") };
        let re = re_query.compile().unwrap();
        let all = find_in_text(&re, text, usize::MAX);
        assert_eq!(replace_in_text(&re, text, &all, "def $1", true), ("def main() {}\ndef run()".into(), 2));
        assert_eq!(replace_in_text(&re, text, &all[1..], "def $1", true).0, "fn main() {}\ndef run()", "only the ranges given");
        let literal = q("main").compile().unwrap();
        let all = find_in_text(&literal, text, usize::MAX);
        assert_eq!(replace_in_text(&literal, text, &all, "$1", false).0, "fn $1() {}\nfn run()", "literal: $1 as it is");
        assert_eq!(replace_in_text(&literal, "xxxx main", &all, "y", false).1, 0, "stale ranges are skipped");
    }

    #[test]
    fn matches_have_lines_columns_and_previews() {
        let re = q("needle").compile().unwrap();
        let text = "first\n  a needle here\nneedle";
        let matches = matches_in_text(&re, text, 10);
        assert_eq!(matches.iter().map(|m| (m.line, m.column)).collect::<Vec<_>>(), [(1, 4), (2, 0)]);
        assert_eq!(matches[0].preview, "a needle here", "leading blanks dropped");
        assert_eq!(&matches[0].preview[matches[0].preview_match.clone()], "needle");
        let long = format!("{} needle", "word ".repeat(30));
        let m = &matches_in_text(&re, &long, 1)[0];
        assert!(m.preview.starts_with('…') && m.preview.len() < long.len());
        assert_eq!(&m.preview[m.preview_match.clone()], "needle");
    }

    #[test]
    fn include_and_exclude() {
        assert!(path_included("src/main.rs", "", ""));
        assert!(path_included("src/main.rs", "src/*, docs", ""));
        assert!(!path_included("tests/a.rs", "src/*", ""));
        assert!(path_included("src/main.rs", "*.rs", "target"));
        assert!(!path_included("target/x.rs", "*.rs", "target, *.md"));
        assert!(!path_included("README.md", "", "target, *.md"));
    }

    #[test]
    fn searches_files_skipping_binaries_and_stopping_at_the_cap() {
        let dir = std::env::temp_dir().join(format!("scry-search-{}", std::process::id()));
        std::fs::create_dir_all(dir.join("src")).unwrap();
        std::fs::write(dir.join("src/a.rs"), "let x = 1;\nlet y = x;\n").unwrap();
        std::fs::write(dir.join("b.txt"), "x marks").unwrap();
        std::fs::write(dir.join("c.bin"), b"x\0x").unwrap();
        let files = Some(vec!["b.txt".into(), "c.bin".into(), "gone.rs".into(), "src/a.rs".into()]);
        let result = search_files(&dir, files.clone(), &Query { word: true, ..q("x") }, "", "", 100).unwrap();
        assert_eq!(result.files.iter().map(|f| (f.path.as_str(), f.matches.len())).collect::<Vec<_>>(), [("b.txt", 1), ("src/a.rs", 2)]);
        assert!(!result.truncated);
        let capped = search_files(&dir, files.clone(), &q("x"), "", "", 2).unwrap();
        assert_eq!((capped.match_count(), capped.truncated), (2, true));
        let only_rs = search_files(&dir, files, &q("x"), "*.rs", "", 100).unwrap();
        assert_eq!(only_rs.files.len(), 1);

        let ranges: Vec<_> = only_rs.files[0].matches.iter().map(|m| m.range.clone()).collect();
        assert_eq!(replace_in_file(&dir.join("src/a.rs"), &q("x"), &ranges[..1], "z"), Ok(1));
        assert_eq!(std::fs::read_to_string(dir.join("src/a.rs")).unwrap(), "let z = 1;\nlet y = x;\n");
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn lists_git_files_without_ignored_ones() {
        let dir = std::env::temp_dir().join(format!("scry-search-git-{}", std::process::id()));
        std::fs::create_dir_all(dir.join("target")).unwrap();
        std::process::Command::new("git").args(["init", "--quiet"]).current_dir(&dir).status().unwrap();
        std::fs::write(dir.join(".gitignore"), "target/\n").unwrap();
        std::fs::write(dir.join("a.rs"), "").unwrap();
        std::fs::write(dir.join("target/out"), "").unwrap();
        assert_eq!(searchable_files(&dir), [".gitignore", "a.rs"]);
        std::fs::remove_dir_all(&dir).ok();
    }
}
