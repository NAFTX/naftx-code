//! Unified Agent Skills and MCP server management.
//!
//! This crate only ever touches skill directories and NAFTX's own `mcp.toml`.
//! It never reads another tool's configuration or credential files.

pub mod error;
pub mod mcp;
pub mod skill;
pub mod sync;

pub use error::{ExtensionError, Result};
