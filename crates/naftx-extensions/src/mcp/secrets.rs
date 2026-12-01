//! Secret storage backed by the OS keychain.

use std::collections::HashMap;
use std::sync::{Mutex, MutexGuard, PoisonError};

use crate::Result;

const SERVICE: &str = "naftx.mcp";

pub trait SecretStore: Send + Sync {
    fn get(&self, server: &str, var: &str) -> Result<Option<String>>;
    fn set(&self, server: &str, var: &str, value: &str) -> Result<()>;
    /// Removing a secret that does not exist succeeds.
    fn delete(&self, server: &str, var: &str) -> Result<()>;
}

fn account(server: &str, var: &str) -> String {
    format!("{server}/{var}")
}

/// Keychain Services, Windows Credential Manager or the Secret Service.
#[derive(Debug, Default, Clone, Copy)]
pub struct KeyringStore;

impl SecretStore for KeyringStore {
    fn get(&self, server: &str, var: &str) -> Result<Option<String>> {
        match keyring::Entry::new(SERVICE, &account(server, var))?.get_password() {
            Ok(value) => Ok(Some(value)),
            Err(keyring::Error::NoEntry) => Ok(None),
            Err(err) => Err(err.into()),
        }
    }

    fn set(&self, server: &str, var: &str, value: &str) -> Result<()> {
        keyring::Entry::new(SERVICE, &account(server, var))?.set_password(value)?;
        Ok(())
    }

    fn delete(&self, server: &str, var: &str) -> Result<()> {
        match keyring::Entry::new(SERVICE, &account(server, var))?.delete_credential() {
            Ok(()) | Err(keyring::Error::NoEntry) => Ok(()),
            Err(err) => Err(err.into()),
        }
    }
}

/// Process-local store for tests. Nothing is persisted.
#[derive(Debug, Default)]
pub struct MemoryStore(Mutex<HashMap<String, String>>);

impl MemoryStore {
    fn entries(&self) -> MutexGuard<'_, HashMap<String, String>> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

impl SecretStore for MemoryStore {
    fn get(&self, server: &str, var: &str) -> Result<Option<String>> {
        Ok(self.entries().get(&account(server, var)).cloned())
    }

    fn set(&self, server: &str, var: &str, value: &str) -> Result<()> {
        self.entries()
            .insert(account(server, var), value.to_owned());
        Ok(())
    }

    fn delete(&self, server: &str, var: &str) -> Result<()> {
        self.entries().remove(&account(server, var));
        Ok(())
    }
}
