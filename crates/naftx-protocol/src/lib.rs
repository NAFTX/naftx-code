//! The NAFTX Code wire protocol.
//!
//! [`types`] and [`discovery`] are always available and consist of plain,
//! FFI-safe data. The `client` feature adds a blocking HTTP/WebSocket client;
//! the `server` feature adds the daemon (`naftxd`).

pub mod discovery;
pub mod types;

#[cfg(feature = "client")]
pub mod client;
#[cfg(feature = "server")]
pub mod server;

pub use types::*;
