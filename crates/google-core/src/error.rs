//! Unified error types for Google Workspace APIs, auth, config, storage, and MCP.

use thiserror::Error;

/// Crate-wide result alias for `google-core`.
pub type Result<T> = std::result::Result<T, GoogleError>;

/// Structured errors returned by `google-core` and downstream Google Workspace crates.
#[derive(Debug, Error)]
pub enum GoogleError {
    /// Additional recovery details for a failed operation.
    #[error("{source} ({context})")]
    Context {
        source: Box<GoogleError>,
        context: String,
    },

    /// No valid credentials are available for the selected account.
    #[error("authentication required for account '{account}': {hint}")]
    AuthRequired { account: String, hint: String },

    /// The current token lacks one or more OAuth scopes required by an operation.
    #[error("insufficient OAuth scopes (missing: {}): {hint}", missing.join(", "))]
    InsufficientScope { missing: Vec<String>, hint: String },

    /// A parsed Google URL targets a different product than the caller expects.
    #[error("wrong Google resource kind: expected {expected}, got {actual} ({hint})")]
    WrongResourceKind {
        expected: String,
        actual: String,
        hint: String,
    },

    /// Optimistic-concurrency revision check failed (HTTP 409/412 or stale revisionId).
    #[error("revision conflict on '{resource_id}': {message}")]
    RevisionConflict {
        resource_id: String,
        expected_revision: Option<String>,
        message: String,
    },

    /// Requested Google resource or local entity does not exist.
    #[error("not found ({resource}): {message}")]
    NotFound { resource: String, message: String },

    /// Google API rate limit or quota exceeded (HTTP 429).
    #[error("rate limited by Google API: {message}")]
    RateLimited {
        retry_after_secs: Option<u64>,
        message: String,
    },

    /// Other non-2xx Google API response.
    #[error("Google API error (HTTP {status}): {message}")]
    ApiError {
        status: u16,
        code: Option<String>,
        message: String,
    },

    /// Transport-level HTTP error.
    #[error("HTTP request failed: {0}")]
    Http(#[from] reqwest::Error),

    /// Local SQLite storage error.
    #[error("SQLite storage error: {0}")]
    Storage(#[from] rusqlite::Error),

    /// Configuration, profile, or keyring error.
    #[error("configuration error: {0}")]
    Config(String),

    /// Caller-supplied argument, URL, or payload is invalid.
    #[error("invalid input: {0}")]
    InvalidInput(String),

    /// Filesystem or stream I/O error.
    #[error("I/O error: {0}")]
    Io(#[from] std::io::Error),
}

impl GoogleError {
    /// Returns the canonical machine-readable BiteFoundry error code for this error.
    pub fn error_code(&self) -> &'static str {
        match self {
            Self::Context { source, .. } => source.error_code(),
            Self::AuthRequired { .. } => "not_authenticated",
            Self::InsufficientScope { .. } => "permission_denied",
            Self::WrongResourceKind { .. } | Self::InvalidInput(_) => "invalid_argument",
            Self::RevisionConflict { .. } => "revision_conflict",
            Self::NotFound { .. } => "not_found",
            Self::RateLimited { .. } => "rate_limited",
            Self::ApiError { status, .. } => match *status {
                400 => "invalid_argument",
                401 => "not_authenticated",
                403 => "permission_denied",
                404 => "not_found",
                409 => "conflict",
                412 => "precondition_failed",
                429 => "rate_limited",
                _ => "api_error",
            },
            Self::Http(err) => match err.status().map(|s| s.as_u16()) {
                Some(400) => "invalid_argument",
                Some(401) => "not_authenticated",
                Some(403) => "permission_denied",
                Some(404) => "not_found",
                Some(429) => "rate_limited",
                _ => "network_error",
            },
            Self::Storage(_) => "storage_error",
            Self::Config(_) => "config_error",
            Self::Io(_) => "io_error",
        }
    }

    /// Returns the associated HTTP status code if this error corresponds to one.
    pub fn status_code(&self) -> Option<u16> {
        match self {
            Self::Context { source, .. } => source.status_code(),
            Self::AuthRequired { .. } => Some(401),
            Self::InsufficientScope { .. } => Some(403),
            Self::NotFound { .. } => Some(404),
            Self::RevisionConflict { .. } => Some(412),
            Self::RateLimited { .. } => Some(429),
            Self::ApiError { status, .. } => Some(*status),
            Self::WrongResourceKind { .. } | Self::InvalidInput(_) => Some(400),
            Self::Http(err) => err.status().map(|s| s.as_u16()),
            Self::Storage(_) | Self::Config(_) | Self::Io(_) => None,
        }
    }

    /// Returns an actionable user hint when available.
    pub fn hint(&self) -> Option<&str> {
        match self {
            Self::Context { source, .. } => source.hint(),
            Self::AuthRequired { hint, .. }
            | Self::InsufficientScope { hint, .. }
            | Self::WrongResourceKind { hint, .. } => Some(hint.as_str()),
            _ => None,
        }
    }

    /// Returns `true` when retrying the operation may succeed.
    pub fn is_retryable(&self) -> bool {
        match self {
            Self::Context { source, .. } => source.is_retryable(),
            Self::RateLimited { .. } => true,
            Self::ApiError { status, .. } => matches!(*status, 429 | 500 | 502 | 503 | 504),
            Self::Http(err) => err.is_timeout() || err.is_connect(),
            _ => false,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn maps_canonical_suite_error_codes() {
        assert_eq!(
            GoogleError::AuthRequired {
                account: "default".into(),
                hint: "login".into()
            }
            .error_code(),
            "not_authenticated"
        );
        assert_eq!(
            GoogleError::InsufficientScope {
                missing: vec!["documents".into()],
                hint: "relogin".into()
            }
            .error_code(),
            "permission_denied"
        );
        assert_eq!(
            GoogleError::NotFound {
                resource: "doc-1".into(),
                message: "missing".into()
            }
            .error_code(),
            "not_found"
        );
        assert_eq!(
            GoogleError::InvalidInput("bad arg".into()).error_code(),
            "invalid_argument"
        );
        assert_eq!(
            GoogleError::RateLimited {
                retry_after_secs: Some(5),
                message: "slow down".into()
            }
            .error_code(),
            "rate_limited"
        );
        assert_eq!(
            GoogleError::ApiError {
                status: 401,
                code: None,
                message: "unauth".into()
            }
            .error_code(),
            "not_authenticated"
        );
    }
}
