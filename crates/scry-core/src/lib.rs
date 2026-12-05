//! Scry's core: everything that doesn't touch the UI. Unit-tested with `cargo test`.

pub mod content;
pub mod diff;
pub mod filter;
pub mod git;
pub mod repository;
pub mod status;

pub use content::{Contents, Side};
pub use diff::{FileDiff, Hunk, Row, RowKind};
pub use git::GitError;
pub use repository::{Head, Repository};
pub use status::{BranchInfo, Change, Counts, FileStatus, Group, Status};
