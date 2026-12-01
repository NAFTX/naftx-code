//! Swift and Kotlin bindings for the NAFTX Code client, in uniffi proc-macro
//! mode.
//!
//! Calls block on network I/O: invoke them off the UI thread. The records mirror
//! `naftx-protocol` so that the wire crate stays free of binding concerns.

mod client;
mod records;

pub use client::NaftxClient;
pub use records::{
    ChatMessage, DaemonHealth, FfiError, MessageRole, RunningSession, SupportedAgent,
    ThreadRemoval, ThreadSummary,
};

uniffi::setup_scaffolding!();
