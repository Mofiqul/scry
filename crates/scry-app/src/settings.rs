//! The loaded `config.toml`, kept as a GPUI global (spec: Config).

use gpui::Global;
use scry_core::Config;

pub struct Settings {
    pub config: Config,
    /// Why the config file couldn't be used (the defaults are in effect).
    pub error: Option<String>,
}

impl Global for Settings {}

impl Settings {
    pub fn load() -> Self {
        let (config, error) = Config::load();
        Self { config, error }
    }
}
