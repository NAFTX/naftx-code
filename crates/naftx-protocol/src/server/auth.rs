//! Tokens and single-use pairing codes. Only hashes are retained.

use std::collections::HashMap;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use axum::extract::FromRequestParts;
use axum::http::header::AUTHORIZATION;
use axum::http::request::Parts;
use sha2::{Digest, Sha256};

use super::error::{Failure, blocking};
use super::{AppState, ServerError};
use crate::PairingCode;

const CODE_TTL: Duration = Duration::from_secs(5 * 60);
const MAX_OUTSTANDING_CODES: usize = 16;

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

fn random_hex<const N: usize>() -> Result<String, ServerError> {
    let mut bytes = [0; N];
    getrandom::fill(&mut bytes).map_err(|err| ServerError::Random(err.to_string()))?;
    Ok(hex(&bytes))
}

/// A 256-bit session token.
pub(crate) fn random_token() -> Result<String, ServerError> {
    random_hex::<32>()
}

pub(crate) fn hash_token(token: &str) -> String {
    hex(&Sha256::digest(token))
}

pub(crate) struct Auth {
    local_hash: String,
    /// Code hash to expiry.
    codes: Mutex<HashMap<String, Instant>>,
}

impl Auth {
    pub(crate) fn new(local_token: &str) -> Self {
        Self {
            local_hash: hash_token(local_token),
            codes: Mutex::default(),
        }
    }

    fn codes(&self) -> MutexGuard<'_, HashMap<String, Instant>> {
        self.codes.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// A 128-bit code, so it cannot be guessed within its lifetime.
    pub(crate) fn issue_code(&self) -> Result<PairingCode, ServerError> {
        let code = random_hex::<16>()?;
        let now = Instant::now();
        let mut codes = self.codes();
        codes.retain(|_, expiry| *expiry > now);
        if codes.len() >= MAX_OUTSTANDING_CODES
            && let Some(oldest) = codes
                .iter()
                .min_by_key(|(_, expiry)| **expiry)
                .map(|(hash, _)| hash.clone())
        {
            codes.remove(&oldest);
        }
        codes.insert(hash_token(&code), now + CODE_TTL);
        let expires = SystemTime::now() + CODE_TTL;
        let expires_at_ms = expires
            .duration_since(UNIX_EPOCH)
            .map_or(0, |d| i64::try_from(d.as_millis()).unwrap_or(i64::MAX));
        Ok(PairingCode {
            code,
            expires_at_ms,
        })
    }

    /// Consumes a code. True only the first time, and only before it expires.
    pub(crate) fn redeem_code(&self, code: &str) -> bool {
        self.codes()
            .remove(&hash_token(code))
            .is_some_and(|expiry| expiry > Instant::now())
    }
}

/// Who is calling.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Principal {
    /// A process that could read the daemon file, i.e. this machine's user.
    Local,
    /// A paired device.
    Device(String),
}

pub(crate) async fn authenticate(state: &Arc<AppState>, token: &str) -> Result<Principal, Failure> {
    let hash = hash_token(token);
    if hash == state.auth.local_hash {
        return Ok(Principal::Local);
    }
    blocking(state, move |engine| engine.device_by_token_hash(&hash))
        .await?
        .map(|device| Principal::Device(device.id))
        .ok_or_else(Failure::unauthorized)
}

impl FromRequestParts<Arc<AppState>> for Principal {
    type Rejection = Failure;

    async fn from_request_parts(
        parts: &mut Parts,
        state: &Arc<AppState>,
    ) -> Result<Self, Self::Rejection> {
        let token = parts
            .headers
            .get(AUTHORIZATION)
            .and_then(|value| value.to_str().ok())
            .and_then(|value| value.strip_prefix("Bearer "))
            .ok_or_else(Failure::unauthorized)?;
        authenticate(state, token).await
    }
}

/// Extractor for administrative endpoints that paired devices may not use.
pub(crate) struct LocalOnly;

impl FromRequestParts<Arc<AppState>> for LocalOnly {
    type Rejection = Failure;

    async fn from_request_parts(
        parts: &mut Parts,
        state: &Arc<AppState>,
    ) -> Result<Self, Self::Rejection> {
        match Principal::from_request_parts(parts, state).await? {
            Principal::Local => Ok(Self),
            Principal::Device(_) => Err(Failure::forbidden()),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn codes_are_single_use() {
        let auth = Auth::new("local");
        let code = auth.issue_code().unwrap().code;
        assert!(!auth.redeem_code("wrong"));
        assert!(auth.redeem_code(&code));
        assert!(!auth.redeem_code(&code));
    }

    #[test]
    fn expired_codes_are_refused() {
        let auth = Auth::new("local");
        let past = Instant::now();
        auth.codes().insert(hash_token("old"), past);
        assert!(!auth.redeem_code("old"));
    }

    #[test]
    fn outstanding_codes_are_bounded() {
        let auth = Auth::new("local");
        for _ in 0..MAX_OUTSTANDING_CODES * 2 {
            auth.issue_code().unwrap();
        }
        assert_eq!(auth.codes().len(), MAX_OUTSTANDING_CODES);
    }
}
