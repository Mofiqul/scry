use std::collections::HashSet;
use std::ffi::OsString;
use std::fmt;
use std::io::Write;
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
        // No terminal to answer credential prompts: fail instead of hanging (e.g. `git push`).
        .env("GIT_TERMINAL_PROMPT", "0")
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

/// Which of `paths` (repo-relative) git ignores, via `git check-ignore --stdin`.
/// Tracked files are never reported as ignored, matching what `git status` shows.
pub fn check_ignore(paths: &[String], dir: &Path) -> Result<HashSet<String>, GitError> {
    if paths.is_empty() {
        return Ok(HashSet::new());
    }
    let mut child = Command::new("git")
        .args(["check-ignore", "-z", "--stdin"])
        .current_dir(dir)
        .env("GIT_OPTIONAL_LOCKS", "0")
        .env("PATH", search_path())
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| GitError(format!("could not run git: {e}")))?;

    // Feed stdin from a thread so a large batch can't deadlock against git's stdout.
    let mut stdin = child.stdin.take().expect("stdin is piped");
    let input: Vec<u8> = paths.iter().flat_map(|p| p.bytes().chain([0])).collect();
    let writer = std::thread::spawn(move || stdin.write_all(&input));
    let output = child.wait_with_output().map_err(|e| GitError(format!("git check-ignore failed: {e}")))?;
    let _ = writer.join();

    // Exit 0: some paths ignored; 1: none ignored; anything else is an error.
    match output.status.code() {
        Some(0) | Some(1) => Ok(String::from_utf8_lossy(&output.stdout)
            .split('\0')
            .filter(|p| !p.is_empty())
            .map(str::to_string)
            .collect()),
        _ => Err(GitError(String::from_utf8_lossy(&output.stderr).trim().to_string())),
    }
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
