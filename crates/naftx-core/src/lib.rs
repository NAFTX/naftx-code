//! NAFTX Code domain engine.
//!
//! Everything stateful lives behind [`daemon::Engine`]: configuration, SQLite
//! storage, git worktrees, agent PTY processes and opt-in diagnostics. Network
//! serving is the job of `naftx-protocol`; renderers never link this crate.

pub mod config;
pub mod daemon;
pub mod db;
pub mod error;
pub mod fsutil;
pub mod pty;
pub mod telemetry;
pub mod worktree;

pub use error::{CoreError, Result};
