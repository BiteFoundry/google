# Agent & Contributor Guidelines

Guidelines for humans and coding agents working in `BiteFoundry/google`.

## Architecture

Unidirectional crate DAG (zero circular dependencies):

```text
google-core  <--  gdocs-core  <--  gdocs-cli
```

- `crates/google-core`: shared Google Workspace foundation (config, OAuth PKCE/ADC/Service Account auth, keyring + `0600` fallback, universal URL/ID/`gid`/`tab` resolver, resilient HTTP client, SQLite WAL + FTS5/CJK LIKE storage, reusable JSON-RPC 2.0 stdio MCP server).
- `crates/gdocs-core`: Google Docs product library (Docs API v1 + Drive v3 client, multi-tab Markdown/heading parser, UTF-16 safe edit engine, local sync, demo fixtures, HTTP API, MCP tools, `rtt`-style editorial TUI).
- `crates/gdocs-cli`: thin CLI binary (`gdocs`).

## Local verification (run before committing)

```sh
cargo fmt --all -- --check
cargo check --locked --all-targets
cargo check --locked --no-default-features --all-targets
cargo clippy --all-targets -- -D warnings
cargo clippy --no-default-features --all-targets -- -D warnings
INSTA_UPDATE=no cargo nextest run --all-targets
cargo test --doc
```

## Repo hygiene rules

- **Toolchain**: pinned via `rust-toolchain.toml` (`1.99.1`). Do not bypass `cargo fmt` or add crate-wide `#![allow(...)]`.
- **Shared crates**: check `BiteFoundry/bitefoundry-kit` (`CATALOG.md`) before writing any shared runtime, TUI chrome, mouse, theme, SQLite, HTTP, or MCP helper; do not copy helpers from other apps.
- **Safety & lints**: every library/binary root must enforce `#![cfg_attr(not(test), deny(clippy::unwrap_used))]`, and `google-core` / `gdocs-core` must enforce `#![forbid(unsafe_code)]`.
- **File size**: keep every source file under 700 LOC; split into submodules before crossing that limit.
- **Dependencies**: keep per-crate `Cargo.toml` lean; unused crates fail `cargo machete`, and advisories/licenses/sources are enforced by `cargo deny` (`deny.toml`). Use `time` instead of `chrono`.
- **Workflows**: pin all GitHub Actions to full 40-character commit SHAs with version comments and minimal `permissions`. Verified by `.github/workflows/workflow-security.yml`.
- **Commits**: use Conventional Commits (`feat:`, `fix:`, `perf:`, `refactor:`, `test:`, `docs:`, `ci:`, `chore:`) so `git-cliff` (`cliff.toml`) generates accurate changelogs.
- **Scope**: keep changes focused; avoid bundling unrelated refactors with bug fixes.
