//! Coding agents running in terminals (spec 12.7): which program is one, where it writes its plan
//! files, and how a file is mentioned to it.

use std::path::Path;

/// A coding agent a terminal runs.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Agent {
    Claude,
    Codex,
    Gemini,
    Copilot,
    Cursor,
    OpenCode,
}

impl Agent {
    /// The folder it writes plan files to (`~` for the home of the machine it runs on).
    pub fn plan_dir(self) -> Option<&'static str> {
        match self {
            Agent::Claude => Some("~/.claude/plans"),
            _ => None,
        }
    }
}

/// The agent a foreground process is, by its name (as `scry_core::pty::name_of` gives it, the
/// names its icon is chosen by, 12.2).
pub fn agent_of(process: &str) -> Option<Agent> {
    let name = process.rsplit('/').next().unwrap_or(process).trim_start_matches('-').to_ascii_lowercase();
    Some(match name.as_str() {
        "claude" => Agent::Claude,
        "codex" => Agent::Codex,
        "gemini" | "gemini-cli" => Agent::Gemini,
        "copilot" | "gh-copilot" => Agent::Copilot,
        "cursor-agent" => Agent::Cursor,
        "opencode" => Agent::OpenCode,
        _ => return None,
    })
}

/// How a file is mentioned to an agent: `@src/main.rs#L10-20 ` for lines 10–20 (`#L10` for one),
/// `@src/main.rs ` for the whole file; relative to the agent's folder when it's under it, else
/// absolute. A path with spaces is quoted.
pub fn mention(file: &Path, cwd: Option<&Path>, lines: Option<(usize, usize)>) -> String {
    let path = cwd
        .and_then(|cwd| file.strip_prefix(cwd).ok())
        .filter(|rel| !rel.as_os_str().is_empty())
        .unwrap_or(file)
        .to_string_lossy()
        .into_owned();
    let range = match lines {
        Some((a, b)) if a == b => format!("#L{a}"),
        Some((a, b)) => format!("#L{}-{}", a.min(b), a.max(b)),
        None => String::new(),
    };
    if path.contains(' ') {
        format!("@\"{path}{range}\" ")
    } else {
        format!("@{path}{range} ")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn agents_are_known_by_their_process() {
        assert_eq!(agent_of("claude"), Some(Agent::Claude));
        assert_eq!(agent_of("/opt/homebrew/bin/codex"), Some(Agent::Codex));
        assert_eq!(agent_of("gemini-cli"), Some(Agent::Gemini));
        assert_eq!(agent_of("zsh"), None);
        assert_eq!(agent_of("-zsh"), None);
        assert_eq!(Agent::Claude.plan_dir(), Some("~/.claude/plans"));
        assert_eq!(Agent::Codex.plan_dir(), None);
    }

    #[test]
    fn files_are_mentioned_from_the_agents_folder() {
        let file = Path::new("/p/src/main.rs");
        assert_eq!(mention(file, Some(Path::new("/p")), Some((10, 20))), "@src/main.rs#L10-20 ");
        assert_eq!(mention(file, Some(Path::new("/p")), Some((7, 7))), "@src/main.rs#L7 ");
        assert_eq!(mention(file, Some(Path::new("/p/src")), None), "@main.rs ");
        assert_eq!(mention(file, Some(Path::new("/q")), None), "@/p/src/main.rs ", "outside its folder: absolute");
        assert_eq!(mention(file, None, Some((3, 1))), "@/p/src/main.rs#L1-3 ");
        assert_eq!(mention(Path::new("/p/my notes.md"), Some(Path::new("/p")), None), "@\"my notes.md\" ");
    }
}
