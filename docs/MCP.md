# `gdocs` MCP Server Reference

`gdocs mcp` runs a local JSON-RPC 2.0 [Model Context Protocol](https://modelcontextprotocol.io/) server over `stdio` (protocol version `2024-11-05`) exposing **11 typed Google Docs tools** (6 read tools + 5 UTF-16 safe write tools). `gdocs serve` serves the same tools over stateless Streamable HTTP on `POST /mcp`.

## Quick Setup

### Claude Desktop / Cursor / Windsurf

```json
{
  "mcpServers": {
    "gdocs": {
      "command": "gdocs",
      "args": ["mcp"]
    }
  }
}
```

### Read-Only Mode (Recommended for Research Agents)

Pass `--read-only` to reject every mutating tool (`is_write: true`) with an MCP tool error (`isError: true`):

```json
{
  "mcpServers": {
    "gdocs": {
      "command": "gdocs",
      "args": ["mcp", "--read-only"]
    }
  }
}
```

### Zero-Login Public Links & Containerized Execution

Without a configured Google account (or with `--public`), read tools automatically fall back to public Google Docs / Drive shared-link export:

```bash
# Public links only, no credentials needed
gdocs --public mcp --read-only

# Offline demo workspace for testing agent prompts
gdocs --demo mcp

# Containerized stdio server (linux/amd64 & linux/arm64)
docker run -i --rm ghcr.io/bitefoundry/gdocs:latest mcp --read-only
```

### HTTP MCP (`POST /mcp`)

`gdocs serve` mounts the tools on `POST /mcp` behind the same Bearer token, `Host`, and `Origin` checks as the REST API. Write tools are hidden and rejected unless you pass `--mcp-allow-write`; `--read-only` or a read-only account profile keeps them blocked even then. REST write routes keep their own rule and return `403` only under `--read-only` or a read-only account.

```bash
gdocs serve --token "$GDOCS_TOKEN" --mcp-allow-write [--mcp-max-output-chars 32000]
curl -H "Authorization: Bearer $GDOCS_TOKEN" -H "Content-Type: application/json" \
  -d '{"jsonrpc":"2.0","id":1,"method":"tools/list"}' "http://127.0.0.1:8794/mcp"
```

### Server Flags

| Flag | Default | Description |
| :--- | :--- | :--- |
| `--read-only` | `false` | Block all 5 write tools (`create_doc`, `append_doc_markdown`, `replace_doc_section`, `replace_doc_text`, `replace_doc_markdown`) with `isError: true`. |
| `--max-output-chars <N>` | `32000` | Maximum characters returned in a single tool response before clean UTF-8 boundary truncation. |
| `--account <NAME>` | active | Global flag selecting a configured account profile from `config.toml`. |
| `--public` | `false` | Global flag forcing zero-login public export mode. |
| `--demo` | `false` | Global flag serving built-in offline demo documents. |

---

## Tool Catalog (11 Tools)

| Tool | Kind | Required Parameters | Purpose |
| :--- | :--- | :--- | :--- |
| `get_doc` | Read | `doc` | Read a Google Doc as Markdown with tabs, sections, and links (compact 8,000-char default; `full: true` for complete text). |
| `list_doc_sections` | Read | `doc` | List heading outline (`H1`–`H6`) with exact UTF-16 start/end offsets for a document tab. |
| `list_docs` | Read | *(none)* | List recent Google Docs from Drive with optional `folder_id`, `shared_with_me`, `query`, and `limit` filters. |
| `search_docs` | Read | `query` | Search cached docs locally via SQLite FTS5 + Korean/CJK `LIKE` fallback, or remotely via Drive (`remote: true`). |
| `list_doc_comments` | Read | `doc` | List comment threads (quotes, authors, replies) on a Google Doc with optional `unresolved_only: true`. |
| `gdocs_status` | Read | *(none)* | Return active account profile, granted scopes, `read_only` state, and local SQLite cache counts. |
| `create_doc` | Write | `title` | Create a new Google Doc, optionally writing initial Markdown and placing it into a Drive folder. |
| `append_doc_markdown` | Write | `doc`, `markdown` | Safely append Markdown to the end of a tab with UTF-16 indexing, optimistic revision lock, and optional `dry_run` diff. |
| `replace_doc_section` | Write | `doc`, `heading`, `markdown` | Replace the body of a uniquely matched heading section (`match_count == 1`) with UTF-16 safety, optimistic lock, and optional `dry_run` diff. |
| `replace_doc_text` | Write | `doc`, `find`, `replace` | Replace a single exact plain-text occurrence (`match_count == 1` strictly enforced) with UTF-16 safety and optional `dry_run` diff. |
| `replace_doc_markdown` | Write | `doc`, `markdown` | Replace the whole Markdown body of a tab with UTF-16 safety, optimistic lock, and optional `dry_run` diff. |

---

## Tool Schemas & Safety Guarantees

### Read Tools (6)

#### `get_doc`
- **`doc`** (`string`, required): Google Docs URL (`docs.google.com/document/d/...`), public Drive file URL (`drive.google.com/file/d/...`), or raw document ID.
- **`tab`** (`string`, optional): `tabId` or tab title.
- **`section`** (`string`, optional): Exact heading title to isolate a single section.
- **`compact`** (`boolean`, default `true`): Truncate long docs to `max_chars` (default `8000`).
- **`full`** (`boolean`, default `false`): Disable compact truncation and return full Markdown.
- **`max_chars`** (`integer`, minimum `200`): Custom compact character budget.

#### `list_doc_sections`
- **`doc`** (`string`, required): Google Docs URL or raw document ID.
- **`tab`** (`string`, optional): `tabId` or tab title.

#### `list_docs`
- **`folder_id`** (`string`, optional): Restrict listing to a Google Drive folder ID.
- **`shared_with_me`** (`boolean`, default `false`): Only list documents shared with the active account.
- **`query`** (`string`, optional): Title/full-text filter.
- **`limit`** (`integer`, default `20`, range `1..=100`): Maximum documents returned.

#### `search_docs`
- **`query`** (`string`, required): Search query (supports 1–2 char Korean/CJK via automatic `LIKE` fallback).
- **`remote`** (`boolean`, default `false`): Query Google Drive remotely instead of the local SQLite FTS5 cache.
- **`limit`** (`integer`, default `20`, range `1..=100`): Maximum hits returned.

#### `list_doc_comments`
- **`doc`** (`string`, required): Google Docs URL or raw document ID.
- **`unresolved_only`** (`boolean`, default `false`): Return only open comment threads.

#### `gdocs_status`
- Takes no parameters. Returns `{ account, auth_mode, email, readonly, demo_mode, granted_scopes, cached_docs_count, cached_snapshots_count }`.

### Write Tools (5)

All write tools enforce three safety invariants:
1. **UTF-16 index accuracy**: Offsets count UTF-16 code units (Hangul = 1, supplementary emoji = 2) and never delete Google Docs' protected trailing segment newline (`body_end_utf16 - 1`).
2. **Optimistic concurrency control**: Pass `prev_revision_id` (or rely on the fetched `revisionId`) to populate `writeControl.requiredRevisionId` in `documents.batchUpdate`, rejecting concurrent edits rather than silently clobbering them.
3. **Dry-run preview**: Set `dry_run: true` to compute a line-level unified diff and inspect the generated `batchUpdate` payload with zero remote writes.

#### `create_doc`
- **`title`** (`string`, required): New document title.
- **`parent_id`** (`string`, optional): Destination Drive folder ID.
- **`markdown`** (`string`, optional): Initial Markdown content populated after creation.

#### `append_doc_markdown`
- **`doc`** (`string`, required): Google Docs URL or raw document ID.
- **`markdown`** (`string`, required): Markdown content to append.
- **`tab`** (`string`, optional): `tabId` or tab title.
- **`prev_revision_id`** (`string`, optional): Optimistic lock `revisionId`.
- **`dry_run`** (`boolean`, default `false`): Preview diff and `batchUpdate` requests without mutating.

#### `replace_doc_section`
- **`doc`** (`string`, required): Google Docs URL or raw document ID.
- **`heading`** (`string`, required): Exact heading title (case-insensitive; must match **exactly once**).
- **`markdown`** (`string`, required): Replacement section body Markdown.
- **`tab`** (`string`, optional): `tabId` or tab title.
- **`prev_revision_id`** (`string`, optional): Optimistic lock `revisionId`.
- **`dry_run`** (`boolean`, default `false`): Preview diff and `batchUpdate` requests without mutating.

#### `replace_doc_text`
- **`doc`** (`string`, required): Google Docs URL or raw document ID.
- **`find`** (`string`, required): Exact plain text to locate (`match_count == 1` strictly enforced).
- **`replace`** (`string`, required): Replacement plain text (may be empty string to delete).
- **`tab`** (`string`, optional): `tabId` or tab title.
- **`prev_revision_id`** (`string`, optional): Optimistic lock `revisionId`.
- **`dry_run`** (`boolean`, default `false`): Preview diff and `batchUpdate` requests without mutating.

#### `replace_doc_markdown`
- **`doc`** (`string`, required): Google Docs URL or raw document ID.
- **`markdown`** (`string`, required): Markdown that becomes the entire tab body.
- **`tab`** (`string`, optional): `tabId` or tab title.
- **`prev_revision_id`** (`string`, optional): Optimistic lock `revisionId`.
- **`dry_run`** (`boolean`, default `false`): Preview diff and `batchUpdate` requests without mutating.
