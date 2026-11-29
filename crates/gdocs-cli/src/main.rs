//! `gdocs` binary entry point — CLI subcommands, URL shortcut (`gdocs <url-or-id> -j`),
//! HTTP server (`gdocs serve`), MCP server (`gdocs mcp`), self-updater (`gdocs update`),
//! and RTT-style editorial TUI (`gdocs`, `gdocs --demo`).

#![cfg_attr(not(test), deny(clippy::unwrap_used))]

mod auth_cmd;
mod commands;

use anyhow::Result;
use clap::{Parser, Subcommand};
use gdocs_core::DEFAULT_COMPACT_CHARS;

use crate::auth_cmd::{run_doctor, run_login, run_whoami, DoctorArgs, GlobalContext, LoginArgs};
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
struct Cli {
    /// Named Google account profile from config.toml.
    #[arg(long, global = true)]
    account: Option<String>,

    /// Run offline with built-in demo documents (no Google credentials required).
    #[arg(long, global = true)]
    demo: bool,

    /// Preferred TUI theme name (e.g. editorial-auto, editorial-light, editorial-dark).
    #[arg(long, global = true)]
    theme: Option<String>,

    /// Emit structured JSON output.
    #[arg(short = 'j', long = "json", global = true)]
    json: bool,

    /// Block all mutating operations across CLI, HTTP API, and MCP.
    #[arg(long, global = true)]
    read_only: bool,

    /// Shortcut: pass a Google Docs URL or ID directly (`gdocs <url-or-id> -j`).
    #[arg(value_name = "DOC_URL_OR_ID")]
    target: Option<String>,

    #[command(subcommand)]
    command: Option<Command>,
}

#[derive(Debug, Subcommand)]
enum Command {
    /// Authenticate a Google Workspace account (OAuth PKCE, gcloud ADC, or Service Account).
    Login(LoginArgs),
    /// Show active account profile and credential status.
    Whoami,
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
    /// Safely replace a section or unique text occurrence (supports --dry-run).
    Edit(EditArgs),
    /// Start the local HTTP JSON API server (default 127.0.0.1:8794).
    Serve(ServeArgs),
    /// Run the JSON-RPC 2.0 stdio MCP server exposing 10 Google Docs tools.
    Mcp(McpArgs),
    /// Check for or apply verified GitHub Release self-updates.
    Update(UpdateArgs),
}

#[tokio::main]
async fn main() -> Result<()> {
    let cli = Cli::parse();
    let ctx = GlobalContext {
        account: cli.account,
        demo: cli.demo,
        theme: cli.theme,
        json: cli.json,
        read_only: cli.read_only,
    };

    if let Some(command) = cli.command {
        return match command {
            Command::Login(args) => run_login(&ctx, args).await,
            Command::Whoami => run_whoami(&ctx),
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

    let service = if ctx.demo {
        Some(crate::auth_cmd::build_service(&ctx, false)?)
    } else {
        crate::auth_cmd::build_service(&ctx, false).ok()
    };
    let launch = gdocs_tui::TuiLaunchConfig {
        demo: ctx.demo,
        account: ctx.account,
        theme: ctx.theme,
        read_only: ctx.read_only,
    };
    gdocs_tui::run_tui(launch, service).await
}

#[cfg(test)]
mod tests {
    use super::*;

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
    }
}
