//! Builds the built-in extensions (spec 13.1) for `wasm32-wasip2` and puts their components in
//! `OUT_DIR`, for `builtin.rs` to compile into the app.

use std::path::PathBuf;
use std::process::Command;

/// (package, component file in OUT_DIR)
const BUILTINS: &[(&str, &str)] = &[("scry-vim", "vim.wasm")];

fn main() {
    let manifest_dir = PathBuf::from(std::env::var("CARGO_MANIFEST_DIR").unwrap());
    let root = manifest_dir.join("../..").canonicalize().unwrap();
    let out_dir = PathBuf::from(std::env::var("OUT_DIR").unwrap());
    for path in ["extensions", "wit", "crates/scry-ext-api/src", "crates/scry-ext-api/Cargo.toml"] {
        println!("cargo:rerun-if-changed={}", root.join(path).display());
    }
    // Its own target folder: the outer build holds a lock on `target/`'s profile folders.
    let target_dir = root.join("target/ext");
    let cargo = std::env::var("CARGO").unwrap_or_else(|_| "cargo".into());
    for (package, file) in BUILTINS {
        let status = Command::new(&cargo)
            .current_dir(&root)
            .args(["build", "--release", "--target", "wasm32-wasip2", "-p", package, "--target-dir"])
            .arg(&target_dir)
            // The outer build's flags are for the host, not for wasm.
            .env_remove("CARGO_ENCODED_RUSTFLAGS")
            .env_remove("RUSTFLAGS")
            .env_remove("CARGO_BUILD_TARGET")
            .env_remove("RUSTC_WORKSPACE_WRAPPER")
            .status()
            .expect("run cargo");
        if !status.success() {
            panic!("building the built-in extension {package} failed (is the wasm32-wasip2 target installed? `rustup target add wasm32-wasip2`)");
        }
        let built = target_dir.join("wasm32-wasip2/release").join(format!("{}.wasm", package.replace('-', "_")));
        std::fs::copy(&built, out_dir.join(file)).unwrap_or_else(|e| panic!("{}: {e}", built.display()));
    }
}
