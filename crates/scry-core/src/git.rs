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

/// Runs `git <args>` in `dir` and returns stdout.
pub fn run(args: &[&str], dir: &Path) -> Result<String, GitError> {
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
    Ok(String::from_utf8_lossy(&output.stdout).into_owned())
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
