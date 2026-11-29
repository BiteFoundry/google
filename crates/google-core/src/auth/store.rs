//! Credential persistence (`TokenStore`) via OS keyring with `0600` file fallback
//! and an in-memory implementation for tests.

use std::collections::HashMap;
use std::fs;
use std::path::PathBuf;
use std::sync::RwLock;

use crate::auth::{TokenSet, KEYRING_SERVICE};
use crate::config::{account_token_fallback_path, validate_account_name, write_private_bytes};
use crate::error::{GoogleError, Result};

/// Storage backend used when persisting a token.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TokenBackend {
    /// Stored in the native OS credential manager (Windows Credential Manager, macOS Keychain,
    /// or Linux Secret Service).
    Keyring,
    /// Stored in a `0600` fallback file because the OS keyring was unavailable.
    FileFallback,
}

/// Abstraction over credential persistence (enables in-memory mocking in tests).
pub trait TokenStore: Send + Sync {
    /// Loads the stored [`TokenSet`] for `account`, if any.
    fn load(&self, account: &str) -> Result<Option<TokenSet>>;
    /// Saves `token` for `account`.
    fn save(&self, account: &str, token: &TokenSet) -> Result<()>;
    /// Deletes any stored credentials for `account`.
    fn delete(&self, account: &str) -> Result<()>;
}

/// Thread-safe in-memory [`TokenStore`] for unit and contract tests.
#[derive(Debug, Default)]
pub struct MemoryTokenStore {
    tokens: RwLock<HashMap<String, TokenSet>>,
}

impl MemoryTokenStore {
    /// Creates an empty in-memory token store.
    pub fn new() -> Self {
        Self::default()
    }

    /// Creates an in-memory store pre-populated with a single account token.
    pub fn with_token(account: impl Into<String>, token: TokenSet) -> Self {
        let mut map = HashMap::new();
        map.insert(account.into(), token);
        Self {
            tokens: RwLock::new(map),
        }
    }
}

impl TokenStore for MemoryTokenStore {
    fn load(&self, account: &str) -> Result<Option<TokenSet>> {
        validate_account_name(account)?;
        let guard = self
            .tokens
            .read()
            .map_err(|_| GoogleError::Config("in-memory token store lock poisoned".to_string()))?;
        Ok(guard.get(account).cloned())
    }

    fn save(&self, account: &str, token: &TokenSet) -> Result<()> {
        validate_account_name(account)?;
        let mut guard = self
            .tokens
            .write()
            .map_err(|_| GoogleError::Config("in-memory token store lock poisoned".to_string()))?;
        guard.insert(account.to_string(), token.clone());
        Ok(())
    }

    fn delete(&self, account: &str) -> Result<()> {
        validate_account_name(account)?;
        let mut guard = self
            .tokens
            .write()
            .map_err(|_| GoogleError::Config("in-memory token store lock poisoned".to_string()))?;
        guard.remove(account);
        Ok(())
    }
}

/// Native OS keyring store (`service = "bitefoundry-google"`) with automatic `0600` file fallback.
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

    /// Saves `token` and reports whether the OS keyring or `0600` file fallback was used.
    pub fn save_with_backend(&self, account: &str, token: &TokenSet) -> Result<TokenBackend> {
        validate_account_name(account)?;
        let serialized = serde_json::to_string(token)
            .map_err(|err| GoogleError::Config(format!("failed to serialize token: {err}")))?;

        if let Ok(entry) = keyring::Entry::new(&self.service, account) {
            if entry.set_password(&serialized).is_ok() {
                if let Ok(fallback) = account_token_fallback_path(&self.config_dir, account) {
                    let _ = fs::remove_file(fallback);
                }
                return Ok(TokenBackend::Keyring);
            }
        }

        let fallback = account_token_fallback_path(&self.config_dir, account)?;
        write_private_bytes(&fallback, serialized.as_bytes())?;
        Ok(TokenBackend::FileFallback)
    }

    /// Saves `token` directly to the `0600` fallback file (used when keyring is disabled/unavailable).
    pub fn save_fallback_only(&self, account: &str, token: &TokenSet) -> Result<()> {
        validate_account_name(account)?;
        let serialized = serde_json::to_string(token)
            .map_err(|err| GoogleError::Config(format!("failed to serialize token: {err}")))?;
        let fallback = account_token_fallback_path(&self.config_dir, account)?;
        write_private_bytes(&fallback, serialized.as_bytes())
    }

    fn load_fallback(&self, account: &str) -> Result<Option<TokenSet>> {
        let fallback = account_token_fallback_path(&self.config_dir, account)?;
        if !fallback.exists() {
            return Ok(None);
        }
        let raw = fs::read_to_string(&fallback)?;
        let token = serde_json::from_str(&raw).map_err(|err| {
            GoogleError::Config(format!(
                "failed to parse fallback token file {}: {err}",
                fallback.display()
            ))
        })?;
        Ok(Some(token))
    }
}

impl TokenStore for KeyringTokenStore {
    fn load(&self, account: &str) -> Result<Option<TokenSet>> {
        validate_account_name(account)?;
        if let Ok(entry) = keyring::Entry::new(&self.service, account) {
            match entry.get_password() {
                Ok(raw) => {
                    let token = serde_json::from_str(&raw).map_err(|err| {
                        GoogleError::Config(format!(
                            "failed to parse keyring token for '{account}': {err}"
                        ))
                    })?;
                    return Ok(Some(token));
                }
                Err(_) => return self.load_fallback(account),
            }
        }
        self.load_fallback(account)
    }

    fn save(&self, account: &str, token: &TokenSet) -> Result<()> {
        let _ = self.save_with_backend(account, token)?;
        Ok(())
    }

    fn delete(&self, account: &str) -> Result<()> {
        validate_account_name(account)?;
        if let Ok(entry) = keyring::Entry::new(&self.service, account) {
            let _ = entry.delete_credential();
        }
        let fallback = account_token_fallback_path(&self.config_dir, account)?;
        if fallback.exists() {
            fs::remove_file(fallback)?;
        }
        Ok(())
    }
}
