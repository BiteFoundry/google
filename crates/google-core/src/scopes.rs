//! Google Workspace OAuth 2.0 scope constants and incremental scope checks.

use crate::error::{GoogleError, Result};

/// Read-only access to Google Docs documents.
pub const SCOPE_DOCS_READ: &str = "https://www.googleapis.com/auth/documents.readonly";
/// Read and write access to Google Docs documents.
pub const SCOPE_DOCS_WRITE: &str = "https://www.googleapis.com/auth/documents";

/// Read-only access to Google Drive files and metadata.
pub const SCOPE_DRIVE_READ: &str = "https://www.googleapis.com/auth/drive.readonly";
/// Per-file Google Drive access (files created or opened by the app).
pub const SCOPE_DRIVE_FILE: &str = "https://www.googleapis.com/auth/drive.file";
/// Full Google Drive access (broad scope; implies Docs/Sheets/Drive scopes).
pub const SCOPE_DRIVE_FULL: &str = "https://www.googleapis.com/auth/drive";

/// Read-only access to Google Sheets spreadsheets.
pub const SCOPE_SHEETS_READ: &str = "https://www.googleapis.com/auth/spreadsheets.readonly";
/// Read and write access to Google Sheets spreadsheets.
pub const SCOPE_SHEETS_WRITE: &str = "https://www.googleapis.com/auth/spreadsheets";

/// Basic user email identity scope (used by `whoami`).
pub const SCOPE_USERINFO_EMAIL: &str = "https://www.googleapis.com/auth/userinfo.email";

/// Standard read-only scope set for `gdocs --readonly`.
pub const DOCS_READ_SCOPES: &[&str] = &[SCOPE_DOCS_READ, SCOPE_DRIVE_READ];

/// Standard read/write scope set for `gdocs`.
pub const DOCS_WRITE_SCOPES: &[&str] = &[SCOPE_DOCS_WRITE, SCOPE_DRIVE_FILE, SCOPE_DRIVE_READ];

/// Standard read-only scope set for `gsheets --readonly`.
pub const SHEETS_READ_SCOPES: &[&str] = &[SCOPE_SHEETS_READ, SCOPE_DRIVE_READ];

/// Standard read/write scope set for `gsheets`.
pub const SHEETS_WRITE_SCOPES: &[&str] = &[SCOPE_SHEETS_WRITE, SCOPE_DRIVE_FILE, SCOPE_DRIVE_READ];

/// Returns `true` if a single `granted` scope satisfies `required`.
///
/// Handles Google Workspace scope subsumption:
/// - `documents` satisfies `documents.readonly`
/// - `spreadsheets` satisfies `spreadsheets.readonly`
/// - `drive` satisfies Drive, Docs, and Sheets read/write scopes
pub fn scope_satisfies(granted: &str, required: &str) -> bool {
    let granted = granted.trim();
    let required = required.trim();
    if granted == required {
        return true;
    }
    match granted {
        SCOPE_DOCS_WRITE => required == SCOPE_DOCS_READ,
        SCOPE_SHEETS_WRITE => required == SCOPE_SHEETS_READ,
        SCOPE_DRIVE_FULL => matches!(
            required,
            SCOPE_DRIVE_READ
                | SCOPE_DRIVE_FILE
                | SCOPE_DOCS_READ
                | SCOPE_DOCS_WRITE
                | SCOPE_SHEETS_READ
                | SCOPE_SHEETS_WRITE
        ),
        _ => false,
    }
}

/// Returns `true` when every scope in `required` is satisfied by `granted`.
pub fn has_required_scopes(granted: &[String], required: &[&str]) -> bool {
    required
        .iter()
        .all(|req| granted.iter().any(|g| scope_satisfies(g, req)))
}

/// Returns the subset of `required` scopes that are NOT satisfied by `granted`.
pub fn missing_scopes(granted: &[String], required: &[&str]) -> Vec<String> {
    required
        .iter()
        .filter(|req| !granted.iter().any(|g| scope_satisfies(g, req)))
        .map(|s| (*s).to_string())
        .collect()
}

/// Ensures `granted` covers all `required` scopes, returning an actionable
/// [`GoogleError::InsufficientScope`] with a concrete re-login command otherwise.
pub fn ensure_scopes(
    granted: &[String],
    required: &[&str],
    account: &str,
    binary_name: &str,
) -> Result<()> {
    let missing = missing_scopes(granted, required);
    if missing.is_empty() {
        return Ok(());
    }
    let needs_write = missing.iter().any(|s| {
        matches!(
            s.as_str(),
            SCOPE_DOCS_WRITE | SCOPE_SHEETS_WRITE | SCOPE_DRIVE_FILE | SCOPE_DRIVE_FULL
        )
    });
    let scope_kind = if needs_write {
        "write scopes"
    } else {
        "required scopes"
    };
    let hint = format!("Run: {binary_name} login --account {account} to grant {scope_kind}");
    Err(GoogleError::InsufficientScope { missing, hint })
}

/// Parses an OAuth 2.0 space-delimited `scope` string into deduplicated scope URLs.
pub fn parse_scope_string(raw: &str) -> Vec<String> {
    let mut out = Vec::new();
    for token in raw.split_whitespace() {
        let trimmed = token.trim();
        if !trimmed.is_empty() && !out.iter().any(|s| s == trimmed) {
            out.push(trimmed.to_string());
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn write_scope_implies_readonly_scope() {
        let granted = vec![SCOPE_DOCS_WRITE.to_string(), SCOPE_DRIVE_READ.to_string()];
        assert!(has_required_scopes(&granted, DOCS_READ_SCOPES));
        assert!(missing_scopes(&granted, &[SCOPE_DOCS_READ]).is_empty());
        assert_eq!(
            missing_scopes(&granted, &[SCOPE_DRIVE_FILE]),
            vec![SCOPE_DRIVE_FILE.to_string()]
        );
    }

    #[test]
    fn full_drive_scope_implies_workspace_scopes() {
        let granted = vec![SCOPE_DRIVE_FULL.to_string()];
        assert!(has_required_scopes(&granted, DOCS_WRITE_SCOPES));
        assert!(has_required_scopes(&granted, SHEETS_WRITE_SCOPES));
    }

    #[test]
    fn ensure_scopes_returns_actionable_relogin_hint() {
        let granted = vec![SCOPE_DOCS_READ.to_string(), SCOPE_DRIVE_READ.to_string()];
        let err = ensure_scopes(&granted, &[SCOPE_DOCS_WRITE], "work", "gdocs").unwrap_err();
        match err {
            GoogleError::InsufficientScope { missing, hint } => {
                assert_eq!(missing, vec![SCOPE_DOCS_WRITE.to_string()]);
                assert!(hint.contains("gdocs login --account work"));
                assert!(hint.contains("write scopes"));
            }
            other => panic!("unexpected error: {other:?}"),
        }
    }

    #[test]
    fn parse_scope_string_deduplicates_tokens() {
        let parsed = parse_scope_string(&format!(
            "{SCOPE_DOCS_READ}  {SCOPE_DRIVE_READ}\n{SCOPE_DOCS_READ}"
        ));
        assert_eq!(
            parsed,
            vec![SCOPE_DOCS_READ.to_string(), SCOPE_DRIVE_READ.to_string()]
        );
    }
}
