//! Document, search, comment, server, MCP, and updater CLI command implementations.

use std::fs;
use std::path::PathBuf;
use std::time::Duration;

use anyhow::{Context, Result};
use bitefoundry_runtime::updater::{
    check_or_apply_update_with_client, cleanup_stale_old_binary, UpdaterConfig,
};
use clap::{Args, Subcommand};
use gdocs_core::mcp::{build_tool_defs, SERVER_INSTRUCTIONS};
use gdocs_core::{
    search_cached_docs, GdocsMcpHandler, ParseOptions, ServeOptions, DEFAULT_COMPACT_CHARS,
    DEFAULT_SERVE_BIND, DEFAULT_SERVE_PORT,
};
use google_core::http::build_reqwest_client;
use google_core::mcp::{
    run_stdio, LazyMcpHandler, McpError, McpServerConfig, DEFAULT_MAX_OUTPUT_CHARS,
};
use google_core::GoogleError;
use serde_json::json;

use crate::auth_cmd::{
    build_service, build_service_or_public, open_cache_storage, print_json,
    service_or_public_readonly, GlobalContext,
};

#[derive(Debug, Args)]
pub struct GetArgs {
    /// Google Docs URL or raw document ID.
    pub doc: String,
    /// Optional tabId or tab title.
    #[arg(long)]
    pub tab: Option<String>,
    /// Optional exact heading title to isolate a single section.
    #[arg(long)]
    pub section: Option<String>,
    /// Disable compact truncation and print full Markdown.
    #[arg(long)]
    pub full: bool,
    /// Maximum characters in compact mode (default 8000).
    #[arg(long, default_value_t = DEFAULT_COMPACT_CHARS)]
    pub max_chars: usize,
}

#[derive(Debug, Args)]
pub struct SectionsArgs {
    /// Google Docs URL or raw document ID.
    pub doc: String,
    /// Optional tabId or tab title.
    #[arg(long)]
    pub tab: Option<String>,
}

#[derive(Debug, Args)]
pub struct ListArgs {
    /// Filter documents inside a specific Drive folder ID.
    #[arg(long)]
    pub folder: Option<String>,
    /// Only list documents shared with me.
    #[arg(long)]
    pub shared_with_me: bool,
    /// Optional title/fullText search query.
    #[arg(short, long)]
    pub query: Option<String>,
    /// Maximum number of documents to return.
    #[arg(short, long, default_value_t = 20)]
    pub limit: usize,
}

#[derive(Debug, Args)]
pub struct SearchArgs {
    /// Search query (supports 1-2 char Korean/CJK).
    pub query: String,
    /// Search remotely via Google Drive instead of local SQLite FTS5 cache.
    #[arg(long)]
    pub remote: bool,
    /// Maximum number of matches to return.
    #[arg(short, long, default_value_t = 20)]
    pub limit: usize,
}

#[derive(Debug, Subcommand)]
pub enum CommentsCommand {
    /// List comments on a Google Doc.
    List {
        /// Google Docs URL or raw document ID.
        doc: String,
        /// Show only unresolved comment threads.
        #[arg(long)]
        unresolved: bool,
    },
    /// Add a new comment to a Google Doc.
    Add {
        /// Google Docs URL or raw document ID.
        doc: String,
        /// Comment body text.
        body: String,
        /// Optional quoted document text to anchor the comment.
        #[arg(long)]
        quote: Option<String>,
    },
}

#[derive(Debug, Args)]
pub struct CreateArgs {
    /// New document title.
    pub title: String,
    /// Optional destination Drive folder ID.
    #[arg(long)]
    pub parent: Option<String>,
    /// Optional inline Markdown to populate after creation.
    #[arg(long)]
    pub markdown: Option<String>,
    /// Optional path to a Markdown file to populate after creation.
    #[arg(long)]
    pub file: Option<PathBuf>,
}

#[derive(Debug, Args)]
pub struct AppendArgs {
    /// Google Docs URL or raw document ID.
    pub doc: String,
    /// Inline Markdown to append.
    #[arg(long)]
    pub markdown: Option<String>,
    /// Path to a Markdown file to append.
    #[arg(long)]
    pub file: Option<PathBuf>,
    /// Optional tabId or tab title.
    #[arg(long)]
    pub tab: Option<String>,
    /// Optional optimistic lock revisionId.
    #[arg(long)]
    pub prev_revision_id: Option<String>,
    /// Compute diff and batchUpdate payload locally without mutating remotely.
    #[arg(long)]
    pub dry_run: bool,
}

#[derive(Debug, Args)]
pub struct EditArgs {
    /// Google Docs URL or raw document ID.
    pub doc: String,
    /// Heading title for section replacement (case-insensitive exact match).
    #[arg(long)]
    pub section: Option<String>,
    /// Replacement Markdown body when using --section.
    #[arg(long)]
    pub markdown: Option<String>,
    /// Path to a Markdown file when using --section.
    #[arg(long)]
    pub file: Option<PathBuf>,
    /// Exact plain text to find (must match exactly once).
    #[arg(long)]
    pub find: Option<String>,
    /// Replacement plain text when using --find.
    #[arg(long)]
    pub replace: Option<String>,
    /// Optional tabId or tab title.
    #[arg(long)]
    pub tab: Option<String>,
    /// Optional optimistic lock revisionId.
    #[arg(long)]
    pub prev_revision_id: Option<String>,
    /// Compute diff and batchUpdate payload locally without mutating remotely.
    #[arg(long)]
    pub dry_run: bool,
}

#[derive(Debug, Args)]
pub struct ServeArgs {
    /// IP address to bind.
    #[arg(long, default_value = DEFAULT_SERVE_BIND)]
    pub bind: String,
    /// TCP port to listen on.
    #[arg(long, default_value_t = DEFAULT_SERVE_PORT)]
    pub port: u16,
    /// Explicit Bearer token (required for non-loopback binds).
    #[arg(long)]
    pub token: Option<String>,
    /// Allow loopback bind with no Bearer token.
    #[arg(long)]
    pub allow_keyless: bool,
    /// Exact allowed browser Origin (repeatable).
    #[arg(long)]
    pub cors_origin: Vec<String>,
    /// Block write endpoints with HTTP 403.
    #[arg(long)]
    pub read_only: bool,
}

#[derive(Debug, Args)]
pub struct McpArgs {
    /// Block all write MCP tools with isError: true.
    #[arg(long)]
    pub read_only: bool,
    /// Maximum characters in a single MCP tool output.
    #[arg(long, default_value_t = DEFAULT_MAX_OUTPUT_CHARS)]
    pub max_output_chars: usize,
}

#[derive(Debug, Args)]
pub struct UpdateArgs {
    /// Check for updates without replacing the binary.
    #[arg(long)]
    pub check: bool,
    /// Reinstall even when already on the latest version.
    #[arg(long)]
    pub force: bool,
    /// GitHub repository slug (`owner/name`).
    #[arg(long, default_value = "BiteFoundry/google")]
    pub repo: String,
}

pub async fn run_get(ctx: &GlobalContext, args: GetArgs) -> Result<()> {
    let service = build_service_or_public(ctx, false)?;
    let doc = service
        .get_doc(
            &args.doc,
            &ParseOptions {
                tab: args.tab,
                section: args.section,
                full: args.full,
                max_chars: args.max_chars,
            },
        )
        .await?;

    if ctx.json {
        return print_json(&json!(doc));
    }
    if ctx.print || ctx.pager {
        gdocs_tui::print_doc_ansi(&doc, ctx.theme.as_deref(), ctx.pager, ctx.no_nerd_fonts)?;
        return Ok(());
    }
    println!("# {} ({})", doc.title, doc.doc_id);
    if !doc.tab_id.is_empty() {
        println!("Tab: {} ({})", doc.tab_title, doc.tab_id);
    }
    println!();
    println!("{}", doc.markdown);
    if let Some(hint) = doc.compact_hint {
        println!("\n--- [omitted {} chars: {hint}] ---", doc.omitted_chars);
    }
    Ok(())
}

pub async fn run_sections(ctx: &GlobalContext, args: SectionsArgs) -> Result<()> {
    let service = build_service_or_public(ctx, false)?;
    let sections = service
        .list_sections(&args.doc, args.tab.as_deref())
        .await?;
    if ctx.json {
        return print_json(&json!({ "sections": sections }));
    }
    if sections.is_empty() {
        println!("No headings found.");
        return Ok(());
    }
    for s in sections {
        let indent = "  ".repeat(usize::from(s.level.saturating_sub(1)));
        println!(
            "{indent}H{} {}  [utf16 {}..{}, {} chars]",
            s.level, s.heading, s.start_utf16, s.end_utf16, s.char_count
        );
    }
    Ok(())
}

pub async fn run_list(ctx: &GlobalContext, args: ListArgs) -> Result<()> {
    let service = build_service(ctx, false)?;
    let docs = service
        .list_docs(
            args.folder.as_deref(),
            args.shared_with_me,
            args.query.as_deref(),
            args.limit,
        )
        .await?;
    if ctx.json {
        return print_json(&json!({ "docs": docs }));
    }
    if docs.is_empty() {
        println!("No Google Docs found.");
        return Ok(());
    }
    for d in docs {
        let modified = d.modified_time.as_deref().unwrap_or("-");
        println!("{}  {}  ({})", d.doc_id, d.title, modified);
    }
    Ok(())
}

pub async fn run_search(ctx: &GlobalContext, args: SearchArgs) -> Result<()> {
    let hits = if args.remote || ctx.demo {
        let service = build_service_or_public(ctx, false)?;
        service
            .search_docs(&args.query, args.remote, args.limit)
            .await?
    } else {
        search_cached_docs(&open_cache_storage(ctx)?, &args.query, args.limit)?
    };
    if ctx.json {
        return print_json(&json!({ "query": args.query, "hits": hits }));
    }
    if hits.is_empty() {
        println!("No matches for '{}'.", args.query);
        return Ok(());
    }
    for h in hits {
        println!("[{}] {} — {}", h.source, h.doc_id, h.title);
        if !h.snippet.trim().is_empty() {
            println!("  {}", h.snippet.replace('\n', " "));
        }
    }
    Ok(())
}

pub async fn run_comments(ctx: &GlobalContext, cmd: CommentsCommand) -> Result<()> {
    let service = build_service(ctx, false)?;
    match cmd {
        CommentsCommand::List { doc, unresolved } => {
            let comments = service.list_comments(&doc, unresolved).await?;
            if ctx.json {
                return print_json(&json!({ "comments": comments }));
            }
            if comments.is_empty() {
                println!("No comments found.");
                return Ok(());
            }
            for c in comments {
                let state = if c.resolved { "resolved" } else { "open" };
                println!("[{state}] {} ({}): {}", c.author, c.id, c.content);
                if let Some(q) = &c.quote {
                    println!("  > {q}");
                }
                for r in &c.replies {
                    println!("    - {}: {}", r.author, r.content);
                }
            }
        }
        CommentsCommand::Add { doc, body, quote } => {
            let created = service.add_comment(&doc, &body, quote.as_deref()).await?;
            if ctx.json {
                return print_json(&json!(created));
            }
            println!("Added comment {} by {}.", created.id, created.author);
        }
    }
    Ok(())
}

pub async fn run_create(ctx: &GlobalContext, args: CreateArgs) -> Result<()> {
    let markdown = read_inline_or_file(args.markdown, args.file)?;
    let service = build_service(ctx, false)?;
    let created = service
        .create_doc(&args.title, args.parent.as_deref(), markdown.as_deref())
        .await?;
    if ctx.json {
        return print_json(&json!(created));
    }
    println!("Created '{}' ({})", created.title, created.doc_id);
    println!("URL: {}", created.web_view_link);
    Ok(())
}

pub async fn run_append(ctx: &GlobalContext, args: AppendArgs) -> Result<()> {
    let markdown = read_inline_or_file(args.markdown, args.file)?.ok_or_else(|| {
        GoogleError::InvalidInput("Pass --markdown <TEXT> or --file <PATH>".into())
    })?;
    let service = build_service(ctx, false)?;
    let res = service
        .append_doc_markdown(
            &args.doc,
            args.tab.as_deref(),
            &markdown,
            args.prev_revision_id.as_deref(),
            args.dry_run,
        )
        .await?;
    print_edit_result(ctx.json, &res)
}

pub async fn run_edit(ctx: &GlobalContext, args: EditArgs) -> Result<()> {
    let service = build_service(ctx, false)?;
    let res = if let Some(section) = args.section.as_deref() {
        let md = read_inline_or_file(args.markdown, args.file)?.ok_or_else(|| {
            GoogleError::InvalidInput(
                "--section requires --markdown <TEXT> or --file <PATH>".into(),
            )
        })?;
        service
            .replace_doc_section(
                &args.doc,
                args.tab.as_deref(),
                section,
                &md,
                args.prev_revision_id.as_deref(),
                args.dry_run,
            )
            .await?
    } else if let Some(find) = args.find.as_deref() {
        let replace = args
            .replace
            .as_deref()
            .ok_or_else(|| GoogleError::InvalidInput("--find requires --replace <TEXT>".into()))?;
        service
            .replace_doc_text(
                &args.doc,
                args.tab.as_deref(),
                find,
                replace,
                args.prev_revision_id.as_deref(),
                args.dry_run,
            )
            .await?
    } else {
        return Err(GoogleError::InvalidInput(
            "Specify either `--section <HEADING> --markdown <MD>` or `--find <OLD> --replace <NEW>`"
                .into(),
        )
        .into());
    };
    print_edit_result(ctx.json, &res)
}

pub async fn run_serve(ctx: &GlobalContext, args: ServeArgs) -> Result<()> {
    let read_only = ctx.read_only || args.read_only;
    let service = build_service(ctx, read_only)?;
    gdocs_core::run_server(
        service,
        ServeOptions {
            bind: args.bind,
            port: args.port,
            token: args.token,
            allow_keyless: args.allow_keyless,
            read_only,
            cors_origins: args.cors_origin,
        },
    )
    .await?;
    Ok(())
}

pub async fn run_mcp(ctx: &GlobalContext, args: McpArgs) -> Result<()> {
    let read_only = args.read_only || service_or_public_readonly(ctx)?;
    let cfg = McpServerConfig::new("gdocs", env!("CARGO_PKG_VERSION"))
        .with_instructions(SERVER_INSTRUCTIONS)
        .with_read_only(read_only)
        .with_max_output_chars(args.max_output_chars);
    let ctx = ctx.clone();
    let handler = LazyMcpHandler::new(build_tool_defs(), move || {
        build_service_or_public(&ctx, read_only)
            .map(GdocsMcpHandler::new)
            .map_err(|err| McpError::internal(format!("{err:#}")))
    });
    run_stdio(cfg, handler).await?;
    Ok(())
}

pub async fn run_update(ctx: &GlobalContext, args: UpdateArgs) -> Result<()> {
    cleanup_stale_old_binary();
    let cfg = UpdaterConfig::new(
        "gdocs",
        "gdocs-cli",
        env!("CARGO_PKG_VERSION"),
        "BiteFoundry/google",
        ["GDOCS_GITHUB_TOKEN", "GH_TOKEN", "GITHUB_TOKEN"],
    );
    let client = build_reqwest_client(Duration::from_secs(60), None)
        .context("failed to build updater HTTP client")?;
    let res = check_or_apply_update_with_client(&cfg, &client, &args.repo, args.check, args.force)
        .await?;

    if ctx.json {
        return print_json(&json!(res));
    }
    if res.updated {
        println!(
            "Updated gdocs from v{} to v{} ({}).",
            res.current_version,
            res.latest_version,
            res.binary_path.display()
        );
    } else if res.update_available {
        println!(
            "Update available: v{} -> v{} ({}). Run `gdocs update` to install.",
            res.current_version, res.latest_version, res.release_url
        );
    } else {
        println!("gdocs v{} is up to date.", res.current_version);
    }
    Ok(())
}

fn read_inline_or_file(inline: Option<String>, file: Option<PathBuf>) -> Result<Option<String>> {
    match (inline, file) {
        (Some(_), Some(_)) => Err(GoogleError::InvalidInput(
            "Pass either --markdown or --file, not both".into(),
        )
        .into()),
        (Some(text), None) => Ok(Some(text)),
        (None, Some(path)) => {
            let content = fs::read_to_string(&path)
                .with_context(|| format!("failed to read Markdown file {}", path.display()))?;
            Ok(Some(content))
        }
        (None, None) => Ok(None),
    }
}

fn print_edit_result(as_json: bool, res: &gdocs_core::EditResult) -> Result<()> {
    if as_json {
        return print_json(&json!(res));
    }
    println!("{}", res.summary);
    if let Some(dry) = &res.dry_run {
        println!("\n{}", dry.unified_diff);
    }
    Ok(())
}
