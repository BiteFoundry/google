use std::path::PathBuf;

use clap::Args;
use google_core::{DOCS_READ_SCOPES, DOCS_WRITE_SCOPES, SCOPE_DRIVE_FULL};

#[derive(Debug, Args)]
pub struct LoginArgs {
    /// Authenticate via BYO OAuth 2.0 PKCE in the browser.
    #[arg(long)]
    pub oauth: bool,
    /// Path to Google Cloud Console `client_secret_*.json`, or "auto" to pick the newest in Downloads.
    #[arg(long, value_name = "PATH_OR_AUTO")]
    pub oauth_file: Option<String>,
    /// OAuth 2.0 client ID (required for --oauth unless --oauth-file is used).
    #[arg(long)]
    pub client_id: Option<String>,
    /// Optional OAuth 2.0 client secret.
    #[arg(long)]
    pub client_secret: Option<String>,
    /// Authenticate via gcloud Application Default Credentials.
    #[arg(long)]
    pub adc: bool,
    /// Optional explicit path to application_default_credentials.json.
    #[arg(long)]
    pub adc_path: Option<PathBuf>,
    /// Authenticate via a Google Cloud Service Account JSON key file.
    #[arg(long)]
    pub service_account: Option<PathBuf>,
    /// Request read-only Docs & Drive scopes only.
    #[arg(long)]
    pub readonly: bool,
    /// Request full Drive access to comment on existing documents.
    #[arg(long, conflicts_with_all = ["readonly", "adc"])]
    pub full_drive: bool,
    /// Print the OAuth URL without automatically opening the browser.
    #[arg(long)]
    pub no_browser: bool,
    /// Optional corporate root CA PEM bundle path.
    #[arg(long)]
    pub ca_cert: Option<PathBuf>,
    /// Save the account without making it the active account.
    #[arg(long)]
    pub no_activate: bool,
}

impl LoginArgs {
    pub(super) fn scopes(&self) -> &'static [&'static str] {
        if self.readonly {
            DOCS_READ_SCOPES
        } else if self.full_drive {
            &[SCOPE_DRIVE_FULL]
        } else {
            DOCS_WRITE_SCOPES
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Cli, Command};

    #[test]
    fn full_drive_is_opt_in() {
        for (flags, scopes) in [
            (vec![], DOCS_WRITE_SCOPES),
            (vec!["--readonly"], DOCS_READ_SCOPES),
            (vec!["--full-drive"], &[SCOPE_DRIVE_FULL][..]),
        ] {
            let cli = Cli::try_parse_from(["gdocs", "login"].into_iter().chain(flags)).unwrap();
            let Some(Command::Login(args)) = cli.command else {
                panic!("expected login");
            };
            assert_eq!(args.scopes(), scopes);
        }
        assert!(Cli::try_parse_from(["gdocs", "login", "--readonly", "--full-drive"]).is_err());
    }
}
