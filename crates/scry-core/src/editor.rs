//! Open a file in the user's editor at a line (spec: "Open the selected file in your editor of
//! choice by click or keybind, at the current line").
//!
//! The `editor` setting is a preset name (`code`, `zed`, `nvim`, …) or a command template using
//! `{file}`, `{line}` and `{column}`. Templates are split like a shell command (quotes work) but
//! never run through a shell, so file names can't inject anything. With no setting, `$VISUAL` /
//! `$EDITOR` are used, then the first of VS Code, Cursor, Zed or Sublime that's installed, then
//! macOS `open`.
//!
//! Terminal editors (nvim, vim, hx, nano, …) are flagged with `terminal: true`; the app runs them
//! in its own terminal panel. [`Invocation::spawn`] falls back to a Terminal.app window for them.

use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

/// (preset, template, runs in a terminal)
const PRESETS: &[(&str, &str, bool)] = &[
    ("code", "code -g {file}:{line}:{column}", false),
    ("code-insiders", "code-insiders -g {file}:{line}:{column}", false),
    ("cursor", "cursor -g {file}:{line}:{column}", false),
    ("windsurf", "windsurf -g {file}:{line}:{column}", false),
    ("zed", "zed {file}:{line}:{column}", false),
    ("subl", "subl {file}:{line}:{column}", false),
    ("idea", "idea --line {line} {file}", false),
    ("fleet", "fleet --line {line} {file}", false),
    ("mate", "mate -l {line} {file}", false),
    ("nvim", "nvim +{line} {file}", true),
    ("vim", "vim +{line} {file}", true),
    ("vi", "vi +{line} {file}", true),
    ("hx", "hx {file}:{line}:{column}", true),
    ("helix", "hx {file}:{line}:{column}", true),
    ("nano", "nano +{line} {file}", true),
    ("micro", "micro {file}:{line}:{column}", true),
    ("emacs", "emacs +{line}:{column} {file}", false),
    ("open", "open {file}", false),
];

/// GUI editors tried, in order, when nothing is configured.
const AUTODETECT: &[&str] = &["code", "cursor", "zed", "subl"];

/// Where GUI apps' command-line tools usually live (apps launched from Finder get a bare PATH).
const EXTRA_PATHS: &[&str] = &[
    "/opt/homebrew/bin",
    "/usr/local/bin",
    "/usr/bin",
    "/bin",
    "/Applications/Visual Studio Code.app/Contents/Resources/app/bin",
    "/Applications/Cursor.app/Contents/Resources/app/bin",
    "/Applications/Zed.app/Contents/MacOS",
    "/Applications/Sublime Text.app/Contents/SharedSupport/bin",
];

/// A resolved editor setting.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Editor {
    pub template: String,
    pub terminal: bool,
}

/// A ready-to-run command.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Invocation {
    pub program: String,
    pub args: Vec<String>,
    pub terminal: bool,
}

impl Editor {
    /// Turns a setting into an editor: a preset name, a bare program, or a template.
    pub fn from_setting(setting: &str) -> Self {
        let setting = setting.trim();
        if let Some((_, template, terminal)) = PRESETS.iter().find(|(name, _, _)| *name == setting) {
            return Self { template: template.to_string(), terminal: *terminal };
        }
        // `$EDITOR` is often a bare program or a program plus flags: use the preset for its name.
        let program = shlex::split(setting).and_then(|words| words.into_iter().next()).unwrap_or_default();
        let name = Path::new(&program).file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
        let terminal = PRESETS.iter().any(|(preset, _, terminal)| *preset == name && *terminal);
        if !setting.contains("{file}") && setting == program {
            if let Some((_, template, terminal)) = PRESETS.iter().find(|(preset, _, _)| *preset == name) {
                // e.g. "/opt/homebrew/bin/nvim": keep the full path, use the preset's arguments.
                let args = template.split_once(' ').map(|(_, rest)| rest).unwrap_or("{file}");
                return Self { template: format!("{} {args}", quote(&program)), terminal: *terminal };
            }
        }
        Self { template: setting.to_string(), terminal }
    }

    /// The configured editor, else `$VISUAL` / `$EDITOR`, else the first installed GUI editor,
    /// else macOS `open`.
    pub fn resolve(setting: Option<&str>, env: impl Fn(&str) -> Option<String>) -> Self {
        if let Some(setting) = setting.filter(|s| !s.trim().is_empty()) {
            return Self::from_setting(setting);
        }
        for var in ["VISUAL", "EDITOR"] {
            if let Some(value) = env(var).filter(|v| !v.trim().is_empty()) {
                return Self::from_setting(&value);
            }
        }
        let path = env("PATH");
        AUTODETECT
            .iter()
            .find(|program| find_program(program, path.as_deref()).is_some())
            .map(|program| Self::from_setting(program))
            .unwrap_or_else(|| Self::from_setting("open"))
    }

    /// Fills in the template. A template without `{file}` gets the file appended.
    pub fn invocation(&self, file: &Path, line: usize, column: usize) -> Result<Invocation, String> {
        let mut words = shlex::split(&self.template).filter(|w| !w.is_empty())
            .ok_or_else(|| format!("can't parse editor command `{}`", self.template))?;
        let file = file.to_string_lossy();
        let has_file = words.iter().any(|w| w.contains("{file}"));
        for word in &mut words {
            *word = word
                .replace("{file}", &file)
                .replace("{line}", &line.to_string())
                .replace("{column}", &column.to_string());
        }
        if !has_file {
            words.push(file.into_owned());
        }
        let program = words.remove(0);
        Ok(Invocation { program, args: words, terminal: self.terminal })
    }
}

impl Invocation {
    /// Starts the editor without waiting for it. Terminal editors open in a new Terminal.app window
    /// (the app normally runs those in its own terminal panel instead).
    pub fn spawn(&self, working_dir: &Path) -> Result<(), String> {
        let path_var = std::env::var("PATH").ok();
        let program = find_program(&self.program, path_var.as_deref())
            .ok_or_else(|| format!("`{}` not found; install its command-line tool or set `editor` in {}", self.program, config_hint()))?;

        if self.terminal {
            return spawn_in_terminal(&program, &self.args, working_dir);
        }
        let mut child = Command::new(&program)
            .args(&self.args)
            .current_dir(working_dir)
            .env("PATH", search_path(path_var.as_deref()))
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .map_err(|e| format!("couldn't start `{}`: {e}", self.program))?;
        // Reap it in the background so it doesn't linger as a zombie.
        std::thread::spawn(move || child.wait());
        Ok(())
    }
}

/// Writes a `.command` script and opens it: macOS runs it in a new Terminal window.
fn spawn_in_terminal(program: &Path, args: &[String], working_dir: &Path) -> Result<(), String> {
    let mut line = vec![quote(&program.to_string_lossy())];
    line.extend(args.iter().map(|a| quote(a)));
    let script = format!("#!/bin/sh\ncd {}\nexec {}\n", quote(&working_dir.to_string_lossy()), line.join(" "));
    let unique = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_nanos()).unwrap_or(0);
    let path = std::env::temp_dir().join(format!("scry-open-{}-{unique}.command", std::process::id()));
    std::fs::write(&path, script).map_err(|e| format!("couldn't write {}: {e}", path.display()))?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o700)).map_err(|e| e.to_string())?;
    }
    Command::new("open").arg(&path).status().map_err(|e| format!("couldn't open Terminal: {e}"))?;
    Ok(())
}

fn quote(word: &str) -> String {
    shlex::try_quote(word).map(|q| q.into_owned()).unwrap_or_else(|_| word.to_string())
}

fn config_hint() -> String {
    crate::config::Config::path().map(|p| p.display().to_string()).unwrap_or_else(|| "config.toml".into())
}

fn search_path(path_var: Option<&str>) -> String {
    let mut dirs: Vec<String> = path_var.unwrap_or("").split(':').filter(|d| !d.is_empty()).map(str::to_string).collect();
    if let Some(home) = std::env::var_os("HOME") {
        dirs.push(PathBuf::from(home).join(".local/bin").to_string_lossy().into_owned());
    }
    dirs.extend(EXTRA_PATHS.iter().map(|d| d.to_string()));
    dirs.join(":")
}

/// Finds `program` (a name or a path) on `PATH` plus the usual app locations.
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

    fn invoke(setting: &str, file: &str, line: usize) -> Invocation {
        Editor::from_setting(setting).invocation(Path::new(file), line, 1).unwrap()
    }

    #[test]
    fn presets_fill_file_line_and_column() {
        let inv = invoke("code", "/repo/src/main.rs", 42);
        assert_eq!((inv.program.as_str(), inv.args.clone(), inv.terminal), ("code", vec!["-g".to_string(), "/repo/src/main.rs:42:1".to_string()], false));

        let inv = invoke("nvim", "/repo/a.rs", 7);
        assert_eq!((inv.program.as_str(), inv.args.clone(), inv.terminal), ("nvim", vec!["+7".to_string(), "/repo/a.rs".to_string()], true));

        assert_eq!(invoke("idea", "/r/x.kt", 3).args, ["--line", "3", "/r/x.kt"]);
    }

    #[test]
    fn file_names_with_spaces_stay_one_argument() {
        let inv = invoke("zed", "/repo/my file.rs", 1);
        assert_eq!(inv.args, ["/repo/my file.rs:1:1"]);
    }

    #[test]
    fn custom_templates_and_quoting() {
        let inv = invoke("\"/Applications/My Editor.app/bin/ed\" --goto {file}:{line}", "/r/a.rs", 5);
        assert_eq!(inv.program, "/Applications/My Editor.app/bin/ed");
        assert_eq!(inv.args, ["--goto", "/r/a.rs:5"]);
    }

    #[test]
    fn templates_without_a_file_placeholder_get_the_file_appended() {
        let inv = invoke("myeditor --new-window", "/r/a.rs", 5);
        assert_eq!((inv.program.as_str(), inv.args), ("myeditor", vec!["--new-window".to_string(), "/r/a.rs".to_string()]));
    }

    #[test]
    fn full_paths_to_known_editors_use_the_preset_arguments() {
        let editor = Editor::from_setting("/opt/homebrew/bin/nvim");
        assert!(editor.terminal);
        let inv = editor.invocation(Path::new("/r/a.rs"), 9, 1).unwrap();
        assert_eq!((inv.program.as_str(), inv.args), ("/opt/homebrew/bin/nvim", vec!["+9".to_string(), "/r/a.rs".to_string()]));
    }

    #[test]
    fn resolve_prefers_config_then_visual_then_editor() {
        let env = |var: &str| match var {
            "VISUAL" => Some("zed".to_string()),
            "EDITOR" => Some("vim".to_string()),
            _ => None,
        };
        assert_eq!(Editor::resolve(Some("subl"), env).template, "subl {file}:{line}:{column}");
        assert_eq!(Editor::resolve(None, env).template, "zed {file}:{line}:{column}");
        let only_editor = |var: &str| (var == "EDITOR").then(|| "vim".to_string());
        assert!(Editor::resolve(None, only_editor).terminal);
    }

    /// Runs a fake editor that records its arguments, like `code -g file:line` would receive them.
    #[test]
    fn spawns_the_editor_with_file_and_line() {
        let dir = std::env::temp_dir().join(format!("scry-editor-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let record = dir.join("args.txt");
        let script = dir.join("fake editor.sh");
        std::fs::write(&script, format!("#!/bin/sh\nprintf '%s\\n' \"$@\" > '{}'\n", record.display())).unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755)).unwrap();
        }

        let setting = format!("{} --goto {{file}}:{{line}}", quote(&script.to_string_lossy()));
        let file = dir.join("src dir/main.rs");
        Editor::from_setting(&setting).invocation(&file, 42, 1).unwrap().spawn(&dir).unwrap();

        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        while !record.exists() && std::time::Instant::now() < deadline {
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
        std::thread::sleep(std::time::Duration::from_millis(50));
        let args = std::fs::read_to_string(&record).expect("the editor wasn't started");
        assert_eq!(args, format!("--goto\n{}:42\n", file.display()));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn missing_editor_gives_a_helpful_error() {
        let inv = Editor::from_setting("no-such-editor-xyz {file}").invocation(Path::new("/r/a.rs"), 1, 1).unwrap();
        let error = inv.spawn(Path::new("/")).unwrap_err();
        assert!(error.contains("no-such-editor-xyz") && error.contains("not found"), "{error}");
    }

    #[test]
    fn finds_programs_by_path() {
        assert!(find_program("sh", Some("/bin")).is_some());
        assert!(find_program("/bin/sh", None).is_some());
        assert!(find_program("definitely-not-a-real-editor-xyz", Some("/bin")).is_none());
    }
}
