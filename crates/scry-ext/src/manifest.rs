//! `extension.toml` (spec 13.1).

use serde::Deserialize;

use crate::SurfaceKind;

/// The API version this host speaks: `wit/scry-ext.wit`'s package version, major.minor.
pub const API_VERSION: (u32, u32) = (0, 1);

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Manifest {
    pub id: String,
    pub name: String,
    pub version: String,
    #[serde(default)]
    pub description: Option<String>,
    /// The API version it was built against (`"0.1"`).
    pub api: String,
    /// The half that runs in the window: a component file next to the manifest.
    #[serde(default)]
    pub client: Option<String>,
    /// The half that runs on the server (spec 13.6, Planned).
    #[serde(default)]
    pub server: Option<String>,
    /// Where its `key` export gets keys.
    #[serde(default)]
    pub surfaces: Vec<String>,
    #[serde(default)]
    pub keybindings: Vec<KeyBinding>,
}

/// A key bound to a command in a key context while the extension is on (spec 13.4).
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct KeyBinding {
    pub context: String,
    pub key: String,
    pub command: String,
}

impl Manifest {
    pub fn parse(text: &str) -> anyhow::Result<Self> {
        let manifest: Self = toml::from_str(text)?;
        manifest.validate()?;
        Ok(manifest)
    }

    fn validate(&self) -> anyhow::Result<()> {
        let id_ok = !self.id.is_empty()
            && self.id.chars().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-')
            && !self.id.starts_with('-');
        anyhow::ensure!(id_ok, "id `{}`: use lowercase letters, digits and `-`", self.id);
        let (major, minor) = parse_version(&self.api).ok_or_else(|| anyhow::anyhow!("api `{}`: expected major.minor", self.api))?;
        let compatible = major == API_VERSION.0 && (major > 0 || minor == API_VERSION.1);
        anyhow::ensure!(
            compatible,
            "built for API {}, but Scry has {}.{}",
            self.api,
            API_VERSION.0,
            API_VERSION.1
        );
        for surface in &self.surfaces {
            anyhow::ensure!(SurfaceKind::from_name(surface).is_some(), "unknown surface `{surface}`");
        }
        Ok(())
    }

    /// The surfaces it takes keys in.
    pub fn surface_kinds(&self) -> impl Iterator<Item = SurfaceKind> + '_ {
        self.surfaces.iter().filter_map(|s| SurfaceKind::from_name(s))
    }

    /// The key-context identifier that is set while the extension is on: its bindings require it.
    pub fn context_flag(&self) -> String {
        context_flag(&self.id)
    }
}

/// `ext_<id>`, with `-` as `_` (key-context identifiers).
pub fn context_flag(id: &str) -> String {
    format!("ext_{}", id.replace('-', "_"))
}

/// `"1.2"` or `"1.2.3"` → (1, 2).
fn parse_version(text: &str) -> Option<(u32, u32)> {
    let mut parts = text.split('.');
    let major = parts.next()?.parse().ok()?;
    let minor = parts.next()?.parse().ok()?;
    match parts.next() {
        None => Some((major, minor)),
        Some(patch) => patch.parse::<u32>().ok().map(|_| (major, minor)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const VIM: &str = include_str!("../../../extensions/vim/extension.toml");

    #[test]
    fn the_vim_manifest_parses() {
        let manifest = Manifest::parse(VIM).unwrap();
        assert_eq!(manifest.id, "vim");
        assert_eq!(manifest.client.as_deref(), Some("vim.wasm"));
        assert_eq!(manifest.surface_kinds().collect::<Vec<_>>(), [SurfaceKind::FileEditor, SurfaceKind::DiffView]);
        assert!(manifest.keybindings.iter().any(|b| b.context == "FileList" && b.key == "j" && b.command == "list.next"));
        assert_eq!(manifest.context_flag(), "ext_vim");
    }

    #[test]
    fn incompatible_api_versions_are_refused() {
        let with_api = |api: &str| format!("id = \"x\"\nname = \"X\"\nversion = \"1.0.0\"\napi = \"{api}\"\n");
        assert!(Manifest::parse(&with_api("0.1")).is_ok());
        assert!(Manifest::parse(&with_api("0.1.4")).is_ok());
        // Before 1.0 a minor version is a breaking one.
        assert!(Manifest::parse(&with_api("0.2")).unwrap_err().to_string().contains("built for API 0.2"));
        assert!(Manifest::parse(&with_api("1.0")).is_err());
        assert!(Manifest::parse(&with_api("one")).is_err());
    }

    #[test]
    fn bad_ids_surfaces_and_keys_are_refused() {
        let base = "name = \"X\"\nversion = \"1.0.0\"\napi = \"0.1\"\n";
        assert!(Manifest::parse(&format!("id = \"My Ext\"\n{base}")).is_err());
        assert!(Manifest::parse(&format!("id = \"x\"\n{base}surfaces = [\"terminal\"]\n")).is_err());
        assert!(Manifest::parse(&format!("id = \"x\"\n{base}colour = \"red\"\n")).is_err(), "unknown keys");
    }
}
