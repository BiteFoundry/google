//! Wave S3 1:1 documentation cross-verification tests (`docs_sync`).
//!
//! Enforces four zero-drift invariants across code and documentation:
//! 1. `clap` CLI (`Cli::command()`) ↔ `README.md` subcommand table & global flags
//! 2. `GDOCS_ACTIONS` (`ActionRegistry`) ↔ rendered `? Help` modal ↔ `README.md` keymap
//! 3. `GdocsMcpHandler::tools()` ↔ `docs/MCP.md` & `README.md` (bidirectional equality + count)
//! 4. `DEFAULT_SERVE_PORT` (`8794`) ↔ `clap` default ↔ `README.md` ↔ `docs/design.md`

use std::collections::BTreeSet;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use clap::CommandFactory;
use gdocs_cli::Cli;
use gdocs_core::{GdocsMcpHandler, GdocsService, DEFAULT_SERVE_BIND, DEFAULT_SERVE_PORT};
use gdocs_tui::{render_frame_text, OverlayState, TuiState, GDOCS_ACTIONS};
use google_core::mcp::McpHandler;

fn repo_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .and_then(Path::parent)
        .expect("workspace root two levels above crates/gdocs-cli")
        .to_path_buf()
}

fn read_repo_file(rel: &str) -> String {
    let path = repo_root().join(rel);
    fs::read_to_string(&path)
        .unwrap_or_else(|err| panic!("failed to read {}: {err}", path.display()))
}

/// Extracts a markdown section starting at the line beginning with `heading_prefix`
/// through (not including) the next heading of equal or shallower depth.
fn extract_section<'a>(doc: &'a str, heading_prefix: &str) -> &'a str {
    let level = heading_prefix
        .chars()
        .take_while(|c| *c == '#')
        .count()
        .max(1);
    let mut start_offset = None;
    let mut cursor = 0usize;

    for line in doc.split_inclusive('\n') {
        let trimmed = line.trim_end_matches(['\r', '\n']);
        if let Some(start) = start_offset {
            let line_hashes = trimmed.chars().take_while(|c| *c == '#').count();
            if line_hashes > 0
                && line_hashes <= level
                && trimmed.as_bytes().get(line_hashes) == Some(&b' ')
            {
                return &doc[start..cursor];
            }
        } else if trimmed.starts_with(heading_prefix) {
            start_offset = Some(cursor);
        }
        cursor += line.len();
    }

    let start = start_offset.unwrap_or_else(|| {
        panic!("heading '{heading_prefix}' not found in markdown document");
    });
    &doc[start..]
}

/// Extracts the first backtick-quoted token from column 1 of every Markdown table row
/// in `section` (ignoring header and separator rows).
fn extract_table_col1_backticks(section: &str) -> BTreeSet<String> {
    let mut items = BTreeSet::new();
    for line in section.lines() {
        let trimmed = line.trim();
        if !trimmed.starts_with('|') {
            continue;
        }
        let Some(first_col) = trimmed.split('|').nth(1) else {
            continue;
        };
        let cell = first_col.trim();
        if cell.is_empty() || cell.chars().all(|c| matches!(c, '-' | ':' | ' ')) {
            continue;
        }
        if let Some(rest) = cell.strip_prefix('`') {
            if let Some(end) = rest.find('`') {
                let token = rest[..end].trim();
                if !token.is_empty() {
                    items.insert(token.to_string());
                }
            }
        }
    }
    items
}

#[test]
fn invariant_1_cli_subcommands_and_global_flags_match_readme() {
    let readme = read_repo_file("README.md");
    let cmd = Cli::command();

    // 1a. Bidirectional equality between non-hidden clap subcommands and README's Subcommands table.
    let clap_subcommands: BTreeSet<String> = cmd
        .get_subcommands()
        .filter(|sub| !sub.is_hide_set() && sub.get_name() != "help")
        .map(|sub| sub.get_name().to_string())
        .collect();
    assert!(
        !clap_subcommands.is_empty(),
        "Cli::command() must define subcommands"
    );

    let subcommands_section = extract_section(&readme, "### Subcommands");
    let documented_subcommands = extract_table_col1_backticks(subcommands_section);
    assert_eq!(
        documented_subcommands, clap_subcommands,
        "README.md `### Subcommands` table drifted from Cli::command() subcommands"
    );

    // 1b. Every non-hidden global flag from Cli::command() must be documented in README.md.
    let global_flags_section = extract_section(&readme, "### Global Flags");
    for arg in cmd.get_arguments() {
        if arg.is_hide_set() || !arg.is_global_set() {
            continue;
        }
        if let Some(long) = arg.get_long() {
            let needle = format!("`--{long}");
            assert!(
                global_flags_section.contains(&needle),
                "global flag `--{long}` is missing from README.md `### Global Flags`"
            );
        }
        if let Some(short) = arg.get_short() {
            let needle = format!("`-{short}`");
            assert!(
                global_flags_section.contains(&needle),
                "short global flag `-{short}` is missing from README.md `### Global Flags`"
            );
        }
    }

    // 1c. Non-global root flag `--tui` is also documented in CLI Reference.
    let cli_section = extract_section(&readme, "## CLI Reference");
    assert!(
        cli_section.contains("--tui"),
        "`--tui` flag missing from README.md `## CLI Reference`"
    );
}

#[test]
fn invariant_2_action_registry_matches_help_overlay_and_readme_keymap() {
    let readme = read_repo_file("README.md");
    let keymap_section = extract_section(&readme, "## Editorial TUI Keybindings & Mouse");

    // Render the real `? Help` modal across scroll offsets so every row is captured.
    let mut state = TuiState::new_demo("editorial-light", None);
    let mut help_rendered = String::new();
    for scroll in (0..=40).step_by(10) {
        state.overlay = OverlayState::Help { scroll };
        let frame = render_frame_text(&mut state, 120, 36);
        help_rendered.push_str(&frame);
        help_rendered.push('\n');
    }

    let groups = GDOCS_ACTIONS.help_groups();
    assert!(!groups.is_empty(), "GDOCS_ACTIONS must expose help groups");

    for (group_name, actions) in groups {
        assert!(
            help_rendered.contains(group_name),
            "Help modal output is missing group header '{group_name}'"
        );
        for act in actions {
            let keycap = act.keys.join(" ");
            assert!(
                help_rendered.contains(&format!("  {keycap}")),
                "Help modal output is missing action keycap '{keycap}' ({})",
                act.label
            );
            let label_prefix: String = act.label.chars().take(16).collect();
            assert!(
                help_rendered.contains(&label_prefix),
                "Help modal output is missing action label prefix '{label_prefix}' for '{keycap}'"
            );
            let readme_keycap = format!("`{keycap}`");
            assert!(
                keymap_section.contains(&readme_keycap),
                "README.md `## Editorial TUI Keybindings & Mouse` is missing keycap {readme_keycap} ({})",
                act.label
            );
        }
    }

    // Verify destructive remote edit confirmation keycap (`Shift+Y`) is also documented.
    assert!(
        keymap_section.contains("`Shift+Y`"),
        "README.md keybindings section must document `Shift+Y` edit confirmation"
    );
}

#[test]
fn invariant_3_mcp_tools_match_docs_mcp_and_readme() {
    let readme = read_repo_file("README.md");
    let mcp_doc = read_repo_file("docs/MCP.md");

    let service = Arc::new(GdocsService::new_demo(false).expect("demo service"));
    let handler = GdocsMcpHandler::new(service);
    let tools = handler.tools();
    let count = tools.len();
    assert!(count > 0, "GdocsMcpHandler must register MCP tools");

    let code_tools: BTreeSet<String> = tools.iter().map(|t| t.name.clone()).collect();
    assert_eq!(
        code_tools.len(),
        count,
        "duplicate MCP tool names detected in GdocsMcpHandler::tools()"
    );

    // 3a. Bidirectional set equality against `docs/MCP.md` tool catalog table.
    let mcp_catalog_section = extract_section(&mcp_doc, "## Tool Catalog");
    let mcp_doc_tools = extract_table_col1_backticks(mcp_catalog_section);
    assert_eq!(
        mcp_doc_tools, code_tools,
        "docs/MCP.md `## Tool Catalog` table drifted from GdocsMcpHandler::tools()"
    );

    // 3b. Every tool also has a dedicated schema heading in `docs/MCP.md`.
    for tool_name in &code_tools {
        let heading = format!("#### `{tool_name}`");
        assert!(
            mcp_doc.contains(&heading),
            "docs/MCP.md is missing schema section '{heading}'"
        );
    }

    // 3c. Bidirectional set equality against `README.md` MCP tools table.
    let readme_mcp_section = extract_section(&readme, "## MCP Server");
    let readme_mcp_tools = extract_table_col1_backticks(readme_mcp_section);
    assert_eq!(
        readme_mcp_tools, code_tools,
        "README.md MCP tool table drifted from GdocsMcpHandler::tools()"
    );

    // 3d. Exact tool count matches what `README.md` and `docs/MCP.md` advertise.
    let expected_readme_heading = format!("### {count} Built-in MCP Tools");
    assert!(
        readme.contains(&expected_readme_heading),
        "README.md missing exact MCP tool count heading '{expected_readme_heading}'"
    );
    let expected_readme_highlight = format!("**{count} typed tools**");
    assert!(
        readme.contains(&expected_readme_highlight),
        "README.md Highlights missing exact count '{expected_readme_highlight}'"
    );
    let expected_mcp_heading = format!("## Tool Catalog ({count} Tools)");
    assert!(
        mcp_doc.contains(&expected_mcp_heading),
        "docs/MCP.md missing exact count heading '{expected_mcp_heading}'"
    );
}

#[test]
fn invariant_4_default_serve_port_consistent_across_code_and_docs() {
    let readme = read_repo_file("README.md");
    let design = read_repo_file("docs/design.md");

    let port_str = DEFAULT_SERVE_PORT.to_string();
    let expected_addr = format!("{DEFAULT_SERVE_BIND}:{DEFAULT_SERVE_PORT}");

    // 4a. `clap` `serve --port` and `--bind` defaults match `gdocs_core` constants.
    let cmd = Cli::command();
    let serve_cmd = cmd
        .get_subcommands()
        .find(|s| s.get_name() == "serve")
        .expect("`serve` subcommand must exist");

    let port_arg = serve_cmd
        .get_arguments()
        .find(|a| a.get_long() == Some("port"))
        .expect("`serve --port` arg must exist");
    let clap_port_default = port_arg
        .get_default_values()
        .first()
        .and_then(|v| v.to_str())
        .expect("`serve --port` must have default value");
    assert_eq!(
        clap_port_default, port_str,
        "clap `serve --port` default drifted from DEFAULT_SERVE_PORT"
    );

    let bind_arg = serve_cmd
        .get_arguments()
        .find(|a| a.get_long() == Some("bind"))
        .expect("`serve --bind` arg must exist");
    let clap_bind_default = bind_arg
        .get_default_values()
        .first()
        .and_then(|v| v.to_str())
        .expect("`serve --bind` must have default value");
    assert_eq!(
        clap_bind_default, DEFAULT_SERVE_BIND,
        "clap `serve --bind` default drifted from DEFAULT_SERVE_BIND"
    );

    // 4b. `README.md` documents the exact default bind address and port flag.
    assert!(
        readme.contains(&expected_addr),
        "README.md must reference default HTTP bind `{expected_addr}`"
    );
    assert!(
        readme.contains(&format!("--port {port_str}")),
        "README.md must reference `--port {port_str}`"
    );

    // 4c. `docs/design.md` documents the exact default bind address and port.
    assert!(
        design.contains(&expected_addr),
        "docs/design.md must reference default HTTP bind `{expected_addr}`"
    );
}
