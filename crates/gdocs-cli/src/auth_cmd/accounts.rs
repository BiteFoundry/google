//! `gdocs accounts {list,use,logout}`: thin profile management over `config.toml` and the token store.

use anyhow::Result;
use clap::Subcommand;
use google_core::config::DEFAULT_ACCOUNT;
use google_core::{resolve_config_dir, GoogleConfig, GoogleError, KeyringTokenStore, TokenStore};
use serde_json::json;

use super::{print_json, GlobalContext};

#[derive(Debug, Subcommand)]
pub enum AccountsCommand {
    /// List configured account profiles (the active one is marked `*`).
    List,
    /// Make a configured account the active account.
    Use {
        /// Account profile name.
        name: String,
    },
    /// Delete an account's stored token and profile; its cache DB and ADC/key files are kept.
    Logout {
        /// Account profile name.
        name: String,
    },
}

pub fn run_accounts(ctx: &GlobalContext, cmd: AccountsCommand) -> Result<()> {
    let config_dir = resolve_config_dir()?;
    let mut config = GoogleConfig::load(&config_dir)?;
    match cmd {
        AccountsCommand::List => {
            if ctx.json {
                let accounts: Vec<_> = config
                    .accounts
                    .iter()
                    .map(|(name, profile)| {
                        json!({
                            "name": name,
                            "active": *name == config.active_account,
                            "auth_mode": profile.auth_mode.as_str(),
                            "readonly": profile.readonly,
                            "email": profile.email,
                        })
                    })
                    .collect();
                let active = &config.active_account;
                return print_json(&json!({ "active_account": active, "accounts": accounts }));
            }
            if config.accounts.is_empty() {
                println!("No accounts configured. Sign in with `gdocs login --oauth-file auto` or `gdocs login --adc`.");
            }
            for (name, profile) in &config.accounts {
                let marker = if *name == config.active_account {
                    '*'
                } else {
                    ' '
                };
                let readonly = if profile.readonly { ", readonly" } else { "" };
                let email = profile.email.as_deref().unwrap_or_default();
                println!(
                    "{marker} {name}  ({}{readonly})  {email}",
                    profile.auth_mode
                );
            }
            Ok(())
        }
        AccountsCommand::Use { name } => {
            ensure_configured(&config, &name)?;
            config.active_account = name;
            config.save(&config_dir)?;
            report(
                ctx,
                json!({ "ok": true, "active_account": config.active_account }),
                || format!("Active account: '{}'.", config.active_account),
            )
        }
        AccountsCommand::Logout { name } => {
            ensure_configured(&config, &name)?;
            KeyringTokenStore::new(&config_dir).delete(&name)?;
            config.accounts.remove(&name);
            if config.active_account == name {
                config.active_account = DEFAULT_ACCOUNT.to_string();
            }
            config.save(&config_dir)?;
            let active = &config.active_account;
            let payload = json!({ "ok": true, "account": name, "active_account": active });
            report(ctx, payload, || {
                let unset = if config.accounts.contains_key(active) {
                    ""
                } else {
                    " (not configured; pick one with `gdocs accounts use <NAME>`)"
                };
                format!("Logged out '{name}' (token and profile removed; cache kept). Active account: '{active}'{unset}.")
            })
        }
    }
}

fn ensure_configured(config: &GoogleConfig, name: &str) -> Result<()> {
    if config.accounts.contains_key(name) {
        return Ok(());
    }
    Err(GoogleError::NotFound {
        resource: format!("account '{name}'"),
        message: "no such configured account; see `gdocs accounts list`".to_string(),
    }
    .into())
}

fn report(
    ctx: &GlobalContext,
    payload: serde_json::Value,
    text: impl FnOnce() -> String,
) -> Result<()> {
    if ctx.json {
        return print_json(&payload);
    }
    println!("{}", text());
    Ok(())
}
