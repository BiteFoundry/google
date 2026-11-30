//! Credential persistence (`TokenStore`) backed by [`bitefoundry_auth`] with OS keyring
//! (Linux 800ms D-Bus hang guard, Windows 2,500-byte blob guard, `GOOGLE_DISABLE_KEYRING`),
//! atomic `0600` file fallback, and an in-memory store for tests.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::RwLock;

use bitefoundry_auth::{
    write_atomic_0600, KeyringStoreConfig, KeyringTokenStore as SharedKeyringStore,
    MemoryTokenStore as SharedMemoryStore, TokenStore as SharedTokenStore,
};

use crate::auth::{TokenSet, KEYRING_SERVICE};
use crate::config::{account_token_fallback_path, validate_account_name};
use crate::error::{GoogleError, Result};

pub use bitefoundry_auth::TokenBackend;

/// Environment variable that disables OS keyring access in favor of the `0600` fallback file.
pub const DISABLE_KEYRING_ENV: &str = "GOOGLE_DISABLE_KEYRING";

/// Abstraction over multi-account credential persistence (enables in-memory mocking in tests).
pub trait TokenStore: Send + Sync {
    /// Loads the stored [`TokenSet`] for `account`, if any.
    fn load(&self, account: &str) -> Result<Option<TokenSet>>;
    /// Saves `token` for `account`.
    fn save(&self, account: &str, token: &TokenSet) -> Result<()>;
    /// Deletes any stored credentials for `account`.
    fn delete(&self, account: &str) -> Result<()>;
}

/// Thread-safe in-memory [`TokenStore`] backed by [`bitefoundry_auth::MemoryTokenStore`].
#[derive(Debug, Default)]
pub struct MemoryTokenStore {
    accounts: RwLock<HashMap<String, SharedMemoryStore<TokenSet>>>,
}

impl MemoryTokenStore {
    /// Creates an empty in-memory token store.
    pub fn new() -> Self {
        Self::default()
    }

    /// Creates an in-memory store pre-populated with a single account token.
    pub fn with_token(account: impl Into<String>, token: TokenSet) -> Self {
        let mut map = HashMap::new();
        map.insert(account.into(), SharedMemoryStore::with_value(token));
        Self {
            accounts: RwLock::new(map),
        }
    }
}

impl TokenStore for MemoryTokenStore {
    fn load(&self, account: &str) -> Result<Option<TokenSet>> {
        validate_account_name(account)?;
        let guard = self
            .accounts
            .read()
            .map_err(|_| GoogleError::Config("in-memory token store lock poisoned".to_string()))?;
        match guard.get(account) {
            Some(slot) => slot
                .load()
                .map_err(|err| GoogleError::Config(err.to_string())),
            None => Ok(None),
        }
    }

    fn save(&self, account: &str, token: &TokenSet) -> Result<()> {
        validate_account_name(account)?;
        let mut guard = self
            .accounts
            .write()
            .map_err(|_| GoogleError::Config("in-memory token store lock poisoned".to_string()))?;
        guard
            .entry(account.to_string())
            .or_default()
            .save(token)
            .map_err(|err| GoogleError::Config(err.to_string()))
    }

    fn delete(&self, account: &str) -> Result<()> {
        validate_account_name(account)?;
        let mut guard = self
            .accounts
            .write()
            .map_err(|_| GoogleError::Config("in-memory token store lock poisoned".to_string()))?;
        if let Some(slot) = guard.remove(account) {
            slot.clear()
                .map_err(|err| GoogleError::Config(err.to_string()))?;
        }
        Ok(())
    }
}

/// Native OS keyring store (`service = "bitefoundry-google"`) backed by
/// [`bitefoundry_auth::KeyringTokenStore`] with automatic atomic `0600` file fallback.
#[derive(Debug, Clone)]
pub struct KeyringTokenStore {
    service: String,
    config_dir: PathBuf,
}

impl KeyringTokenStore {
    /// Creates a [`KeyringTokenStore`] using [`KEYRING_SERVICE`] and `config_dir` for fallback.
    pub fn new(config_dir: impl Into<PathBuf>) -> Self {
        Self {
            service: KEYRING_SERVICE.to_string(),
            config_dir: config_dir.into(),
        }
    }

    /// Creates a [`KeyringTokenStore`] with a custom keyring service namespace.
    pub fn with_service(service: impl Into<String>, config_dir: impl Into<PathBuf>) -> Self {
        Self {
            service: service.into(),
            config_dir: config_dir.into(),
        }
    }

    fn account_store(&self, account: &str) -> Result<SharedKeyringStore<TokenSet>> {
        validate_account_name(account)?;
        let fallback = account_token_fallback_path(&self.config_dir, account)?;
        let cfg = KeyringStoreConfig::new(&self.service, fallback)
            .with_account(account)
            .with_disable_keyring_env(DISABLE_KEYRING_ENV);
        Ok(SharedKeyringStore::new(cfg))
    }

    /// Saves `token` and reports whether the OS keyring or `0600` file fallback was used.
    pub fn save_with_backend(&self, account: &str, token: &TokenSet) -> Result<TokenBackend> {
        self.account_store(account)?
            .save_with_backend(token)
            .map_err(|err| GoogleError::Config(err.to_string()))
    }

    /// Saves `token` directly to the atomic `0600` fallback file (used when keyring is disabled/unavailable).
    pub fn save_fallback_only(&self, account: &str, token: &TokenSet) -> Result<()> {
        validate_account_name(account)?;
        let serialized = serde_json::to_string_pretty(token)
            .map_err(|err| GoogleError::Config(format!("failed to serialize token: {err}")))?;
        let fallback = account_token_fallback_path(&self.config_dir, account)?;
        write_atomic_0600(&fallback, serialized.as_bytes())
            .map_err(|err| GoogleError::Config(err.to_string()))
    }
}

impl TokenStore for KeyringTokenStore {
    fn load(&self, account: &str) -> Result<Option<TokenSet>> {
        self.account_store(account)?
            .load()
            .map_err(|err| GoogleError::Config(err.to_string()))
    }

    fn save(&self, account: &str, token: &TokenSet) -> Result<()> {
        let _ = self.save_with_backend(account, token)?;
        Ok(())
    }

    fn delete(&self, account: &str) -> Result<()> {
        self.account_store(account)?
            .clear()
            .map_err(|err| GoogleError::Config(err.to_string()))
    }
}
