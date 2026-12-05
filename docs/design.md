# `gdocs` Engineering Design

This document describes the architecture, measured footprint, core engineering tradeoffs, explicit non-goals, security model, and terminal compatibility contract of `@bitefoundry/gdocs` (`BiteFoundry/google`).

---

## 1. Architecture

`gdocs` ships as a single native Rust binary built from a unidirectional four-crate workspace DAG with zero circular dependencies:

```text
google-core  <──  gdocs-core  <──  gdocs-tui  <──  gdocs-cli
```

- **`google-core`**: Shared Google Workspace foundation (OAuth 2.0 PKCE, `gcloud` ADC, Service Account RS256 JWT, OS keyring + `0600` file fallback, universal URL/ID/`gid`/`tab` resolver, resilient `reqwest`/`rustls` HTTP client, SQLite WAL + FTS5/CJK storage, reusable JSON-RPC 2.0 stdio MCP server).
- **`gdocs-core`**: UI-agnostic Google Docs engine (Docs v1 & Drive v3 client, multi-tab Markdown/heading parser, UTF-16 safe edit planner, public zero-login exporter, offline demo fixtures, `axum 0.8` HTTP JSON API, 10-tool MCP handler).
- **`gdocs-tui`**: RTT-style editorial Ratatui 0.30 TUI (`GDOCS_ACTIONS` registry, `which-key` leader popups, pane zoom, `$EDITOR` handoff, `Shift+Y` confirmation modal, `-p` / `--pager` ANSI printer, mouse & Korean 2-beolsik IME).
- **`gdocs-cli`**: Thin `clap` v4 entry point routing subcommands, direct URL/ID shortcuts, TUI, HTTP server, and MCP server.

### Data & Control Flow

```mermaid
flowchart LR
    subgraph Auth["Credentials & Public Access"]
        PKCE["OAuth 2.0 PKCE<br/>(--oauth-file / --oauth)"]
        ADC["gcloud ADC<br/>(--adc)"]
        SA["Service Account JWT<br/>(--service-account)"]
        KR["OS Keychain<br/>(keyring + 0600 fallback)"]
        PUB["Zero-Login Public Reader<br/>(Docs export / Drive file)"]
        PKCE --> KR
        ADC --> KR
        SA --> KR
    end

    subgraph Upstream["Google APIs & Public Endpoints"]
        API["Google Docs API v1<br/>Google Drive API v3"]
        WEB["docs.google.com/export<br/>drive.google.com/uc"]
    end

    subgraph Local["Local Core (google-core + gdocs-core)"]
        SVC["GdocsService<br/>Parser + UTF-16 Edit Engine"]
        DB[("SQLite WAL + FTS5<br/>per-account cache<br/>+ CJK LIKE fallback")]
        SVC <--> DB
    end

    subgraph Surfaces["Single Binary (gdocs)"]
        TUI["Editorial TUI<br/>(Ratatui 0.30 + DEC 2026)"]
        CLI["Scriptable CLI<br/>(--json / -p / --pager)"]
        HTTP["Local HTTP JSON API<br/>(127.0.0.1:8794)"]
        MCP["MCP Server<br/>(JSON-RPC 2.0 stdio + HTTP POST /mcp, 11 tools)"]
    end

    KR --> API
    PUB --> WEB
    API <--> SVC
    WEB --> SVC
    SVC --> TUI
    SVC --> CLI
    SVC --> HTTP
    SVC --> MCP
```

---

## 2. Measured Footprint & Performance Characteristics

We strictly separate **directly measured codebase/build properties** from **architectural runtime invariants** and provide reproducible commands to measure binary size, RSS, and CPU on your own machine.

### Measured Codebase Structure

Measured directly against `crates/*/src/**/*.rs` in this repository:

| Crate | Source Files | Source LOC | Max File LOC | Key Boundary |
| :--- | ---: | ---: | ---: | :--- |
| `google-core` | 11 | 3,670 | 612 | `#![forbid(unsafe_code)]`, shared auth/HTTP/SQLite/MCP |
| `gdocs-core` | 13 | 5,221 | 645 | `#![forbid(unsafe_code)]`, zero UI dependencies |
| `gdocs-tui` | 18 | 6,588 | 695 | `#![forbid(unsafe_code)]`, Ratatui 0.30 editorial UI |
| `gdocs-cli` | 4 | 1,577 | 684 | `#![forbid(unsafe_code)]`, thin `clap` CLI |

- **Strict `< 700 LOC` file ceiling**: Every Rust source file in the workspace is kept under 700 lines to keep diffs reviewable and compilation units modular.
- **Release build configuration** (`Cargo.toml`): `opt-level = "s"`, `lto = "fat"`, `codegen-units = 1`, `panic = "abort"`, `strip = "symbols"`, with `rustls` (no OpenSSL dependency) and bundled SQLite (`rusqlite` `bundled`).
- **Linux binary portability**: Release builds target GLIBC `<= 2.28` via `cargo-zigbuild` and are verified against AlmaLinux 8 in `.github/workflows/release.yml`.

### Architectural Runtime Properties

- **Idle CPU = `0.0%` (zero periodic wakeup)**: `gdocs-tui/src/runner.rs` uses `bitefoundry_tui_chrome::EventReader` on a dedicated blocking OS thread feeding an `mpsc::Receiver<Event>`. When `dirty == false` and no UI timer (such as a `which-key` leader expiry) is active, `next_loop_deadline` returns `None` and the event loop executes a true blocking `event_rx.recv()` with zero polling timers. This invariant is covered by unit tests (`idle_state_returns_none_deadline_for_zero_wakeup_block`).
- **Bounded input & render pacing**:
  - `FramePacer` enforces a `10ms` minimum inter-frame interval (100 fps cap) so rapid scroll/hover bursts coalesce rather than flooding the terminal emulator.
  - Event draining uses dual caps (`BATCH_TIME_CAP = 16ms`, `BATCH_EVENT_CAP = 4096`) and collapses consecutive `MouseEventKind::Moved` storms into the latest pointer position without starving rendering.
- **Browser Google Docs comparison (architectural)**: A browser tab running Google Docs loads a Chromium renderer process, JavaScript bundle, canvas/DOM layout engine, and persistent collaboration channel. `gdocs` runs a single native process with no browser runtime, renders directly to terminal cells on demand, caches parsed Markdown/headings in local SQLite WAL, and blocks in the OS kernel while idle.

### Reproducible Local Measurement Commands

Run these commands on your target platform to measure exact binary size, startup latency, and idle CPU/RSS:

```bash
# 1. Release binary size
cargo build --release -p gdocs-cli --locked
ls -lh target/release/gdocs

# 2. Cold CLI demo list latency (JSON)
hyperfine --warmup 3 './target/release/gdocs --demo list -j'

# 3. Idle TUI CPU & RSS (Linux/macOS: launch `gdocs --demo` in one terminal, inspect in another)
ps -o pid,pcpu,rss,comm -p "$(pgrep -n gdocs)"
```

---

## 3. Core Design Tradeoffs

### UTF-16 Surrogate-Pair Index Math & Optimistic Locking vs. Naive Text Replacement

Google Docs API v1 indexes document bodies in **UTF-16 code units**, not UTF-8 byte offsets or Unicode scalar values (`char` count). A Korean Hangul syllable (`한`) occupies 3 UTF-8 bytes and 1 UTF-16 code unit; a supplementary emoji (`🚀`) occupies 4 UTF-8 bytes and 2 UTF-16 code units (a surrogate pair). Naive string indexing corrupts non-ASCII documents or splits surrogate pairs.

`crates/gdocs-core/src/edit.rs` enforces five invariants on every mutation:
1. All ranges are computed via `utf16_len` (`str::encode_utf16().count()`).
2. Delete ranges are clamped via `clamp_delete_end(end, body_end_utf16)` so Google Docs' mandatory trailing segment newline (`body_end_utf16 - 1`) is never deleted (which the Docs API rejects with HTTP 400).
3. Every `batchUpdate` payload sets `writeControl.requiredRevisionId` from the read snapshot (or caller-provided `--prev-revision-id`), preventing silent last-write-wins clobbering when another collaborator edited the doc concurrently.
4. `replace_doc_section` and `replace_doc_text` strictly require `match_count == 1`; zero or ambiguous multiple matches fail locally before any network write.
5. `--dry-run` / `dry_run: true` generates a real line-level unified diff and exact `batchUpdate` request array locally with zero remote writes.

**Tradeoff**: Editing via Markdown/plain-text spans does not preserve arbitrary rich-text inline styling inside a replaced span, in exchange for deterministic, auditable, corruption-free programmatic edits.

### Shared `google-core` Workspace Crate for Upcoming `gsheets` & `gdrive`

Authentication, keyring storage, URL/ID resolution (`docId`, `spreadsheetId`, `gid`, `tab`), rate-limit/retry HTTP transport, SQLite WAL storage (schema v1 already defines `drive_files`, `doc_snapshots`, `sheet_tabs`, and `drive_fts`), and the JSON-RPC 2.0 stdio MCP server live in `crates/google-core`.

**Tradeoff**: Slightly more upfront abstraction than a single-crate `gdocs` binary, in exchange for sharing security-critical auth, storage, and MCP protocol logic verbatim across planned `@bitefoundry/gsheets` and `@bitefoundry/gdrive` binaries.

### `panic = "abort"` + Panic-Safe `TerminalGuard` Restore

Release builds enable `panic = "abort"` (eliminating unwind tables for smaller binaries). Because abort skips stack unwinding and `Drop` impls during a panic, `gdocs-tui/src/runner.rs` registers an idempotent `install_panic_hook()` *before* entering raw mode. On panic, the hook directly emits raw escape sequences to end DEC Mode 2026 (`?2026l`), show the cursor, disable mouse capture, leave the alternate screen, disable raw mode, and restore Windows ConPTY QuickEdit mode before aborting. Normal exits rely on RAII `Drop` on `TerminalGuard`.

**Tradeoff**: Aborting processes cannot be caught by `catch_unwind`, so all recoverable errors flow through typed `Result` / `GoogleError` instead of panics (`#![cfg_attr(not(test), deny(clippy::unwrap_used))]`).

### Embedded SQLite WAL + FTS5 vs. External Search Index

`GoogleStorage` opens one SQLite database per account in WAL mode with an `fts5(..., tokenize = 'unicode61')` virtual table (`drive_fts`). Because `unicode61` tokenizes on word boundaries and struggles with 1–2 character Korean/CJK substrings, short or CJK queries automatically fall back to escaped `LIKE` queries against cached titles and Markdown bodies.

**Tradeoff**: Searches only cover previously synced/opened documents unless `--remote` / `remote: true` is passed to query Drive directly, in exchange for sub-millisecond offline search with zero external daemon or service setup.

### Zero-Login Public Docs & Drive Export Fallback

Passing any "Anyone with the link can view" Google Docs URL (`docs.google.com/document/d/...`) or shared text/Markdown Drive URL (`drive.google.com/file/d/...`) works without signing in. `crates/gdocs-core/src/public_export.rs` fetches `/document/d/{id}/export?format=md` (falling back to Drive file download on HTTP 400 non-native docs, capped at 10 MiB), normalizes macOS decomposed Hangul (`NFD → NFC`) via `compose_hangul_nfd`, and parses headings/links into the same `DocDetail` model used by authenticated API reads.

**Tradeoff**: Public export is read-only and does not expose Google Drive comments or revision IDs for editing, in exchange for eliminating the OAuth setup barrier for public specs, RFCs, and notes.

---

## 4. Explicit Non-Goals

- **No real-time collaborative CRDT cursor presence**: `gdocs` does not maintain a live Google Docs operational-transform session or render remote collaborator cursors. Concurrency is handled via snapshot reads and `requiredRevisionId` optimistic locking.
- **No WYSIWYG pixel-identical layout or font cloning**: Documents are rendered as clean editorial Markdown with a navigable heading outline and tab switcher, not paginated print previews with custom fonts or positioned drawings.
- **No background auto-updater daemon**: `gdocs` never spawns a background service or checks for updates silently on startup. Self-updates only run when the user explicitly invokes `gdocs update [--check] [--force]`.
- **No telemetry, analytics, or crash reporting**: `gdocs` makes zero network requests except to Google APIs/export endpoints you query (or GitHub Releases when you explicitly run `gdocs update`).

---

## 5. Security & Privacy Model

- **Zero telemetry**: No tracking IDs, analytics beacons, or background phone-home calls exist anywhere in the workspace.
- **Credential storage**: OAuth tokens are stored in the OS keychain via `keyring` (Windows Credential Manager, macOS Keychain, Linux Secret Service under service `bitefoundry-google`), falling back to a `0600`-permission file only when no OS keyring backend is available. Corporate root CAs are supported via `--ca-cert`.
- **Hardened loopback HTTP API (`127.0.0.1:8794`)**:
  - Defaults to `127.0.0.1:8794` (`DEFAULT_SERVE_BIND` / `DEFAULT_SERVE_PORT`).
  - Generates a 32-byte cryptographically random per-session Bearer token on stderr when `--token` is omitted (constant-time comparison on every non-`/health` route). `--allow-keyless` is strictly restricted to loopback; non-loopback binds without `--token` are refused at startup.
  - Rejects non-loopback `Host` headers (DNS rebinding protection) and foreign browser `Origin` or `Sec-Fetch-Site: cross-site` requests with HTTP `403`.
- **Read-only hard lock (`--read-only`)**: Enforced at the service, HTTP router (`403 Forbidden`), MCP server (`isError: true`), and TUI (`$EDITOR` disabled with a read-only toast) layers. OAuth login also supports `--readonly` to request read-only Google Docs & Drive scopes at the token-grant level.
- **Destructive remote write confirmation (`Shift+Y`)**: After editing a document in `$EDITOR` (`e`), pushing back to Google Docs opens a `ConfirmFriction::DestructiveUppercaseY` modal showing blast-radius metadata (document ID, revision ID, added/removed line counts). Muscle-memory `Enter` and lowercase `y` are ignored; only explicit `Shift+Y` (or Korean `Shift+ㅛ`) dispatches the `batchUpdate`, and `Esc` / `Ctrl+C` cancels without quitting.
- **Code & supply-chain hardening**:
  - `#![forbid(unsafe_code)]` and `#![cfg_attr(not(test), deny(clippy::unwrap_used))]` across every crate root.
  - `cargo-auditable` embeds compressed dependency SBOM metadata into every release binary.
  - Release artifacts carry GitHub SLSA Build Provenance attestations (`actions/attest-build-provenance`) alongside `SHA256SUMS.txt`, and npm packages publish via OIDC Trusted Publishing (`--provenance`).
  - Dependencies are audited with `cargo-deny` (`advisories`, `licenses`, `sources`) and `cargo-machete`.
  - All GitHub Actions workflows pin actions to full 40-character commit SHAs with minimal `permissions`, verified by `actionlint`, `pinact`, and `zizmor` (`persona: "pedantic"`).

---

## 6. Terminal Compatibility Contract

- **OSC 11 auto light/dark detection**: On startup with the default `editorial-auto` theme, `gdocs` probes terminal background luminance via OSC 11 *before* entering raw mode (with a bounded timeout) and selects `editorial-light` or `editorial-dark`. Non-TTY, `--demo`, and `NO_COLOR` environments skip probing and resolve deterministically to `editorial-light`.
- **DEC Mode 2026 synchronized frames**: Every TUI frame wraps terminal writes in `CSI ? 2026 h` / `CSI ? 2026 l` via `draw_synchronized` to prevent tearing on modern emulators (Ghostty, Kitty, WezTerm, Alacritty, Windows Terminal, iTerm2) while degrading gracefully on terminals that ignore the private mode.
- **4-tier color quantization**: Themes quantize cleanly across `TrueColor` (24-bit RGB) → `Ansi256` → `Ansi16` → `NoColor`, with zero `Modifier::DIM` usage (avoiding unreadable faint text on light backgrounds). Setting `NO_COLOR=1` or piping `-p` / `--print` to a non-TTY guarantees zero `\x1b` escape bytes.
- **7-bit ASCII icon degradation**: Passing `--no-nerd-fonts`, setting `BITEFOUNDRY_ASCII=1`, or running under `TERM=dumb` switches `IconSet` to `ASCII_ICONS` (`[D]`, `*`, `->`, `[x]`, `[ ]`, `@`, `+`), avoiding tofu/missing-glyph boxes on minimal fonts or serial/SSH consoles.
- **Windows ConPTY & AltGr safety**:
  - `is_actionable_key` filters out `KeyEventKind::Release` emitted by Windows ConPTY/crossterm so navigation and modals never double-step.
  - `printable_text_char` preserves Windows AltGr (`Ctrl+Alt` + non-alphanumeric symbol such as `@`, `€`, `\`) in Search and Command Palette inputs.
  - `TerminalGuard` manages ConPTY QuickEdit mode on enter/exit/panic so mouse drags select text inside `gdocs` rather than freezing stdout.
- **Korean 2-beolsik IME normalization**: Command-mode keys normalize Hangul 2-beolsik jamo to their physical QWERTY keycaps—including shifted jamo (`Shift+ㅓ` → `J`, `Shift+ㅏ` → `K`, `Shift+ㅋ` → `Z`, `Shift+ㅛ` → `Y`) and unshifted shortcuts (`ㅋ` → `z`, `ㅎ` → `g`, `ㅛ` → `y`, `ㄷ` → `e`, `ㅂ` → `q`, `ㅊ` → `c`, `ㄱ` → `r`, `ㅐ` → `o`)—while keeping text inputs (Search, Command Palette) in native Korean.
