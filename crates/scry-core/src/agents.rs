//! ACP agents for the agent panel (spec 14.1): the built-ins found on this machine (on `PATH`,
//! else through `npx`), plus `[[agents]]` from config.toml. Runs where the agents will run (the
//! project's server).

use serde::{Deserialize, Serialize};

use crate::config::AgentConfig;
use crate::programs::find_program;

/// An agent ready to start: what to run and with what.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AgentSpec {
    pub name: String,
    /// The program, resolved to a path when found.
    pub command: String,
    pub args: Vec<String>,
    pub env: Vec<(String, String)>,
}

/// A built-in agent: its name, its own ACP program and arguments, and an `npx` package to fall
/// back to.
struct BuiltIn {
    name: &'static str,
    program: &'static str,
    args: &'static [&'static str],
    npx: Option<&'static str>,
}

const BUILT_INS: &[BuiltIn] = &[
    BuiltIn { name: "Claude", program: "claude-agent-acp", args: &[], npx: Some("@agentclientprotocol/claude-agent-acp") },
    BuiltIn { name: "Codex", program: "codex-acp", args: &[], npx: Some("@zed-industries/codex-acp") },
    BuiltIn { name: "OpenCode", program: "opencode", args: &["acp"], npx: None },
    BuiltIn { name: "Copilot", program: "copilot", args: &["--acp", "--stdio"], npx: None },
    BuiltIn { name: "pi", program: "pi-acp", args: &[], npx: Some("pi-acp") },
];

/// The agents available: built-ins found by `find` (a program name → its path), in their order,
/// then the configured ones; a configured agent named like a built-in takes its place.
pub fn resolve(configured: &[AgentConfig], find: impl Fn(&str) -> Option<String>) -> Vec<AgentSpec> {
    let npx = find("npx");
    let mut agents: Vec<AgentSpec> = BUILT_INS
        .iter()
        .filter_map(|b| {
            let args = |extra: &[&str]| extra.iter().map(|a| a.to_string()).collect::<Vec<_>>();
            if let Some(path) = find(b.program) {
                return Some(AgentSpec { name: b.name.into(), command: path, args: args(b.args), env: Vec::new() });
            }
            let (npx, package) = (npx.as_ref()?, b.npx?);
            Some(AgentSpec { name: b.name.into(), command: npx.clone(), args: args(&["-y", package]), env: Vec::new() })
        })
        .collect();
    for config in configured {
        let spec = AgentSpec {
            name: config.name.clone(),
            command: find(&config.command).unwrap_or_else(|| config.command.clone()),
            args: config.args.clone(),
            env: config.env.iter().map(|(k, v)| (k.clone(), v.clone())).collect(),
        };
        match agents.iter_mut().find(|a| a.name.eq_ignore_ascii_case(&config.name)) {
            Some(existing) => *existing = spec,
            None => agents.push(spec),
        }
    }
    agents
}

/// Where agents are looked for: Node managers' stable folders first (a shell's `PATH` can name
/// fnm's per-shell folder, gone once that shell closes, while the server lives on), then `PATH`.
fn agent_path() -> String {
    let home = std::env::var("HOME").unwrap_or_default();
    let stable = [".local/share/fnm/aliases/default/bin", "Library/Application Support/fnm/aliases/default/bin", ".volta/bin", ".bun/bin"];
    let mut dirs: Vec<String> = stable.iter().map(|d| format!("{home}/{d}")).filter(|d| std::path::Path::new(d).is_dir()).collect();
    dirs.push(std::env::var("PATH").unwrap_or_default());
    dirs.join(":")
}

/// The agents available on this machine.
pub fn resolve_here(configured: &[AgentConfig]) -> Vec<AgentSpec> {
    let path = agent_path();
    resolve(configured, |program| find_program(program, Some(&path)).map(|p| p.to_string_lossy().into_owned()))
}

/// The environment an agent runs with: the same search path widened to the usual install
/// folders (so `npx` finds `node` when Scry was started from Finder), then its own variables.
pub fn environment(spec: &AgentSpec) -> Vec<(String, String)> {
    let mut env = vec![("PATH".to_string(), crate::programs::search_path(Some(&agent_path())))];
    env.extend(spec.env.iter().cloned());
    env
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn built_ins_are_found_installed_or_through_npx_and_config_adds_or_replaces() {
        let installed = |names: &'static [&'static str]| move |p: &str| names.contains(&p).then(|| format!("/bin/{p}"));

        // Nothing installed: no agents.
        assert!(resolve(&[], installed(&[])).is_empty());

        // OpenCode installed, Node there: Claude, Codex and pi through npx, OpenCode itself.
        let agents = resolve(&[], installed(&["opencode", "npx"]));
        let names: Vec<&str> = agents.iter().map(|a| a.name.as_str()).collect();
        assert_eq!(names, ["Claude", "Codex", "OpenCode", "pi"]);
        assert_eq!(agents[0].command, "/bin/npx");
        assert_eq!(agents[0].args, ["-y", "@agentclientprotocol/claude-agent-acp"]);
        assert_eq!((agents[2].command.as_str(), agents[2].args.as_slice()), ("/bin/opencode", &["acp".to_string()][..]));

        // The adapter installed wins over npx; config replaces one by name and adds another.
        let configured = vec![
            AgentConfig { name: "codex".into(), command: "my-codex".into(), args: vec!["--x".into()], env: [("K".into(), "V".into())].into() },
            AgentConfig { name: "Gemini".into(), command: "gemini".into(), args: vec!["--experimental-acp".into()], env: Default::default() },
        ];
        let agents = resolve(&configured, installed(&["claude-agent-acp", "gemini"]));
        let names: Vec<&str> = agents.iter().map(|a| a.name.as_str()).collect();
        assert_eq!(names, ["Claude", "codex", "Gemini"]);
        assert_eq!(agents[0].command, "/bin/claude-agent-acp");
        assert_eq!((agents[1].command.as_str(), agents[1].env.as_slice()), ("my-codex", &[("K".to_string(), "V".to_string())][..]), "not found: kept as written");
        assert_eq!(agents[2].command, "/bin/gemini");
    }

    #[test]
    fn agents_parse_from_config() {
        let config: crate::Config = toml::from_str(
            "[[agents]]\nname = \"Gemini\"\ncommand = \"gemini\"\nargs = [\"--experimental-acp\"]\nenv = { A = \"1\" }\n\n[[agents]]\nname = \"x\"\ncommand = \"y\"\n",
        )
        .unwrap();
        assert_eq!(config.agents.len(), 2);
        assert_eq!(config.agents[0].env.get("A").map(String::as_str), Some("1"));
        assert!(config.agents[1].args.is_empty());
    }
}
