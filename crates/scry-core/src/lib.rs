//! Scry's core: everything that doesn't touch the UI. Unit-tested with `cargo test`.

pub mod git;
pub mod repository;

pub use git::GitError;
pub use repository::{Head, Repository};
