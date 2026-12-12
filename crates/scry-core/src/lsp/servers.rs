//! Which language server runs for a language, and where it's found (spec 11.1):
//! `config.toml` first, then PATH (only binaries that actually run, so a rustup proxy without
//! the component is skipped), then the native servers bundled inside installed VS Code / Cursor
//! extensions. Nothing is downloaded.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::Mutex;
use std::time::{Duration, Instant};

use crate::config::LspServerConfig;

/// A server to start.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct ServerSpec {
    /// Shown in the status bar (`rust-analyzer`).
    pub name: String,
    pub command: PathBuf,
    pub args: Vec<String>,
}

impl ServerSpec {
    /// One server process per distinct command (TypeScript, TSX and JavaScript share one).
    pub fn key(&self) -> String {
        format!("{} {}", self.command.display(), self.args.join(" "))
    }
}

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum Resolution {
    Found(ServerSpec),
    /// `enabled = false` in the config.
    Disabled,
    /// Why there's no server (shown in the status bar), or `None` for languages without one.
    NotFound(Option<String>),
}

/// Default servers per language (the names `highlight::language_name` gives), in preference order.
fn defaults(language: &str) -> &'static [(&'static str, &'static [&'static str])] {
    match language {
        "rust" => &[("rust-analyzer", &[])],
        "typescript" | "tsx" | "javascript" => &[("typescript-language-server", &["--stdio"])],
        "python" => &[("pyright-langserver", &["--stdio"]), ("pylsp", &[])],
        "go" => &[("gopls", &[])],
        "c" => &[("clangd", &[])],
        _ => &[],
    }
}

/// Servers bundled inside editor extensions: (server, extension folder prefix, path inside it).
const BUNDLED: &[(&str, &str, &str)] = &[("rust-analyzer", "rust-lang.rust-analyzer-", "server/rust-analyzer")];

/// LSP's `languageId` for a file.
pub fn language_id(language: &str, path: &str) -> &'static str {
    match language {
        "rust" => "rust",
        "typescript" => "typescript",
        "tsx" => "typescriptreact",
        "javascript" if path.ends_with(".jsx") => "javascriptreact",
        "javascript" => "javascript",
        "python" => "python",
        "go" => "go",
        "c" => "c",
        "json" => "json",
        "toml" => "toml",
        "yaml" => "yaml",
        "bash" => "shellscript",
        "css" => "css",
        "html" => "html",
        "markdown" => "markdown",
        _ => "plaintext",
    }
}

/// Where to look, and how to tell whether a binary works (tests swap these).
pub struct Locator {
    pub path_dirs: Vec<PathBuf>,
    pub extension_dirs: Vec<PathBuf>,
    /// Whether a binary works, given the arguments that print its version.
    pub runs: fn(&Path, &[&str]) -> bool,
}

/// How to ask a server for its version (to tell a working binary from a broken proxy). `None`:
/// it has no such flag, so being executable has to do.
fn version_args(server: &str) -> Option<&'static [&'static str]> {
    match server {
        "gopls" => Some(&["version"]),
        "pyright-langserver" => None,
        _ => Some(&["--version"]),
    }
}

impl Locator {
    fn works(&self, server: &str, path: &Path) -> bool {
        match version_args(server) {
            Some(args) => (self.runs)(path, args),
            None => true,
        }
    }
}

impl Locator {
    /// PATH plus the usual install folders (an app opened from Finder gets a minimal PATH), and
    /// the extension folders of VS Code, VS Code Insiders and Cursor.
    pub fn system() -> Self {
        let home = std::env::var_os("HOME").map(PathBuf::from).unwrap_or_default();
        let mut path_dirs: Vec<PathBuf> = std::env::var_os("PATH").map(|p| std::env::split_paths(&p).collect()).unwrap_or_default();
        for extra in ["/opt/homebrew/bin", "/usr/local/bin", "/usr/bin", "/bin"] {
            path_dirs.push(PathBuf::from(extra));
        }
        for extra in [".cargo/bin", "go/bin", ".local/bin", ".npm-global/bin", ".bun/bin"] {
            path_dirs.push(home.join(extra));
        }
        let mut seen = std::collections::HashSet::new();
        path_dirs.retain(|d| seen.insert(d.clone()));
        let extension_dirs = [".vscode/extensions", ".vscode-insiders/extensions", ".cursor/extensions"].iter().map(|d| home.join(d)).collect();
        Self { path_dirs, extension_dirs, runs: runs_cached }
    }

    fn on_path(&self, program: &str) -> Vec<PathBuf> {
        self.path_dirs.iter().map(|d| d.join(program)).filter(|p| is_executable(p)).collect()
    }

    /// The newest bundled copy of `server`, if it runs.
    fn bundled(&self, server: &str) -> Option<PathBuf> {
        let (_, prefix, inner) = BUNDLED.iter().find(|(name, _, _)| *name == server)?;
        let mut found: Vec<(Vec<u64>, PathBuf)> = self
            .extension_dirs
            .iter()
            .filter_map(|dir| std::fs::read_dir(dir).ok())
            .flatten()
            .flatten()
            .filter_map(|entry| {
                let name = entry.file_name().to_string_lossy().into_owned();
                let version = name.strip_prefix(prefix)?;
                let path = entry.path().join(inner);
                is_executable(&path).then(|| (version_numbers(version), path))
            })
            .collect();
        found.sort_by(|a, b| b.0.cmp(&a.0));
        found.into_iter().map(|(_, path)| path).find(|path| self.works(server, path))
    }
}

/// `0.3.3138-darwin-arm64` → `[0, 3, 3138]`, for "newest first".
fn version_numbers(version: &str) -> Vec<u64> {
    version.split('-').next().unwrap_or("").split('.').filter_map(|n| n.parse().ok()).collect()
}

fn is_executable(path: &Path) -> bool {
    use std::os::unix::fs::PermissionsExt;
    path.metadata().map(|m| m.is_file() && m.permissions().mode() & 0o111 != 0).unwrap_or(false)
}

/// Whether `path <args>` (its version flag) succeeds within a few seconds.
pub fn runs(path: &Path, args: &[&str]) -> bool {
    let Ok(mut child) = Command::new(path).args(args).stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null()).spawn() else {
        return false;
    };
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        match child.try_wait() {
            Ok(Some(status)) => return status.success(),
            Ok(None) if Instant::now() < deadline => std::thread::sleep(Duration::from_millis(20)),
            _ => {
                let _ = child.kill();
                return false;
            }
        }
    }
}

/// [`runs`], remembered for the life of the app.
fn runs_cached(path: &Path, args: &[&str]) -> bool {
    static CACHE: Mutex<Option<HashMap<PathBuf, bool>>> = Mutex::new(None);
    if let Some(known) = CACHE.lock().unwrap().get_or_insert_with(HashMap::new).get(path) {
        return *known;
    }
    let ok = runs(path, args);
    CACHE.lock().unwrap().get_or_insert_with(HashMap::new).insert(path.to_path_buf(), ok);
    ok
}

/// The server for `language`. Config for `tsx` / `javascript` falls back to `[lsp.typescript]`.
pub fn resolve(language: &str, config: &HashMap<String, LspServerConfig>, locator: &Locator) -> Resolution {
    let configured = config.get(language).or_else(|| match language {
        "tsx" | "javascript" => config.get("typescript"),
        _ => None,
    });
    if let Some(settings) = configured {
        if !settings.enabled {
            return Resolution::Disabled;
        }
        if let Some(command) = &settings.command {
            return from_config(command, &settings.args, locator);
        }
    }
    let defaults = defaults(language);
    if defaults.is_empty() {
        return Resolution::NotFound(None);
    }
    for (program, args) in defaults {
        if let Some(path) = locator.on_path(program).into_iter().find(|p| locator.works(program, p)) {
            return Resolution::Found(spec(program, path, args.iter().map(|a| a.to_string()).collect()));
        }
    }
    for (program, args) in defaults {
        if let Some(path) = locator.bundled(program) {
            return Resolution::Found(spec(program, path, args.iter().map(|a| a.to_string()).collect()));
        }
    }
    Resolution::NotFound(Some(format!("{} not found", defaults[0].0)))
}

fn spec(name: &str, command: PathBuf, args: Vec<String>) -> ServerSpec {
    ServerSpec { name: name.to_string(), command, args }
}

/// A configured command: a path, a name on PATH, or a whole command line (when `args` is empty).
fn from_config(command: &str, args: &[String], locator: &Locator) -> Resolution {
    let mut words = if args.is_empty() { shlex::split(command).unwrap_or_else(|| vec![command.to_string()]) } else { vec![command.to_string()] };
    if words.is_empty() {
        return Resolution::NotFound(Some("empty server command".into()));
    }
    let program = words.remove(0);
    let args: Vec<String> = if args.is_empty() { words } else { args.to_vec() };
    let expanded = match program.strip_prefix("~/") {
        Some(rest) => std::env::var_os("HOME").map(|h| PathBuf::from(h).join(rest)).unwrap_or_else(|| PathBuf::from(&program)),
        None => PathBuf::from(&program),
    };
    let path = if program.contains('/') { is_executable(&expanded).then_some(expanded) } else { locator.on_path(&program).into_iter().next() };
    let name = Path::new(&program).file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or(program.clone());
    match path {
        Some(path) => Resolution::Found(spec(&name, path, args)),
        None => Resolution::NotFound(Some(format!("{program} not found"))),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::repository::tests::TempDir;
    use std::os::unix::fs::PermissionsExt;

    fn script(path: &Path, exit: i32) {
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, format!("#!/bin/sh\nexit {exit}\n")).unwrap();
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o755)).unwrap();
    }

    fn locator(dir: &TempDir) -> Locator {
        Locator { path_dirs: vec![dir.0.join("bin"), dir.0.join("bin2")], extension_dirs: vec![dir.0.join("ext")], runs }
    }

    #[test]
    fn path_servers_must_run_and_bundles_are_the_fallback() {
        let dir = TempDir::new("scry-servers");
        let none = HashMap::new();
        assert_eq!(resolve("rust", &none, &locator(&dir)), Resolution::NotFound(Some("rust-analyzer not found".into())));
        assert_eq!(resolve("toml", &none, &locator(&dir)), Resolution::NotFound(None), "no default server");

        // A broken proxy on PATH is skipped; the newest bundled copy is used.
        script(&dir.0.join("bin/rust-analyzer"), 1);
        script(&dir.0.join("ext/rust-lang.rust-analyzer-0.3.900-darwin-arm64/server/rust-analyzer"), 0);
        script(&dir.0.join("ext/rust-lang.rust-analyzer-0.3.3138-darwin-arm64/server/rust-analyzer"), 0);
        let Resolution::Found(server) = resolve("rust", &none, &locator(&dir)) else { panic!("expected a server") };
        assert!(server.command.ends_with("rust-lang.rust-analyzer-0.3.3138-darwin-arm64/server/rust-analyzer"), "{server:?}");

        // A working one later on PATH wins over bundles.
        script(&dir.0.join("bin2/rust-analyzer"), 0);
        let Resolution::Found(server) = resolve("rust", &none, &locator(&dir)) else { panic!() };
        assert_eq!(server.command, dir.0.join("bin2/rust-analyzer"));

        // Python falls back to pylsp.
        script(&dir.0.join("bin/pylsp"), 0);
        let Resolution::Found(server) = resolve("python", &none, &locator(&dir)) else { panic!() };
        assert_eq!(server.name, "pylsp");
    }

    /// What this machine resolves (run with `--ignored --nocapture`).
    #[test]
    #[ignore]
    fn print_system_servers() {
        for language in ["rust", "typescript", "python", "go", "c"] {
            println!("{language}: {:?}", resolve(language, &HashMap::new(), &Locator::system()));
        }
    }

    #[test]
    fn config_overrides_and_disables() {
        let dir = TempDir::new("scry-servers");
        script(&dir.0.join("bin/my-ls"), 1); // configured commands aren't second-guessed
        let config: HashMap<String, LspServerConfig> = [
            ("typescript".to_string(), LspServerConfig { command: Some("my-ls --stdio --verbose".into()), args: vec![], enabled: true }),
            ("go".to_string(), LspServerConfig { enabled: false, ..Default::default() }),
        ]
        .into();
        let Resolution::Found(server) = resolve("tsx", &config, &locator(&dir)) else { panic!() };
        assert_eq!((server.name.as_str(), server.args.clone()), ("my-ls", vec!["--stdio".to_string(), "--verbose".to_string()]));
        assert_eq!(resolve("go", &config, &locator(&dir)), Resolution::Disabled);
        assert_eq!(language_id("javascript", "a.jsx"), "javascriptreact");
        assert_eq!(language_id("tsx", "a.tsx"), "typescriptreact");
    }
}
