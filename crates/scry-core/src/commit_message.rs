//! Generate Commit Message (spec: Source Control, VS Code's ✨): the changes to describe and the
//! AI command that describes them.

use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use crate::git;

/// At most this much diff is sent.
pub const MAX_DIFF_BYTES: usize = 200 * 1024;

const INSTRUCTIONS: &str = "Write a one-line git commit message for the changes below: a summary in \
the imperative mood, at most 72 characters. Reply with only that line: no body, no code fences, no \
quotes, no preamble.\n\n";

/// The changes to describe: the staged diff, or, with nothing staged, every change (untracked
/// files listed by name). Capped at `MAX_DIFF_BYTES`. `None`: nothing to describe.
pub fn changes(root: &Path) -> Option<String> {
    let staged = git::run(&["diff", "--cached", "--no-color", "--no-ext-diff"], root).unwrap_or_default();
    let mut text = if !staged.trim().is_empty() {
        staged
    } else {
        let has_head = git::run(&["rev-parse", "--verify", "--quiet", "HEAD"], root).is_ok();
        let mut all = if has_head {
            git::run(&["diff", "HEAD", "--no-color", "--no-ext-diff"], root).unwrap_or_default()
        } else {
            git::run(&["diff", "--no-color", "--no-ext-diff"], root).unwrap_or_default()
        };
        let untracked = git::run(&["ls-files", "--others", "--exclude-standard"], root).unwrap_or_default();
        if !untracked.trim().is_empty() {
            all.push_str("\nNew (untracked) files:\n");
            all.push_str(&untracked);
        }
        all
    };
    if text.trim().is_empty() {
        return None;
    }
    if text.len() > MAX_DIFF_BYTES {
        let mut cut = MAX_DIFF_BYTES;
        while !text.is_char_boundary(cut) {
            cut -= 1;
        }
        text.truncate(cut);
        text.push_str("\n[diff truncated]\n");
    }
    Some(text)
}

/// The command: `commit_message_command` from the config, else `claude -p` when `claude` is on
/// PATH. `None`: no command.
pub fn command(setting: Option<&str>, path_var: Option<&str>) -> Option<(PathBuf, Vec<String>)> {
    let words = match setting {
        Some(setting) => shlex::split(setting)?,
        None => vec!["claude".into(), "-p".into()],
    };
    let (program, args) = words.split_first()?;
    let program = crate::editor::find_program(program, path_var)?;
    Some((program, args.to_vec()))
}

/// Runs the command with the instructions and changes on stdin; returns the message it printed.
pub fn generate(root: &Path, program: &Path, args: &[String], changes: &str) -> Result<String, String> {
    let mut child = Command::new(program)
        .args(args)
        .current_dir(root)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| format!("couldn't run {}: {e}", program.display()))?;
    let input = format!("{INSTRUCTIONS}{changes}");
    let mut stdin = child.stdin.take().ok_or("no stdin")?;
    // Written on its own thread so a command that prints before reading can't deadlock.
    let writer = std::thread::spawn(move || stdin.write_all(input.as_bytes()));
    let output = child.wait_with_output().map_err(|e| e.to_string())?;
    let _ = writer.join();
    if !output.status.success() {
        let error = String::from_utf8_lossy(&output.stderr).trim().to_string();
        return Err(if error.is_empty() { format!("{} failed ({})", program.display(), output.status) } else { error });
    }
    // The commit field is one line: the first non-empty line of the reply.
    let reply = clean(&String::from_utf8_lossy(&output.stdout));
    let message = reply.lines().map(str::trim).find(|l| !l.is_empty()).unwrap_or("").to_string();
    if message.is_empty() { Err("the command printed no message".into()) } else { Ok(message) }
}

/// Trims the reply and drops a code fence around it.
fn clean(reply: &str) -> String {
    let reply = reply.trim();
    let reply = reply.strip_prefix("```").map(|r| r.split_once('\n').map_or("", |(_, rest)| rest)).unwrap_or(reply);
    reply.strip_suffix("```").unwrap_or(reply).trim().to_string()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::repository::tests::temp_repo;

    #[test]
    fn staged_changes_first_then_everything() {
        let temp = temp_repo();
        let dir = &temp.0;
        assert_eq!(changes(dir), None, "nothing to describe");
        std::fs::write(dir.join("new.txt"), "hello\n").unwrap();
        let all = changes(dir).unwrap();
        assert!(all.contains("New (untracked) files:\nnew.txt"), "{all}");
        git::run(&["add", "new.txt"], dir).unwrap();
        std::fs::write(dir.join("other.txt"), "x\n").unwrap();
        let staged = changes(dir).unwrap();
        assert!(staged.contains("+hello") && !staged.contains("other.txt"), "only what's staged: {staged}");
    }

    #[test]
    fn runs_the_command_with_the_changes_on_stdin() {
        let temp = temp_repo();
        // Reads some input, then replies in a code fence (which is dropped).
        let (program, args) = command(Some(r#"sh -c "head -c 5 >/dev/null; printf '%s\n' '```' 'Add greeting' '```'""#), None).unwrap();
        assert_eq!(generate(&temp.0, &program, &args, "diff").unwrap(), "Add greeting");
        let (program, args) = command(Some("sh -c 'echo nope >&2; exit 3'"), None).unwrap();
        assert_eq!(generate(&temp.0, &program, &args, "diff"), Err("nope".into()));
        assert!(command(Some("definitely-not-a-program-xyz"), None).is_none());
    }
}
