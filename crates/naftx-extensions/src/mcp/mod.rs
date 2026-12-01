//! MCP server definitions, keychain secrets and the stdio process pool.

mod config;
mod pool;
mod secrets;

pub use config::{CONFIG_FILE, McpConfig, McpServer};
pub use pool::McpPool;
pub use secrets::{KeyringStore, MemoryStore, SecretStore};
