//! The Source Control filter field: plain text matches anywhere in the path (case-insensitive);
//! a query with `*` or `?` is a glob, matched against the file name, or against the whole path
//! when the glob contains `/` (spec: "Filter (e.g. text, *.rs)").

/// Whether `path` (repo-relative, `/`-separated) matches the filter `query`.
/// An empty query matches everything. Several space-separated terms must all match.
pub fn matches(path: &str, query: &str) -> bool {
    query.split_whitespace().all(|term| matches_term(path, term))
}

fn matches_term(path: &str, term: &str) -> bool {
    let path_lower = path.to_lowercase();
    let term_lower = term.to_lowercase();
    if term_lower.contains(['*', '?']) {
        let target = if term_lower.contains('/') {
            path_lower.as_str()
        } else {
            path_lower.rsplit('/').next().unwrap_or(&path_lower)
        };
        glob(term_lower.as_bytes(), target.as_bytes())
    } else {
        path_lower.contains(&term_lower)
    }
}

/// `*` matches any run of characters (including `/`), `?` matches exactly one.
fn glob(pattern: &[u8], text: &[u8]) -> bool {
    // Iterative matcher with single-star backtracking: linear for typical patterns.
    let (mut p, mut t) = (0, 0);
    let (mut star, mut star_t) = (None, 0);
    while t < text.len() {
        if p < pattern.len() && (pattern[p] == b'?' || pattern[p] == text[t]) {
            p += 1;
            t += 1;
        } else if p < pattern.len() && pattern[p] == b'*' {
            star = Some(p);
            star_t = t;
            p += 1;
        } else if let Some(s) = star {
            p = s + 1;
            star_t += 1;
            t = star_t;
        } else {
            return false;
        }
    }
    pattern[p..].iter().all(|&c| c == b'*')
}

#[cfg(test)]
mod tests {
    use super::matches;

    #[test]
    fn empty_query_matches_everything() {
        assert!(matches("src/main.rs", ""));
        assert!(matches("src/main.rs", "   "));
    }

    #[test]
    fn text_matches_anywhere_ignoring_case() {
        assert!(matches("src/Components/Button.tsx", "button"));
        assert!(matches("src/Components/Button.tsx", "comp"));
        assert!(!matches("src/main.rs", "lib"));
    }

    #[test]
    fn globs_match_the_file_name() {
        assert!(matches("src/deep/main.rs", "*.rs"));
        assert!(!matches("src/deep/main.rs", "*.ts"));
        assert!(matches("README.md", "read*"));
        assert!(matches("a/b.rs", "?.rs"));
        assert!(!matches("a/bb.rs", "?.rs"));
        assert!(!matches("src/main.rs", "src*"), "no slash: only the file name is matched");
    }

    #[test]
    fn globs_with_a_slash_match_the_whole_path() {
        assert!(matches("src/ui/main.rs", "src/*.rs"));
        assert!(!matches("tests/main.rs", "src/*"));
    }

    #[test]
    fn all_terms_must_match() {
        assert!(matches("src/ui/button.rs", "ui *.rs"));
        assert!(!matches("src/core/lib.rs", "ui *.rs"));
    }
}
