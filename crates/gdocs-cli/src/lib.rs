//! `gdocs` CLI library — `clap` command definitions, subcommand dispatch, URL shortcut,
//! HTTP server (`gdocs serve`), MCP server (`gdocs mcp`), self-updater (`gdocs update`),
//! and RTT-style editorial TUI (`gdocs`, `gdocs --demo`).

#![forbid(unsafe_code)]
#![cfg_attr(not(test), deny(clippy::unwrap_used))]

pub mod auth_cmd;
pub mod commands;

use std::ffi::{OsStr, OsString};
use std::io::IsTerminal;

use anyhow::Result;
use bitefoundry_runtime::cli::JsonErrorEnvelope;
use clap::{error::ErrorKind, CommandFactory, Parser, Subcommand};
use gdocs_core::{ParseOptions, DEFAULT_COMPACT_CHARS};
use google_core::GoogleError;

use crate::auth_cmd::{
    build_service, build_service_or_public, run_accounts, run_doctor, run_login, run_whoami,
    AccountsCommand, DoctorArgs, GlobalContext, LoginArgs,
};
use crate::commands::{
    run_append, run_comments, run_create, run_edit, run_get, run_list, run_mcp, run_search,
    run_sections, run_serve, run_update, AppendArgs, CommentsCommand, CreateArgs, EditArgs,
    GetArgs, ListArgs, McpArgs, SearchArgs, SectionsArgs, ServeArgs, UpdateArgs,
};

#[derive(Debug, Parser)]
#[command(
    name = "gdocs",
    version,
    about = "Fast Google Docs terminal client & AI agent toolkit (CLI, HTTP API, MCP)",
    subcommand_precedence_over_arg = true
)]
pub struct Cli {
    /// Named Google account profile from config.toml.
    #[arg(long, global = true)]
    pub account: Option<String>,

    /// Run offline with built-in demo documents (no Google credentials required).
    #[arg(long, global = true)]
    pub demo: bool,

    /// Force zero-login public shared-link export (ignores configured accounts).
    #[arg(long, global = true)]
    pub public: bool,

    /// Preferred TUI theme name (e.g. editorial-auto, editorial-light, editorial-dark).
    #[arg(long, global = true)]
    pub theme: Option<String>,

    /// Emit structured JSON output.
    #[arg(short = 'j', long = "json", global = true)]
    pub json: bool,

    /// Block all mutating operations across CLI, HTTP API, and MCP.
    #[arg(long, global = true)]
    pub read_only: bool,

    /// Render document as styled ANSI text to stdout without entering the TUI.
    #[arg(short = 'p', long = "print", global = true)]
    pub print: bool,

    /// Pipe styled ANSI document output through `$PAGER` (implies `--print`).
    #[arg(long, global = true)]
    pub pager: bool,

    /// Use strictly 7-bit ASCII icons instead of Unicode symbols.
    #[arg(long, global = true)]
    pub no_nerd_fonts: bool,

    /// Force opening a direct document URL/ID in the interactive editorial TUI.
    #[arg(long)]
    pub tui: bool,

    /// Shortcut: pass a Google Docs URL or ID directly (`gdocs <url-or-id>` or `gdocs <url> -j`).
    #[arg(value_name = "DOC_URL_OR_ID")]
    pub target: Option<String>,

    #[command(subcommand)]
    pub command: Option<Command>,
}

impl Cli {
    /// Parses an invocation and checks that a document shortcut is used on its own.
    pub fn try_parse_from(
        args: impl IntoIterator<Item = impl Into<OsString> + Clone>,
    ) -> Result<Self, clap::Error> {
        let args = normalize_bullet_args(args.into_iter().map(Into::into).collect());
        let cli = <Self as Parser>::try_parse_from(args)?;
        if cli.target.is_some() && cli.command.is_some() {
            return Err(Self::command().error(
                ErrorKind::ArgumentConflict,
                "a document URL or ID cannot be combined with a subcommand",
            ));
        }
        Ok(cli)
    }
}

/// Free-text options whose value may be Markdown or plain text starting with `- `.
const TEXT_VALUE_FLAGS: &[&str] = &["--markdown", "--find", "--replace", "--quote"];

/// `"- item"` or `"-\n- item"`: a dash followed by whitespace, which no flag can be.
fn is_bullet_text(arg: &OsStr) -> bool {
    arg.to_str()
        .and_then(|s| s.strip_prefix('-'))
        .is_some_and(|rest| rest.starts_with(char::is_whitespace))
}

/// Lets Markdown bullet text reach clap as a value: `--markdown "- item"` becomes
/// `--markdown=- item`, and a bullet positional (`comments add DOC "- nit"`) moves after `--`.
/// Only bullet-shaped tokens are touched, so `--markdown --dry-run` still fails in clap instead
/// of swallowing `--dry-run` and writing for real (as blanket `allow_hyphen_values` would).
fn normalize_bullet_args(args: Vec<OsString>) -> Vec<OsString> {
    if !args.iter().any(|arg| is_bullet_text(arg)) {
        return args;
    }
    let mut out = Vec::with_capacity(args.len() + 1);
    let mut bullets = Vec::new();
    let mut i = 0;
    while i < args.len() && args[i] != "--" {
        let arg = &args[i];
        let next_is_bullet = args.get(i + 1).is_some_and(|next| is_bullet_text(next));
        if next_is_bullet && TEXT_VALUE_FLAGS.iter().any(|flag| arg == flag) {
            let mut joined = arg.clone();
            joined.push("=");
            joined.push(&args[i + 1]);
            out.push(joined);
            i += 2;
            continue;
        }
        if is_bullet_text(arg) {
            bullets.push(arg.clone());
        } else {
            out.push(arg.clone());
        }
        i += 1;
    }
    if !bullets.is_empty() {
        out.push(OsString::from("--"));
        out.append(&mut bullets);
        i += 1; // an explicit `--` is already emitted; its positionals follow the bullets
    }
    out.extend(args.into_iter().skip(i));
    out
}

#[derive(Debug, Subcommand)]
pub enum Command {
    /// Authenticate a Google Workspace account (OAuth PKCE, gcloud ADC, or Service Account).
    Login(LoginArgs),
    /// Show active account profile and credential status.
    Whoami,
    /// List, switch (`use`), or log out configured account profiles.
    Accounts {
        #[command(subcommand)]
        command: AccountsCommand,
    },
    /// Diagnose configuration, token storage, and SQLite WAL cache health.
    Doctor(DoctorArgs),
    /// Read a Google Doc as Markdown (compact by default).
    Get(GetArgs),
    /// List heading sections (H1-H6) with exact UTF-16 spans.
    Sections(SectionsArgs),
    /// List recent Google Docs from Drive.
    List(ListArgs),
    /// Search cached docs locally (FTS5 + Korean/CJK LIKE) or remotely on Drive.
    Search(SearchArgs),
    /// Read or add comments on a Google Doc.
    Comments {
        #[command(subcommand)]
        command: CommentsCommand,
    },
    /// Create a new Google Doc.
    Create(CreateArgs),
    /// Safely append Markdown to a Google Doc (supports --dry-run).
    Append(AppendArgs),
    /// Safely replace a section, unique text, or the whole tab body (supports --dry-run).
    Edit(EditArgs),
    /// Start the local HTTP JSON API server (default 127.0.0.1:8794).
    Serve(ServeArgs),
    /// Run the JSON-RPC 2.0 stdio MCP server exposing 11 Google Docs tools.
    Mcp(McpArgs),
    /// Check for or apply verified GitHub Release self-updates.
    Update(UpdateArgs),
}

/// Value-taking global flags that may precede a subcommand; runtime selection skips their values.
pub const FLAGS_WITH_VALUE: &[&str] = &["--account", "--theme"];

/// Long-running subcommands that run on a multi-threaded Tokio runtime (bare `gdocs` TUI too).
pub const MULTI_THREAD_CMDS: &[&str] = &["serve"];

/// Returns `true` when the raw CLI arguments request `--json` / `-j` output before `--`.
pub fn args_request_json<I, S>(args: I) -> bool
where
    I: IntoIterator<Item = S>,
    S: AsRef<OsStr>,
{
    args.into_iter()
        .skip(1)
        .take_while(|arg| arg.as_ref().to_str() != Some("--"))
        .any(|arg| {
            let Some(text) = arg.as_ref().to_str() else {
                return false;
            };
            text == "--json"
                || text == "-j"
                || (text.starts_with('-')
                    && !text.starts_with("--")
                    && text.len() > 2
                    && text[1..].chars().all(|c| c.is_ascii_alphabetic())
                    && text[1..].contains('j'))
        })
}

/// Builds a canonical BiteFoundry [`JsonErrorEnvelope`] from any CLI error.
pub fn error_envelope(err: &anyhow::Error) -> JsonErrorEnvelope {
    if let Some(google_err) = err
        .chain()
        .find_map(|cause| cause.downcast_ref::<GoogleError>())
    {
        let mut envelope = JsonErrorEnvelope::from_anyhow(google_err.error_code(), err)
            .with_optional_http_status(google_err.status_code());
        if let Some(hint) = google_err.hint() {
            envelope = envelope.with_details(serde_json::json!({ "hint": hint }));
        }
        return envelope;
    }
    if let Some(clap_err) = err
        .chain()
        .find_map(|cause| cause.downcast_ref::<clap::Error>())
    {
        return JsonErrorEnvelope::new("invalid_argument", clap_err.render().to_string().trim());
    }
    JsonErrorEnvelope::from_anyhow("error", err)
}

/// Parses CLI arguments and runs the requested `gdocs` command or interactive TUI.
pub async fn run() -> Result<()> {
    let cli = match Cli::try_parse_from(std::env::args_os()) {
        Ok(cli) => cli,
        Err(err) => {
            if matches!(
                err.kind(),
                ErrorKind::DisplayHelp | ErrorKind::DisplayVersion
            ) {
                err.print()?;
                return Ok(());
            }
            return Err(err.into());
        }
    };
    run_cli(cli).await
}

/// Executes an already-parsed [`Cli`] invocation.
pub async fn run_cli(cli: Cli) -> Result<()> {
    let ctx = GlobalContext {
        account: cli.account,
        demo: cli.demo,
        public: cli.public,
        theme: cli.theme,
        json: cli.json,
        read_only: cli.read_only,
        print: cli.print,
        pager: cli.pager,
        no_nerd_fonts: cli.no_nerd_fonts,
    };

    if let Some(command) = cli.command {
        return match command {
            Command::Login(args) => run_login(&ctx, args).await,
            Command::Whoami => run_whoami(&ctx),
            Command::Accounts { command } => run_accounts(&ctx, command),
            Command::Doctor(args) => run_doctor(&ctx, args).await,
            Command::Get(args) => run_get(&ctx, args).await,
            Command::Sections(args) => run_sections(&ctx, args).await,
            Command::List(args) => run_list(&ctx, args).await,
            Command::Search(args) => run_search(&ctx, args).await,
            Command::Comments { command } => run_comments(&ctx, command).await,
            Command::Create(args) => run_create(&ctx, args).await,
            Command::Append(args) => run_append(&ctx, args).await,
            Command::Edit(args) => run_edit(&ctx, args).await,
            Command::Serve(args) => run_serve(&ctx, args).await,
            Command::Mcp(args) => run_mcp(&ctx, args).await,
            Command::Update(args) => run_update(&ctx, args).await,
        };
    }

    if let Some(target) = cli.target {
        if !ctx.json && (ctx.print || ctx.pager) {
            let service = build_service_or_public(&ctx, false)?;
            let doc = service
                .get_doc(
                    &target,
                    &ParseOptions {
                        full: true,
                        ..ParseOptions::default()
                    },
                )
                .await?;
            gdocs_tui::print_doc_ansi(&doc, ctx.theme.as_deref(), ctx.pager, ctx.no_nerd_fonts)?;
            return Ok(());
        }
        if !ctx.json && (cli.tui || std::io::stdout().is_terminal()) {
            let service = build_service_or_public(&ctx, false)?;
            let initial_doc = service
                .get_doc(
                    &target,
                    &ParseOptions {
                        full: true,
                        ..ParseOptions::default()
                    },
                )
                .await?;
            let launch = gdocs_tui::TuiLaunchConfig {
                demo: ctx.demo,
                account: ctx.account,
                theme: ctx.theme,
                read_only: ctx.read_only,
                no_nerd_fonts: ctx.no_nerd_fonts,
                initial_doc: Some(initial_doc),
            };
            return gdocs_tui::run_tui(launch, Some(service)).await;
        }
        return run_get(
            &ctx,
            GetArgs {
                doc: target,
                tab: None,
                section: None,
                full: false,
                max_chars: DEFAULT_COMPACT_CHARS,
            },
        )
        .await;
    }

    if !ctx.json && (ctx.print || ctx.pager) {
        let service = build_service(&ctx, false)?;
        let docs = service.list_docs(None, false, None, 1).await?;
        let first = docs
            .first()
            .ok_or_else(|| anyhow::anyhow!("No Google Docs available to print"))?;
        let doc = service
            .get_doc(
                &first.doc_id,
                &ParseOptions {
                    full: true,
                    ..ParseOptions::default()
                },
            )
            .await?;
        gdocs_tui::print_doc_ansi(&doc, ctx.theme.as_deref(), ctx.pager, ctx.no_nerd_fonts)?;
        return Ok(());
    }

    let service = match build_service(&ctx, false) {
        Ok(service) => Some(service),
        Err(err) => match err.downcast_ref::<GoogleError>() {
            Some(GoogleError::AuthRequired { .. }) => None,
            _ => return Err(err),
        },
    };
    let launch = gdocs_tui::TuiLaunchConfig {
        demo: ctx.demo,
        account: ctx.account,
        theme: ctx.theme,
        read_only: ctx.read_only,
        no_nerd_fonts: ctx.no_nerd_fonts,
        initial_doc: None,
    };
    gdocs_tui::run_tui(launch, service).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn selects_multi_thread_runtime_for_tui_and_serve_only() {
        let multi = |args: &[&str]| {
            bitefoundry_runtime::cli::needs_multi_thread_runtime(
                args,
                FLAGS_WITH_VALUE,
                MULTI_THREAD_CMDS,
            )
        };
        assert!(multi(&["gdocs"]));
        assert!(multi(&["gdocs", "--theme", "editorial-dark", "--demo"]));
        assert!(multi(&["gdocs", "--account", "work", "serve"]));
        assert!(!multi(&["gdocs", "--account=work", "mcp"]));
        assert!(!multi(&["gdocs", "--account", "mcp", "list"]));
        assert!(!multi(&["gdocs", "get", "doc-1"]));
        assert!(!multi(&["gdocs", "--version"]));
    }

    #[test]
    fn parses_url_shortcut_with_json_flag() {
        let cli = Cli::try_parse_from([
            "gdocs",
            "https://docs.google.com/document/d/1BxiMVs0XRA5nFMdKvBdBZjgmUUqptlbs74OgvE2upms/edit?tab=t.0",
            "-j",
        ])
        .unwrap();
        assert!(cli.command.is_none());
        assert!(cli.json);
        assert!(cli.target.as_deref().unwrap().contains("docs.google.com"));
    }

    #[test]
    fn parses_demo_and_subcommands() {
        let cli = Cli::try_parse_from(["gdocs", "--demo", "list", "--limit", "5", "-j"]).unwrap();
        assert!(cli.demo);
        assert!(cli.json);
        assert!(matches!(
            cli.command,
            Some(Command::List(ListArgs { limit: 5, .. }))
        ));

        let mcp = Cli::try_parse_from(["gdocs", "mcp", "--read-only"]).unwrap();
        assert!(matches!(
            mcp.command,
            Some(Command::Mcp(McpArgs {
                read_only: true,
                ..
            }))
        ));
    }

    #[test]
    fn rejects_target_before_subcommand() {
        let err = Cli::try_parse_from(["gdocs", "--demo", "--json", "docs", "list"]).unwrap_err();
        assert_eq!(err.kind(), ErrorKind::ArgumentConflict);
    }

    #[test]
    fn parses_edit_append_comments_serve_and_update() {
        let edit = Cli::try_parse_from([
            "gdocs",
            "edit",
            "1BxiMVs0XRA5nFMdKvBdBZjgmUUqptlbs74OgvE2upms",
            "--find",
            "old",
            "--replace",
            "new",
            "--dry-run",
        ])
        .unwrap();
        assert!(matches!(
            edit.command,
            Some(Command::Edit(EditArgs { dry_run: true, .. }))
        ));

        let append = Cli::try_parse_from([
            "gdocs",
            "append",
            "1BxiMVs0XRA5nFMdKvBdBZjgmUUqptlbs74OgvE2upms",
            "--markdown",
            "## Added",
            "--tab",
            "t.0",
        ])
        .unwrap();
        assert!(matches!(append.command, Some(Command::Append(_))));

        let cmt = Cli::try_parse_from([
            "gdocs",
            "comments",
            "add",
            "1BxiMVs0XRA5nFMdKvBdBZjgmUUqptlbs74OgvE2upms",
            "LGTM",
            "--quote",
            "Overview",
        ])
        .unwrap();
        assert!(matches!(
            cmt.command,
            Some(Command::Comments {
                command: CommentsCommand::Add { .. }
            })
        ));

        let serve = Cli::try_parse_from([
            "gdocs",
            "serve",
            "--port",
            "8794",
            "--read-only",
            "--token",
            "abc",
        ])
        .unwrap();
        assert!(matches!(
            serve.command,
            Some(Command::Serve(ServeArgs {
                port: 8794,
                read_only: true,
                ..
            }))
        ));

        let upd = Cli::try_parse_from(["gdocs", "update", "--check", "-j"]).unwrap();
        assert!(upd.json);
        assert!(matches!(
            upd.command,
            Some(Command::Update(UpdateArgs { check: true, .. }))
        ));

        let doc_probe = Cli::try_parse_from(["gdocs", "doctor", "--probe", "-j"]).unwrap();
        assert!(doc_probe.json);
        assert!(matches!(
            doc_probe.command,
            Some(Command::Doctor(DoctorArgs { probe: true }))
        ));

        let public_tui = Cli::try_parse_from([
            "gdocs",
            "--public",
            "--tui",
            "https://docs.google.com/document/d/1BxiMVs0XRA5nFMdKvBdBZjgmUUqptlbs74OgvE2upms/edit",
        ])
        .unwrap();
        assert!(public_tui.public);
        assert!(public_tui.tui);
        assert!(public_tui.command.is_none());
        assert!(public_tui.target.is_some());

        let oauth_file = Cli::try_parse_from(["gdocs", "login", "--oauth-file", "auto"]).unwrap();
        assert!(matches!(
            oauth_file.command,
            Some(Command::Login(LoginArgs {
                oauth_file: Some(ref s),
                ..
            })) if s == "auto"
        ));

        let demo_print = Cli::try_parse_from(["gdocs", "--demo", "-p", "--no-nerd-fonts"]).unwrap();
        assert!(demo_print.demo);
        assert!(demo_print.print);
        assert!(demo_print.no_nerd_fonts);
        assert!(!demo_print.pager);

        let get_pager = Cli::try_parse_from(["gdocs", "get", "doc-123", "-p", "--pager"]).unwrap();
        assert!(get_pager.print);
        assert!(get_pager.pager);
        assert!(matches!(get_pager.command, Some(Command::Get(_))));
    }

    #[test]
    fn accepts_bullet_text_values_without_swallowing_flags() {
        let append = Cli::try_parse_from([
            "gdocs",
            "--demo",
            "append",
            "DOC",
            "--markdown",
            "- next step",
            "--dry-run",
        ])
        .unwrap();
        assert!(matches!(
            append.command,
            Some(Command::Append(AppendArgs { markdown: Some(ref md), dry_run: true, .. }))
                if md == "- next step"
        ));

        let edit = Cli::try_parse_from([
            "gdocs",
            "edit",
            "DOC",
            "--find",
            "- old",
            "--replace",
            "-\n- new",
            "--dry-run",
        ])
        .unwrap();
        assert!(matches!(
            edit.command,
            Some(Command::Edit(EditArgs { find: Some(ref f), replace: Some(ref r), dry_run: true, .. }))
                if f == "- old" && r == "-\n- new"
        ));

        // A missing body must not swallow --dry-run (that would turn a preview into a live write).
        let missing = Cli::try_parse_from([
            "gdocs",
            "--demo",
            "edit",
            "DOC",
            "--replace-all",
            "--markdown",
            "--dry-run",
        ]);
        assert!(missing.is_err());

        let cmt = Cli::try_parse_from([
            "gdocs",
            "--demo",
            "comments",
            "add",
            "DOC",
            "- nit: typo",
            "--quote",
            "- item",
            "-j",
        ])
        .unwrap();
        assert!(cmt.json);
        assert!(matches!(
            cmt.command,
            Some(Command::Comments {
                command: CommentsCommand::Add { ref doc, body: Some(ref body), quote: Some(ref quote), .. }
            }) if doc == "DOC" && body == "- nit: typo" && quote == "- item"
        ));

        let body_file =
            Cli::try_parse_from(["gdocs", "comments", "add", "DOC", "--body-file", "f.md"])
                .unwrap();
        assert!(matches!(
            body_file.command,
            Some(Command::Comments {
                command: CommentsCommand::Add {
                    body: None,
                    body_file: Some(_),
                    ..
                }
            })
        ));
        let help = Cli::try_parse_from(["gdocs", "comments", "add", "DOC", "- nit", "--help"]);
        assert_eq!(help.unwrap_err().kind(), ErrorKind::DisplayHelp);
    }

    #[test]
    fn detects_json_flag_and_maps_error_envelopes() {
        assert!(args_request_json(["gdocs", "list", "--json"]));
        assert!(args_request_json(["gdocs", "doc-1", "-j"]));
        assert!(args_request_json(["gdocs", "-jp", "doc-1"]));
        assert!(!args_request_json(["gdocs", "list"]));
        assert!(!args_request_json(["gdocs", "search", "--", "-j"]));

        let auth_err: anyhow::Error = GoogleError::AuthRequired {
            account: "default".into(),
            hint: "run login".into(),
        }
        .into();
        let env = error_envelope(&auth_err);
        assert!(!env.ok);
        assert_eq!(env.error.code, "not_authenticated");
        assert_eq!(env.error.http_status, Some(401));
        assert_eq!(
            env.error.details,
            Some(serde_json::json!({ "hint": "run login" }))
        );
    }
}
