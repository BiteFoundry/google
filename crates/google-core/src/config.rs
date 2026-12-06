//! Configuration and multi-account profile management (`config.toml`).

use std::collections::BTreeMap;
use std::fmt;
use std::fs;
use std::path::{Path, PathBuf};
use std::str::FromStr;

use serde::{Deserialize, Serialize};

use crate::error::{GoogleError, Result};

/// Environment variable that overrides the default configuration directory.
pub const CONFIG_DIR_ENV: &str = "BITEFOUNDRY_GOOGLE_CONFIG_DIR";

/// Default account profile name.
pub const DEFAULT_ACCOUNT: &str = "default";

/// Default TUI theme name (`rtt`-style editorial auto-detection).
pub const DEFAULT_THEME: &str = "editorial-auto";

/// Maximum permitted length for an account identifier.
pub const MAX_ACCOUNT_NAME_LEN: usize = 64;

/// Authentication mode configured for a Google account profile.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AuthMode {
    /// Interactive OAuth 2.0 Authorization Code with PKCE (BYO client ID).
    #[default]
    OAuth,
    /// `gcloud` Application Default Credentials (`authorized_user`).
    Adc,
    /// Google Cloud Service Account JSON key (RS256 JWT bearer exchange).
    ServiceAccount,
}

impl AuthMode {
    /// Returns the canonical snake_case label used in `config.toml` and CLI output.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::OAuth => "oauth",
            Self::Adc => "adc",
            Self::ServiceAccount => "service_account",
        }
    }
}

impl fmt::Display for AuthMode {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl FromStr for AuthMode {
    type Err = GoogleError;

    fn from_str(s: &str) -> Result<Self> {
        match s.trim().to_ascii_lowercase().as_str() {
            "oauth" => Ok(Self::OAuth),
            "adc" => Ok(Self::Adc),
            "service_account" | "service-account" | "sa" => Ok(Self::ServiceAccount),
            other => Err(GoogleError::InvalidInput(format!(
                "unsupported auth_mode '{other}'; expected one of: oauth, adc, service_account"
            ))),
        }
    }
}

/// Stored metadata for a single Google Workspace account profile.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct AccountProfile {
    /// Authentication flow used to acquire and refresh access tokens.
    #[serde(default)]
    pub auth_mode: AuthMode,
    /// When `true`, write operations are blocked even if the token has wider scopes.
    #[serde(default)]
    pub readonly: bool,
    /// BYO OAuth 2.0 client ID (for `AuthMode::OAuth`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub client_id: Option<String>,
    /// Optional OAuth 2.0 client secret for Desktop/Web BYO clients.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub client_secret: Option<String>,
    /// Path to a Service Account JSON key file (for `AuthMode::ServiceAccount`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub service_account_path: Option<String>,
    /// Optional path to a custom `application_default_credentials.json`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub adc_path: Option<String>,
    /// Optional Google Cloud quota/billing project ID (`x-goog-user-project` header, used with ADC).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub quota_project_id: Option<String>,
    /// Optional corporate root CA PEM file path.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ca_cert_path: Option<String>,
    /// Cached email address associated with this profile (for `whoami` / status UI).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub email: Option<String>,
    /// Scopes granted at the last successful login or token refresh.
    #[serde(default)]
    pub granted_scopes: Vec<String>,
}

/// Top-level configuration persisted at `<config_dir>/config.toml`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GoogleConfig {
    /// Currently active account profile name.
    #[serde(default = "default_account_name")]
    pub active_account: String,
    /// Preferred TUI theme identifier (`editorial-auto` by default).
    #[serde(default = "default_theme_name")]
    pub theme: String,
    /// Named account profiles keyed by validated account name.
    #[serde(default)]
    pub accounts: BTreeMap<String, AccountProfile>,
}

fn default_account_name() -> String {
    DEFAULT_ACCOUNT.to_string()
}

fn default_theme_name() -> String {
    DEFAULT_THEME.to_string()
}

impl Default for GoogleConfig {
    fn default() -> Self {
        Self {
            active_account: default_account_name(),
            theme: default_theme_name(),
            accounts: BTreeMap::new(),
        }
    }
}

/// Checks the account name rules shared by every platform: `[a-zA-Z0-9._-]`, at most
/// [`MAX_ACCOUNT_NAME_LEN`] bytes, and no `.`/`..`/leading dot/doubled dot (path traversal).
fn validate_account_name_syntax(account: &str) -> Result<()> {
    if account.is_empty() {
        return Err(GoogleError::InvalidInput(
            "account name must not be empty".to_string(),
        ));
    }
    if account.len() > MAX_ACCOUNT_NAME_LEN {
        return Err(GoogleError::InvalidInput(format!(
            "account name '{account}' exceeds maximum length of {MAX_ACCOUNT_NAME_LEN} bytes"
        )));
    }
    if account == "." || account == ".." || account.starts_with('.') || account.contains("..") {
        return Err(GoogleError::InvalidInput(format!(
            "account name '{account}' contains disallowed dot sequence"
        )));
    }
    if !account
        .bytes()
        .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-'))
    {
        return Err(GoogleError::InvalidInput(format!(
            "account name '{account}' must match [a-zA-Z0-9._-]"
        )));
    }
    Ok(())
}

/// Validates a name for a new account profile on every platform: the shared syntax rules plus
/// Windows device names (`CON`, `nul.txt`) and a trailing dot, which Windows strips from the
/// account directory name.
pub fn validate_account_name(account: &str) -> Result<()> {
    validate_account_name_syntax(account)?;
    let stem = account.split_once('.').map_or(account, |(stem, _)| stem);
    if account.ends_with('.') || bitefoundry_runtime::is_windows_reserved_name(stem) {
        return Err(GoogleError::InvalidInput(format!(
            "account name '{account}' cannot be used as a folder on Windows (reserved device name or trailing dot)"
        )));
    }
    Ok(())
}

/// Validates the name of an already-configured account before it reaches a path or the keyring.
/// Unix keeps profiles named like Windows devices or with a trailing dot (`con.txt`, `work.`);
/// Windows applies the strict [`validate_account_name`], since such a folder would alias a device
/// or another account.
pub(crate) fn validate_existing_account_name(account: &str) -> Result<()> {
    if cfg!(windows) {
        validate_account_name(account)
    } else {
        validate_account_name_syntax(account)
    }
}

/// Resolves the BiteFoundry Google configuration directory.
///
/// Honors `BITEFOUNDRY_GOOGLE_CONFIG_DIR` when set and non-empty; otherwise falls back to
/// `<dirs::config_dir()>/bitefoundry/google`.
pub fn resolve_config_dir() -> Result<PathBuf> {
    if let Ok(override_dir) = std::env::var(CONFIG_DIR_ENV) {
        let trimmed = override_dir.trim();
        if !trimmed.is_empty() {
            return Ok(PathBuf::from(trimmed));
        }
    }
    let base = dirs::config_dir().ok_or_else(|| {
        GoogleError::Config(
            "could not determine OS config directory; set BITEFOUNDRY_GOOGLE_CONFIG_DIR"
                .to_string(),
        )
    })?;
    Ok(base.join("bitefoundry").join("google"))
}

/// Returns `<config_dir>/config.toml`.
pub fn config_file_path(config_dir: &Path) -> PathBuf {
    config_dir.join("config.toml")
}

/// Returns `<config_dir>/accounts/<account>` after validating the account name.
pub fn account_dir(config_dir: &Path, account: &str) -> Result<PathBuf> {
    validate_existing_account_name(account)?;
    Ok(config_dir.join("accounts").join(account))
}

/// Returns `<config_dir>/accounts/<account>/cache.db` after validating the account name.
pub fn account_cache_db_path(config_dir: &Path, account: &str) -> Result<PathBuf> {
    Ok(account_dir(config_dir, account)?.join("cache.db"))
}

/// Returns `<config_dir>/accounts/<account>/token.json` for keyring fallback storage.
pub fn account_token_fallback_path(config_dir: &Path, account: &str) -> Result<PathBuf> {
    Ok(account_dir(config_dir, account)?.join("token.json"))
}

impl GoogleConfig {
    /// Loads `config.toml` from `config_dir`, returning [`GoogleConfig::default`] if absent.
    pub fn load(config_dir: &Path) -> Result<Self> {
        let path = config_file_path(config_dir);
        if !path.exists() {
            return Ok(Self::default());
        }
        let raw = fs::read_to_string(&path)?;
        let cfg: Self = toml::from_str(&raw).map_err(|err| {
            GoogleError::Config(format!("failed to parse {}: {err}", path.display()))
        })?;
        cfg.validate()?;
        Ok(cfg)
    }

    /// Loads `config.toml` from [`resolve_config_dir`].
    pub fn load_default() -> Result<Self> {
        let dir = resolve_config_dir()?;
        Self::load(&dir)
    }

    /// Validates `active_account` and every key in `accounts`.
    pub fn validate(&self) -> Result<()> {
        validate_existing_account_name(&self.active_account)?;
        for name in self.accounts.keys() {
            validate_existing_account_name(name)?;
        }
        Ok(())
    }

    /// Persists `config.toml` into `config_dir` atomically, preserving valid dotfiles symlinks.
    pub fn save(&self, config_dir: &Path) -> Result<()> {
        self.validate()?;
        let path = config_file_path(config_dir);
        let serialized = toml::to_string_pretty(self).map_err(|err| {
            GoogleError::Config(format!("failed to serialize config.toml: {err}"))
        })?;

        bitefoundry_runtime::write_atomic_config(&path, serialized.as_bytes())
            .map_err(|err| GoogleError::Config(err.to_string()))
    }

    /// Resolves the target account name (explicit override or `active_account`) and profile.
    /// A configured name passes the existing-account rule; any other name the strict one.
    pub fn resolve_account<'a>(
        &'a self,
        requested: Option<&'a str>,
    ) -> Result<(&'a str, Option<&'a AccountProfile>)> {
        let name = requested.unwrap_or(self.active_account.as_str());
        let profile = self.accounts.get(name);
        if profile.is_some() {
            validate_existing_account_name(name)?;
        } else {
            validate_account_name(name)?;
        }
        Ok((name, profile))
    }

    /// Inserts or updates a named account profile after validating `name`.
    pub fn upsert_account(&mut self, name: &str, profile: AccountProfile) -> Result<()> {
        validate_account_name(name)?;
        self.accounts.insert(name.to_string(), profile);
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::tempdir;

    #[test]
    fn validates_safe_account_names_and_rejects_path_traversal() {
        for valid in [
            "default",
            "work-1",
            "alice.smith",
            "team_alpha_09",
            "console",
            "com10",
            "aux-team",
        ] {
            assert!(
                validate_account_name(valid).is_ok(),
                "should accept {valid}"
            );
        }

        for invalid in [
            "",
            ".",
            "..",
            ".hidden",
            "../escape",
            "foo/../bar",
            "foo/bar",
            r"foo\bar",
            "has space",
            "user@example.com",
            "a..b",
            "CON",
            "con.txt",
            "nul",
            "COM1",
            "lpt9.backup",
            "work.",
        ] {
            assert!(
                validate_account_name(invalid).is_err(),
                "should reject {invalid:?}"
            );
        }

        let too_long = "a".repeat(MAX_ACCOUNT_NAME_LEN + 1);
        assert!(validate_account_name(&too_long).is_err());
    }

    #[test]
    fn existing_names_relax_only_windows_folder_rules_on_unix() {
        let too_long = "a".repeat(MAX_ACCOUNT_NAME_LEN + 1);
        for invalid in [
            "",
            ".",
            "..",
            ".hidden",
            "a..b",
            "foo/bar",
            "has space",
            too_long.as_str(),
        ] {
            assert!(
                validate_existing_account_name(invalid).is_err(),
                "should reject {invalid:?}"
            );
        }
        for legacy in ["con.txt", "work.", "CON", "lpt9.backup"] {
            assert!(validate_account_name(legacy).is_err(), "{legacy}");
            assert_eq!(
                validate_existing_account_name(legacy).is_ok(),
                !cfg!(windows),
                "{legacy}"
            );
        }
    }

    /// Hand-written, since `upsert_account` refuses these names: only an older Unix config has them.
    const LEGACY_CONFIG: &str = r#"active_account = "work."

[accounts."con.txt"]
readonly = true

[accounts."work."]
email = "legacy@example.com"

[accounts.work]
email = "work@example.com"
"#;

    #[test]
    fn legacy_config_loads_and_saves_on_unix_and_is_rejected_on_windows() {
        let dir = tempdir().unwrap();
        fs::write(config_file_path(dir.path()), LEGACY_CONFIG).unwrap();
        if cfg!(windows) {
            assert!(GoogleConfig::load(dir.path()).is_err());
            for legacy in ["con.txt", "work."] {
                assert!(account_dir(dir.path(), legacy).is_err(), "{legacy}");
            }
            return;
        }

        let mut cfg = GoogleConfig::load(dir.path()).unwrap();
        let (name, profile) = cfg.resolve_account(None).unwrap();
        assert_eq!(name, "work.");
        assert_eq!(
            profile.unwrap().email.as_deref(),
            Some("legacy@example.com")
        );
        assert!(
            cfg.resolve_account(Some("con.txt"))
                .unwrap()
                .1
                .unwrap()
                .readonly
        );
        assert!(cfg.resolve_account(Some("other")).unwrap().1.is_none());
        for unconfigured in ["con", "aux", "nul.txt", "other."] {
            assert!(
                cfg.resolve_account(Some(unconfigured)).is_err(),
                "{unconfigured}"
            );
        }
        for new_name in ["work.", "con.txt", "aux"] {
            let profile = AccountProfile::default();
            assert!(cfg.upsert_account(new_name, profile).is_err(), "{new_name}");
        }
        assert_ne!(
            account_dir(dir.path(), "work.").unwrap(),
            account_dir(dir.path(), "work").unwrap()
        );

        // Saving a change to a sibling keeps the legacy entries.
        cfg.upsert_account("home", AccountProfile::default())
            .unwrap();
        cfg.save(dir.path()).unwrap();
        assert_eq!(GoogleConfig::load(dir.path()).unwrap(), cfg);
    }

    #[test]
    fn config_roundtrip_and_cache_path() {
        let dir = tempdir().unwrap();
        let mut cfg = GoogleConfig::default();
        assert_eq!(cfg.active_account, "default");
        assert_eq!(cfg.theme, "editorial-auto");

        cfg.upsert_account(
            "work",
            AccountProfile {
                auth_mode: AuthMode::OAuth,
                readonly: true,
                client_id: Some("12345.apps.googleusercontent.com".to_string()),
                quota_project_id: Some("my-gcp-project".to_string()),
                granted_scopes: vec!["https://www.googleapis.com/auth/documents.readonly".into()],
                ..AccountProfile::default()
            },
        )
        .unwrap();
        cfg.active_account = "work".to_string();
        cfg.save(dir.path()).unwrap();

        let reloaded = GoogleConfig::load(dir.path()).unwrap();
        assert_eq!(reloaded, cfg);

        let db_path = account_cache_db_path(dir.path(), "work").unwrap();
        assert_eq!(
            db_path,
            dir.path().join("accounts").join("work").join("cache.db")
        );
        assert!(account_cache_db_path(dir.path(), "../evil").is_err());
    }

    #[test]
    fn saves_config_through_dotfiles_symlink_without_replacing_link() {
        let dir = tempdir().unwrap();
        let dotfiles = dir.path().join("dotfiles");
        let cfg_dir = dir.path().join("cfg");
        std::fs::create_dir_all(&dotfiles).unwrap();
        std::fs::create_dir_all(&cfg_dir).unwrap();
        let real_cfg = dotfiles.join("config.toml");
        std::fs::write(&real_cfg, "active_account = \"default\"\n").unwrap();
        let link = config_file_path(&cfg_dir);

        let linked = {
            #[cfg(unix)]
            {
                std::os::unix::fs::symlink(&real_cfg, &link).is_ok()
            }
            #[cfg(windows)]
            {
                match std::os::windows::fs::symlink_file(&real_cfg, &link) {
                    Ok(()) => true,
                    Err(err) if err.raw_os_error() == Some(1314) => false,
                    Err(err) => panic!("unexpected symlink_file error: {err}"),
                }
            }
        };
        if !linked {
            return;
        }

        let cfg = GoogleConfig {
            active_account: "work".to_string(),
            ..Default::default()
        };
        cfg.save(&cfg_dir).unwrap();
        assert!(std::fs::symlink_metadata(&link)
            .unwrap()
            .file_type()
            .is_symlink());
        let target_text = std::fs::read_to_string(&real_cfg).unwrap();
        assert!(target_text.contains("active_account = \"work\""));
    }
}
