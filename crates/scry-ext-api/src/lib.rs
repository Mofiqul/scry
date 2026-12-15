//! Scry's extension API for extensions written in Rust (spec Article 13).
//!
//! An extension implements [`Guest`] and exports it with [`export_extension!`], then builds for
//! `wasm32-wasip2`:
//!
//! ```ignore
//! struct Hello;
//! impl scry_ext_api::Guest for Hello { /* … */ }
//! scry_ext_api::export_extension!(Hello);
//! ```
//!
//! Imports: [`surface`] (the surface the current call is about), [`host`] (clipboard, status bar,
//! commands, config). The API is `wit/scry-ext.wit`.

/// The generated bindings (`wit_bindgen`), re-exported below.
#[doc(hidden)]
#[allow(clippy::too_many_arguments)]
pub mod bindings {
    wit_bindgen::generate!({
        path: "../../wit",
        world: "client",
        pub_export_macro: true,
        export_macro_name: "export_extension",
        default_bindings_module: "scry_ext_api::bindings",
        additional_derives: [PartialEq, Eq],
    });
}

pub use bindings::{Guest, export_extension};
pub use bindings::scry::ext::types::*;
pub use bindings::scry::ext::{host, surface};

/// The API version this crate speaks (the WIT package version); manifests carry it as `api`.
pub const API_VERSION: &str = "0.1";
