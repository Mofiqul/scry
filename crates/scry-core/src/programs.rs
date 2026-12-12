//! Finding command-line programs (Generate Commit Message's AI command, spec 6.5). Apps launched
//! from Finder get a bare PATH, so the usual install folders are searched too.

use std::path::{Path, PathBuf};

/// Searched after `PATH`.
const EXTRA_PATHS: &[&str] = &["/opt/homebrew/bin", "/usr/local/bin", "/usr/bin", "/bin"];

/// `PATH` plus the usual install folders: what programs Scry starts get, so `npx` finds `node`.
pub fn search_path(path_var: Option<&str>) -> String {
    let mut dirs: Vec<String> = path_var.unwrap_or("").split(':').filter(|d| !d.is_empty()).map(str::to_string).collect();
    if let Some(home) = std::env::var_os("HOME") {
        dirs.push(PathBuf::from(home).join(".local/bin").to_string_lossy().into_owned());
    }
    dirs.extend(EXTRA_PATHS.iter().map(|d| d.to_string()));
    dirs.join(":")
}

/// Finds `program` (a name or a path) on `PATH` plus the usual install folders.
pub fn find_program(program: &str, path_var: Option<&str>) -> Option<PathBuf> {
    if program.contains('/') {
        let path = PathBuf::from(program);
        return is_executable(&path).then_some(path);
    }
    search_path(path_var)
        .split(':')
        .map(|dir| Path::new(dir).join(program))
        .find(|candidate| is_executable(candidate))
}

fn is_executable(path: &Path) -> bool {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        path.metadata().map(|m| m.is_file() && m.permissions().mode() & 0o111 != 0).unwrap_or(false)
    }
    #[cfg(not(unix))]
    {
        path.is_file()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_programs_by_path() {
        assert!(find_program("sh", Some("/bin")).is_some());
        assert!(find_program("/bin/sh", None).is_some());
        assert!(find_program("definitely-not-a-real-program-xyz", Some("/bin")).is_none());
    }
}
