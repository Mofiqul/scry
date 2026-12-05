use std::ffi::OsString;
use std::fmt;
use std::path::Path;
use std::process::{Command, Stdio};

/// A failed git invocation, carrying git's own message where there is one.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GitError(pub String);

impl fmt::Display for GitError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for GitError {}

/// Runs `git <args>` in `dir` and returns stdout as text.
pub fn run(args: &[&str], dir: &Path) -> Result<String, GitError> {
    run_bytes(args, dir).map(|out| String::from_utf8_lossy(&out).into_owned())
}

/// Runs `git <args>` in `dir` and returns raw stdout (for file contents, which may be binary).
pub fn run_bytes(args: &[&str], dir: &Path) -> Result<Vec<u8>, GitError> {
    let output = Command::new("git")
        .args(args)
        .current_dir(dir)
        // Read-only refreshes must not take index.lock and race the user's own git commands.
        .env("GIT_OPTIONAL_LOCKS", "0")
        .env("PATH", search_path())
        .stdin(Stdio::null())
        .output()
        .map_err(|e| GitError(format!("could not run git: {e}")))?;

    if !output.status.success() {
        let message = String::from_utf8_lossy(&output.stderr).trim().to_string();
        return Err(GitError(if message.is_empty() {
            format!("git {} failed ({})", args.join(" "), output.status)
        } else {
            message
        }));
    }
    Ok(output.stdout)
}

/// Apps launched from Finder get a minimal PATH; append the usual places git lives.
fn search_path() -> OsString {
    let mut path = std::env::var_os("PATH").unwrap_or_default();
    for extra in ["/opt/homebrew/bin", "/usr/local/bin", "/usr/bin", "/bin"] {
        if !path.is_empty() {
            path.push(":");
        }
        path.push(extra);
    }
    path
}
