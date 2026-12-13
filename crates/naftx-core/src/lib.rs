//! NAFTX Code domain engine.
//!
//! Everything stateful lives behind [`daemon::Engine`]: configuration, SQLite
//! storage, git worktrees, agent processes (ACP and raw PTY) and opt-in
//! diagnostics. Network serving is the job of `naftx-protocol`; renderers never link this crate.

pub mod agent;
pub mod config;
pub mod daemon;
pub mod db;
pub mod error;
pub mod fsutil;
pub mod git;
pub mod handoff;
pub mod pty;
pub mod telemetry;
pub mod trust;
pub mod worktree;

pub use error::{CoreError, Result};
