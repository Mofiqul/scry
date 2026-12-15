//! The extensions compiled into the app (spec 13.1), built by `build.rs`.

/// A built-in extension: its manifest and its client component.
pub struct Builtin {
    pub manifest: &'static str,
    pub client: &'static [u8],
}

pub const BUILTINS: &[Builtin] = &[Builtin {
    manifest: include_str!("../../../extensions/vim/extension.toml"),
    client: include_bytes!(concat!(env!("OUT_DIR"), "/vim.wasm")),
}];
