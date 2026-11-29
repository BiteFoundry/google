//! Interactive terminal event loop (`run_tui`) with pre-raw-mode OSC 11 probing,
//! `?1003h` hover capture, `Alt+M` live toggle, panic-safe teardown, and zero-idle redraws.

use std::io::{self, Write};
use std::sync::Arc;
use std::time::{Duration, Instant};

use anyhow::Result;
use bitefoundry_theme::{discover_app_themes, probe_terminal_brightness, DEFAULT_OSC11_TIMEOUT};
use bitefoundry_tui_mouse::{write_disable_mouse, write_enable_mouse_any};
use crossterm::event::{self, DisableMouseCapture, EnableMouseCapture, Event, MouseEventKind};
use crossterm::terminal::{
    disable_raw_mode, enable_raw_mode, EnterAlternateScreen, LeaveAlternateScreen,
};
use crossterm::ExecutableCommand;
use gdocs_core::{DocDetail, DocSummary, GdocsService, ParseOptions, GOOGLE_DOC_MIME};
use google_core::{resolve_config_dir, GoogleConfig};
use ratatui::backend::CrosstermBackend;
use ratatui::buffer::Buffer;
use ratatui::Terminal;

use crate::action::{handle_key_event, handle_mouse_event};
use crate::palette::THEME_EDITORIAL_AUTO;
use crate::render::render;
use crate::state::{OverlayState, TuiState};

/// Launch options passed from `gdocs-cli` into [`run_tui`].
#[derive(Debug, Clone, Default)]
pub struct TuiLaunchConfig {
    pub demo: bool,
    pub account: Option<String>,
    pub theme: Option<String>,
    pub read_only: bool,
    pub initial_doc: Option<DocDetail>,
}

/// RAII guard guaranteeing terminal restoration on normal exit, error, or unwind.
struct TerminalGuard;

impl TerminalGuard {
    fn enter() -> Result<Self> {
        enable_raw_mode()?;
        let mut stdout = io::stdout();
        stdout.execute(EnterAlternateScreen)?;
        stdout.execute(EnableMouseCapture)?;
        write_enable_mouse_any(&mut stdout)?;
        Ok(Self)
    }
}

impl Drop for TerminalGuard {
    fn drop(&mut self) {
        restore_terminal_best_effort();
    }
}

fn restore_terminal_best_effort() {
    let mut stdout = io::stdout();
    let _ = write_disable_mouse(&mut stdout);
    let _ = stdout.execute(DisableMouseCapture);
    let _ = stdout.execute(LeaveAlternateScreen);
    let _ = stdout.flush();
    let _ = disable_raw_mode();
}

/// Runs the interactive `gdocs` TUI event loop.
///
/// - Calls `probe_terminal_brightness` **before** entering raw mode whenever the requested
///   theme is `"editorial-auto"` (default), deterministically falling back to `"editorial-light"`
///   in `--demo` or non-TTY contexts.
/// - Shows the frameless Onboarding screen if `service` is `None` and `!config.demo`.
pub async fn run_tui(config: TuiLaunchConfig, service: Option<Arc<GdocsService>>) -> Result<()> {
    let config_dir = resolve_config_dir().ok();
    let saved_cfg = config_dir
        .as_deref()
        .and_then(|d| GoogleConfig::load(d).ok())
        .unwrap_or_default();

    let requested_theme = config
        .theme
        .as_deref()
        .unwrap_or(saved_cfg.theme.as_str())
        .trim()
        .to_string();
    let effective_theme = if requested_theme.is_empty() {
        THEME_EDITORIAL_AUTO.to_string()
    } else {
        requested_theme
    };

    // Pre-raw-mode OSC 11 background brightness probe (returns immediately in non-TTY / NO_COLOR).
    let probed_brightness = if effective_theme.eq_ignore_ascii_case(THEME_EDITORIAL_AUTO)
        || effective_theme.eq_ignore_ascii_case("auto")
    {
        probe_terminal_brightness(DEFAULT_OSC11_TIMEOUT)
    } else {
        None
    };

    // Build initial TuiState (before entering raw mode so async bootstrap errors stay readable).
    let mut state = if config.demo {
        let mut demo_state = TuiState::new_demo(&effective_theme, probed_brightness);
        if let Some(initial) = config.initial_doc {
            if let Some(pos) = demo_state
                .docs
                .iter()
                .position(|d| d.doc_id == initial.doc_id)
            {
                demo_state.active_doc_idx = pos;
            }
            demo_state.active_tab_idx = initial
                .tabs
                .iter()
                .position(|t| t.tab_id == initial.tab_id)
                .unwrap_or(0);
            demo_state.active_doc = Some(initial);
        }
        demo_state
    } else if let Some(svc) = service.as_ref() {
        let catalog = config_dir
            .as_deref()
            .map(discover_app_themes)
            .unwrap_or_else(crate::palette::EditorialPalette::builtin_catalog);
        let account_label = svc
            .status()
            .map(|s| s.account)
            .unwrap_or_else(|_| saved_cfg.active_account.clone());
        let (mut docs, initial_toast) = match svc.list_docs(None, false, None, 50).await {
            Ok(docs) => (docs, None),
            Err(err) => (Vec::new(), Some(format!("Sync failed: {err}"))),
        };
        let (active_doc, active_doc_idx, active_tab_idx, comments, doc_toast) =
            if let Some(initial) = config.initial_doc {
                let idx = if let Some(pos) = docs.iter().position(|d| d.doc_id == initial.doc_id) {
                    pos
                } else {
                    docs.insert(
                        0,
                        DocSummary {
                            doc_id: initial.doc_id.clone(),
                            title: initial.title.clone(),
                            mime_type: GOOGLE_DOC_MIME.to_string(),
                            modified_time: None,
                            parent_id: None,
                            web_view_link: initial.web_view_link.clone(),
                            owners: Vec::new(),
                            starred: false,
                        },
                    );
                    0
                };
                let tab_idx = initial
                    .tabs
                    .iter()
                    .position(|t| t.tab_id == initial.tab_id)
                    .unwrap_or(0);
                let cmts = svc
                    .list_comments(&initial.doc_id, false)
                    .await
                    .unwrap_or_default();
                (Some(initial), idx, tab_idx, cmts, None)
            } else if let Some(first) = docs.first() {
                let opts = ParseOptions {
                    full: true,
                    ..ParseOptions::default()
                };
                match svc.get_doc(&first.doc_id, &opts).await {
                    Ok(detail) => {
                        let tab_idx = detail
                            .tabs
                            .iter()
                            .position(|t| t.tab_id == detail.tab_id)
                            .unwrap_or(0);
                        let cmts = svc
                            .list_comments(&first.doc_id, false)
                            .await
                            .unwrap_or_default();
                        (Some(detail), 0, tab_idx, cmts, None)
                    }
                    Err(err) => (None, 0, 0, Vec::new(), Some(format!("Load failed: {err}"))),
                }
            } else {
                (None, 0, 0, Vec::new(), None)
            };
        let mut live = TuiState::new_live(
            account_label,
            docs,
            active_doc,
            comments,
            &effective_theme,
            catalog,
            probed_brightness,
        );
        live.active_doc_idx = active_doc_idx;
        live.active_tab_idx = active_tab_idx;
        live.toast = initial_toast.or(doc_toast);
        live
    } else {
        TuiState::new_onboarding(&effective_theme, probed_brightness)
    };

    // Install panic hook that cleans up raw mode & alternate screen before printing panic details.
    let prev_hook = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        restore_terminal_best_effort();
        prev_hook(info);
    }));

    let _guard = TerminalGuard::enter()?;
    let backend = CrosstermBackend::new(io::stdout());
    let mut terminal = Terminal::new(backend)?;
    terminal.clear()?;

    let mut dirty = true;
    let mut last_buffer: Option<Buffer> = None;

    while !state.should_quit {
        if dirty {
            terminal.draw(|f| render(f, &mut state))?;
            last_buffer = Some(terminal.current_buffer_mut().clone());
            dirty = false;
        }

        // Handle pending side effects produced by keyboard/mouse actions.
        if let Some(osc52) = state.pending_osc52.take() {
            let mut stdout = io::stdout();
            let _ = stdout.write_all(osc52.as_bytes());
            let _ = stdout.flush();
        }
        if let Some(url) = state.pending_open_url.take() {
            let _ = open::that(&url);
        }
        if let Some(theme_id) = state.pending_theme_save.take() {
            if let Some(dir) = config_dir.as_deref() {
                if let Ok(mut cfg) = GoogleConfig::load(dir) {
                    cfg.theme = theme_id;
                    let _ = cfg.save(dir);
                }
            }
        }
        if state.pending_refresh {
            state.pending_refresh = false;
            if state.demo_mode {
                state.load_demo_workspace();
                state.toast = Some(format!("Refreshed {} docs", state.docs.len()));
            } else if let Some(svc) = service.as_ref() {
                let prev_doc_id = state.active_doc.as_ref().map(|d| d.doc_id.clone());
                let prev_tab_id = state.active_doc.as_ref().map(|d| d.tab_id.clone());
                match svc.list_docs(None, false, None, 50).await {
                    Ok(docs) => {
                        let count = docs.len();
                        let next_idx = prev_doc_id
                            .as_deref()
                            .and_then(|id| docs.iter().position(|d| d.doc_id == id))
                            .unwrap_or(0);
                        let (active_doc, comments) = if let Some(target) = docs.get(next_idx) {
                            let same_doc = prev_doc_id.as_deref() == Some(target.doc_id.as_str());
                            let opts = ParseOptions {
                                tab: if same_doc { prev_tab_id } else { None },
                                full: true,
                                ..ParseOptions::default()
                            };
                            let detail = svc.get_doc(&target.doc_id, &opts).await.ok();
                            let cmts = svc
                                .list_comments(&target.doc_id, false)
                                .await
                                .unwrap_or_default();
                            (detail, cmts)
                        } else {
                            (None, Vec::new())
                        };
                        state.docs = docs;
                        state.active_doc_idx = next_idx;
                        state.active_tab_idx = active_doc
                            .as_ref()
                            .and_then(|d| d.tabs.iter().position(|t| t.tab_id == d.tab_id))
                            .unwrap_or(0);
                        state.active_doc = active_doc;
                        state.comments = comments;
                        state.active_section_idx = 0;
                        state.active_comment_idx = 0;
                        state.comments_scroll = 0;
                        state.clamp_scrolls();
                        state.toast = Some(format!("Refreshed {count} docs"));
                    }
                    Err(err) => {
                        state.toast = Some(format!("Sync failed: {err}"));
                    }
                }
            }
            dirty = true;
            continue;
        }
        if let Some((doc_id, tab_id)) = state.pending_doc_load.take() {
            if let Some(svc) = service.as_ref() {
                let opts = ParseOptions {
                    tab: tab_id,
                    full: true,
                    ..ParseOptions::default()
                };
                match svc.get_doc(&doc_id, &opts).await {
                    Ok(detail) => {
                        state.active_tab_idx = detail
                            .tabs
                            .iter()
                            .position(|t| t.tab_id == detail.tab_id)
                            .unwrap_or(0);
                        state.active_doc = Some(detail);
                        state.comments =
                            svc.list_comments(&doc_id, false).await.unwrap_or_default();
                        state.toast = None;
                    }
                    Err(err) => {
                        state.toast = Some(format!("Load failed: {err}"));
                    }
                }
                dirty = true;
                continue;
            }
        }
        if let Some(query) = state.pending_search_query.take() {
            if let Some(svc) = service.as_ref() {
                if let Ok(hits) = svc.search_docs(&query, false, 20).await {
                    if let OverlayState::Search {
                        hits: ref mut slot,
                        ref mut selected,
                        ..
                    } = state.overlay
                    {
                        *slot = hits;
                        *selected = 0;
                        dirty = true;
                    }
                }
            }
        }

        // Wait cleanly for next terminal event (zero idle CPU!).
        if !event::poll(Duration::from_millis(50))? {
            continue;
        }

        let first = event::read()?;
        let mut batch = vec![first];
        // Drain queued events and coalesce consecutive `MouseEventKind::Moved` storms.
        while event::poll(Duration::from_millis(0))? {
            let ev = event::read()?;
            if matches!(
                ev,
                Event::Mouse(crossterm::event::MouseEvent {
                    kind: MouseEventKind::Moved,
                    ..
                })
            ) && matches!(
                batch.last(),
                Some(Event::Mouse(crossterm::event::MouseEvent {
                    kind: MouseEventKind::Moved,
                    ..
                }))
            ) {
                if let Some(last) = batch.last_mut() {
                    *last = ev;
                }
            } else {
                batch.push(ev);
            }
        }

        let now = Instant::now();
        for ev in batch {
            match ev {
                Event::Resize(_, _) => {
                    dirty = true;
                }
                Event::Key(key) => {
                    let out = handle_key_event(&mut state, key);
                    apply_outcome(out, &mut dirty);
                }
                Event::Mouse(mouse) => {
                    let out = handle_mouse_event(&mut state, mouse, last_buffer.as_ref(), now);
                    apply_outcome(out, &mut dirty);
                }
                _ => {}
            }
            if state.should_quit {
                break;
            }
        }
    }

    Ok(())
}

fn apply_outcome(out: crate::action::ActionOutcome, dirty: &mut bool) {
    if out.dirty {
        *dirty = true;
    }
    if let Some(enabled) = out.toggle_mouse_capture {
        let mut stdout = io::stdout();
        if enabled {
            let _ = stdout.execute(EnableMouseCapture);
            let _ = write_enable_mouse_any(&mut stdout);
        } else {
            let _ = write_disable_mouse(&mut stdout);
            let _ = stdout.execute(DisableMouseCapture);
        }
    }
    if let Some(text) = out.copied_text {
        if let Ok(mut cb) = arboard::Clipboard::new() {
            let _ = cb.set_text(text);
        }
    }
}
