//! Scry's core: everything that doesn't touch the UI. Unit-tested with `cargo test`.

pub mod agents;
pub mod commit_message;
pub mod config;
pub mod content;
pub mod diff;
pub mod file_ops;
pub mod files;
pub mod filter;
pub mod git;
pub mod graph;
pub mod highlight;
pub mod ipc;
pub mod lsp;
pub mod markdown;
pub mod ops;
pub mod programs;
pub mod pty;
pub mod repository;
pub mod servers;
pub mod session;
pub mod status;
pub mod theme;
pub mod transcript;
pub mod process_tree;
pub mod watcher;

pub use config::{AgentConfig, Config, ConfigWatcher, LspServerConfig};
pub use content::{Contents, Side};
pub use files::FileEntry;
pub use diff::{DisplayRow, FOLD_CONTEXT, FileDiff, Hunk, LineChange, LineChangeKind, Row, RowKind, fold_unchanged, line_changes};
pub use git::GitError;
pub use ops::CommitOptions;
pub use highlight::{LineSpans, Token};
pub use repository::{Head, Repository};
pub use session::{FloatState, GroupLayout, GroupState, SavedTab, Session, SpaceState, TabState, WindowState};
pub use status::{BranchInfo, Change, Counts, FileStatus, Group, Status};
pub use watcher::{RepoWatcher, WatchEvent};
