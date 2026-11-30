//! Interactive terminal event loop (`run_tui`) with pre-raw-mode OSC 11 probing,
//! DEC Mode 2026 synchronized rendering, `?1003h` hover capture, `Alt+M` live toggle,
//! panic-safe teardown, zero-wakeup OS-blocking [`EventReader`], [`FramePacer`] 100fps
//! coalescing, and dual-bounded event batching.

use std::io::{self, Write};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, TryRecvError};
use std::sync::Arc;
use std::time::{Duration, Instant};

use anyhow::Result;
use bitefoundry_theme::{discover_app_themes, probe_terminal_brightness, DEFAULT_OSC11_TIMEOUT};
use bitefoundry_tui_chrome::{
    coalesce_pushed_event, draw_synchronized, earliest_deadline, edit_text_in_external_editor,
    install_panic_hook, run_with_suspended_tui, EventReader, FramePacer, IconSet, TerminalGuard,
    BATCH_EVENT_CAP, BATCH_TIME_CAP, WHICH_KEY_TIMEOUT,
};
use gdocs_core::{DocDetail, DocSummary, GdocsService, ParseOptions, GOOGLE_DOC_MIME};
use google_core::{resolve_config_dir, GoogleConfig};
use ratatui::backend::CrosstermBackend;
use ratatui::buffer::Buffer;
use ratatui::crossterm::event::Event;
use ratatui::Terminal;

use crate::action::{handle_key_event, handle_mouse_event};
use crate::palette::THEME_EDITORIAL_AUTO;
use crate::render::render;
use crate::state::{build_edit_confirm, OverlayState, TuiState};

/// Launch options passed from `gdocs-cli` into [`run_tui`].
#[derive(Debug, Clone, Default)]
pub struct TuiLaunchConfig {
    pub demo: bool,
    pub account: Option<String>,
    pub theme: Option<String>,
    pub read_only: bool,
    pub no_nerd_fonts: bool,
    pub initial_doc: Option<DocDetail>,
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

    state.icons = IconSet::resolve(config.no_nerd_fonts);
    state.read_only = config.read_only
        || state.demo_mode
        || state.onboarding
        || service
            .as_ref()
            .is_none_or(|s| s.is_readonly() || s.is_public() || s.is_demo());

    // Install idempotent panic hook that restores ?2026l, cursor, mouse, alt-screen & ConPTY QuickEdit.
    install_panic_hook();

    let mut guard = TerminalGuard::enter(true, false)?;
    let backend = CrosstermBackend::new(io::stdout());
    let mut terminal = Terminal::new(backend)?;
    terminal.clear()?;
    let (event_reader, event_rx) = EventReader::spawn_channel()?;

    let mut pacer = FramePacer::default();
    let mut dirty = true;
    let mut last_buffer: Option<Buffer> = None;
    let mut batch = Vec::with_capacity(64);

    while !state.should_quit {
        if state.expire_leader(Instant::now()) {
            dirty = true;
        }
        if dirty {
            let now = Instant::now();
            if pacer.next_render_delay(now).is_none() || has_pending_io(&state) {
                if draw_synchronized(&mut terminal, |f| render(f, &mut state))? {
                    last_buffer = Some(terminal.current_buffer_mut().clone());
                }
                pacer.mark_rendered(Instant::now());
                dirty = false;
            }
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
        if state.pending_external_edit {
            state.pending_external_edit = false;
            if let Some(doc) = state.active_doc.clone() {
                if state.is_edit_read_only() {
                    state.toast = Some(
                        "Read-only mode: sign in and disable --read-only to edit in $EDITOR"
                            .to_string(),
                    );
                } else {
                    match run_with_suspended_tui(
                        &mut terminal,
                        &mut guard,
                        Some(&event_reader),
                        || edit_text_in_external_editor(&doc.markdown, "md"),
                    ) {
                        Ok(Some(updated)) => {
                            state.pending_confirm = Some(build_edit_confirm(&doc, updated));
                            state.toast = None;
                        }
                        Ok(None) => {
                            state.toast = Some("No changes in $EDITOR".to_string());
                        }
                        Err(err) => {
                            state.toast = Some(format!("$EDITOR failed: {err}"));
                        }
                    }
                }
            }
            dirty = true;
            continue;
        }
        if let Some(edit) = state.pending_push_edit.take() {
            if let Some(svc) = service.as_ref() {
                match svc
                    .replace_doc_markdown(
                        &edit.doc_id,
                        edit.tab_id.as_deref(),
                        &edit.updated_markdown,
                        Some(&edit.prev_revision_id),
                        false,
                    )
                    .await
                {
                    Ok(res) => {
                        state.pending_doc_load = Some((edit.doc_id, edit.tab_id));
                        state.toast = Some(format!("Pushed edit: {}", res.summary));
                    }
                    Err(err) => {
                        state.toast = Some(format!("Push failed: {err}"));
                    }
                }
            } else {
                state.toast =
                    Some("Cannot push edit: no live Google service connected".to_string());
            }
            dirty = true;
            continue;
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

        // Wait cleanly for next terminal event (true infinite OS block when idle -> 0.0% CPU).
        let deadline = next_loop_deadline(dirty, &pacer, ui_timer_deadline(&state), Instant::now());
        match wait_and_drain_batch(&event_rx, deadline, &mut batch) {
            WaitResult::Events => {}
            WaitResult::Timeout => {
                if state.expire_leader(Instant::now()) {
                    dirty = true;
                }
                continue;
            }
            WaitResult::Disconnected => break,
        }

        let now = Instant::now();
        for ev in batch.drain(..) {
            match ev {
                Event::Resize(_, _) => {
                    dirty = true;
                }
                Event::Key(key) => {
                    let out = handle_key_event(&mut state, key);
                    apply_outcome(out, &guard, &mut dirty);
                }
                Event::Mouse(mouse) => {
                    let out = handle_mouse_event(&mut state, mouse, last_buffer.as_ref(), now);
                    apply_outcome(out, &guard, &mut dirty);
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

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum WaitResult {
    Events,
    Timeout,
    Disconnected,
}

fn has_pending_io(state: &TuiState) -> bool {
    state.pending_refresh
        || state.pending_doc_load.is_some()
        || state.pending_search_query.is_some()
        || state.pending_external_edit
        || state.pending_push_edit.is_some()
}

/// Returns the next UI timer deadline (`which-key` leader expiry), or `None` when
/// no timer is active so idle states perform a true infinite OS block (0.0% CPU).
fn ui_timer_deadline(state: &TuiState) -> Option<Instant> {
    state.leader.map(|l| l.expiry(WHICH_KEY_TIMEOUT))
}

/// Computes the earliest wakeup deadline for the event loop, or `None` when completely idle.
///
/// When `dirty` is `true` and [`FramePacer`] is already ready (`next_render_deadline` is `None`),
/// returns `Some(now)` so the loop never enters an infinite blocking `recv()` with a pending frame.
fn next_loop_deadline(
    dirty: bool,
    pacer: &FramePacer,
    ui_deadline: Option<Instant>,
    now: Instant,
) -> Option<Instant> {
    let render_deadline = if dirty {
        Some(pacer.next_render_deadline(now).unwrap_or(now))
    } else {
        None
    };
    earliest_deadline(render_deadline, ui_deadline)
}

fn wait_and_drain_batch(
    event_rx: &Receiver<Event>,
    deadline: Option<Instant>,
    batch: &mut Vec<Event>,
) -> WaitResult {
    batch.clear();

    let first = match deadline {
        None => match event_rx.recv() {
            Ok(ev) => ev,
            Err(mpsc::RecvError) => return WaitResult::Disconnected,
        },
        Some(dl) => {
            let wait = dl.saturating_duration_since(Instant::now());
            if wait.is_zero() {
                match event_rx.try_recv() {
                    Ok(ev) => ev,
                    Err(TryRecvError::Empty) => return WaitResult::Timeout,
                    Err(TryRecvError::Disconnected) => return WaitResult::Disconnected,
                }
            } else {
                match event_rx.recv_timeout(wait) {
                    Ok(ev) => ev,
                    Err(RecvTimeoutError::Timeout) => return WaitResult::Timeout,
                    Err(RecvTimeoutError::Disconnected) => return WaitResult::Disconnected,
                }
            }
        }
    };

    drain_batch_with_first(event_rx, first, batch, BATCH_TIME_CAP, BATCH_EVENT_CAP);
    WaitResult::Events
}

/// Drains immediately available events from `event_rx` starting with `first`, coalescing
/// consecutive `MouseEventKind::Moved` storms while enforcing both `time_cap` and `event_cap`
/// across all drained events (including coalesced ones) so event storms never starve rendering.
fn drain_batch_with_first(
    event_rx: &Receiver<Event>,
    first: Event,
    batch: &mut Vec<Event>,
    time_cap: Duration,
    event_cap: usize,
) -> usize {
    let batch_start = Instant::now();
    coalesce_pushed_event(batch, first);
    let mut drained = 1usize;

    while drained < event_cap && batch_start.elapsed() < time_cap {
        match event_rx.try_recv() {
            Ok(ev) => {
                coalesce_pushed_event(batch, ev);
                drained += 1;
            }
            Err(_) => break,
        }
    }

    drained
}

fn apply_outcome(out: crate::action::ActionOutcome, guard: &TerminalGuard, dirty: &mut bool) {
    if out.dirty {
        *dirty = true;
    }
    if let Some(enabled) = out.toggle_mouse_capture {
        let _ = guard.set_mouse_capture(enabled);
    }
    if let Some(text) = out.copied_text {
        if let Ok(mut cb) = arboard::Clipboard::new() {
            let _ = cb.set_text(text);
        }
    }
}

#[cfg(test)]
mod tests {
    use bitefoundry_tui_chrome::FRAME_MIN_INTERVAL;
    use ratatui::crossterm::event::{
        KeyCode, KeyEvent, KeyModifiers, MouseButton, MouseEvent, MouseEventKind,
    };

    use super::*;

    fn mouse_move(col: u16, row: u16) -> Event {
        Event::Mouse(MouseEvent {
            kind: MouseEventKind::Moved,
            column: col,
            row,
            modifiers: KeyModifiers::NONE,
        })
    }

    fn mouse_click(col: u16, row: u16) -> Event {
        Event::Mouse(MouseEvent {
            kind: MouseEventKind::Down(MouseButton::Left),
            column: col,
            row,
            modifiers: KeyModifiers::NONE,
        })
    }

    #[test]
    fn idle_state_returns_none_deadline_for_zero_wakeup_block() {
        let mut pacer = FramePacer::default();
        let state = TuiState::new_demo("editorial-light", None);
        let now = Instant::now();

        assert_eq!(ui_timer_deadline(&state), None);
        assert_eq!(
            next_loop_deadline(false, &pacer, ui_timer_deadline(&state), now),
            None
        );

        // Even right after a render, a clean UI with no timer must return None.
        pacer.mark_rendered(now);
        assert_eq!(next_loop_deadline(false, &pacer, None, now), None);

        // Active which-key leader returns exact expiry deadline without polling.
        let mut with_leader = state;
        with_leader.leader = Some(bitefoundry_tui_chrome::LeaderState::new('g', now));
        assert_eq!(
            ui_timer_deadline(&with_leader),
            Some(now + WHICH_KEY_TIMEOUT)
        );
    }

    #[test]
    fn next_loop_deadline_combines_pacer_and_ui_timer_deadlines() {
        let mut pacer = FramePacer::default();
        let t0 = Instant::now();
        pacer.mark_rendered(t0);

        // Clean UI with an active toast/timer expiry returns that expiry.
        let toast_expiry = t0 + Duration::from_millis(250);
        assert_eq!(
            next_loop_deadline(false, &pacer, Some(toast_expiry), t0),
            Some(toast_expiry)
        );

        // Dirty UI within the pacer window chooses the earlier of pacer vs toast expiry.
        let pacer_dl = t0 + FRAME_MIN_INTERVAL;
        assert_eq!(
            next_loop_deadline(true, &pacer, Some(toast_expiry), t0),
            Some(pacer_dl)
        );

        let urgent_expiry = t0 + Duration::from_millis(3);
        assert_eq!(
            next_loop_deadline(true, &pacer, Some(urgent_expiry), t0),
            Some(urgent_expiry)
        );

        // Dirty UI after the pacer interval has elapsed returns Some(now), never None.
        let t_past = t0 + FRAME_MIN_INTERVAL + Duration::from_millis(2);
        assert_eq!(next_loop_deadline(true, &pacer, None, t_past), Some(t_past));
    }

    #[test]
    fn dual_bounded_batch_caps_hover_storms_and_coalesces_moves() {
        let (tx, rx) = mpsc::channel();
        // Queue more hover events than the configured event cap so coalescing is exercised
        // alongside the hard drained-event cap.
        let total = 200usize;
        let cap = 64usize;
        for i in 0..total {
            tx.send(mouse_move(i as u16, 5)).unwrap();
        }

        let first = rx.recv().unwrap();
        let mut batch = Vec::new();
        let drained = drain_batch_with_first(&rx, first, &mut batch, BATCH_TIME_CAP, cap);

        // Cap counted every drained event (including coalesced moves), preventing render starvation.
        assert_eq!(drained, cap);
        assert_eq!(batch, vec![mouse_move((cap - 1) as u16, 5)]);

        // Remaining events stay queued for the next frame.
        let mut remaining = 0;
        while rx.try_recv().is_ok() {
            remaining += 1;
        }
        assert_eq!(remaining, total - cap);
    }

    #[test]
    fn wait_and_drain_batch_handles_events_timeout_and_disconnect() {
        let (tx, rx) = mpsc::channel();
        let mut batch = Vec::new();

        // Expired deadline on empty channel returns Timeout immediately.
        let past = Instant::now();
        assert_eq!(
            wait_and_drain_batch(&rx, Some(past), &mut batch),
            WaitResult::Timeout
        );
        assert!(batch.is_empty());

        // Short future deadline times out cleanly.
        let soon = Instant::now() + Duration::from_millis(5);
        assert_eq!(
            wait_and_drain_batch(&rx, Some(soon), &mut batch),
            WaitResult::Timeout
        );

        // Coalesces consecutive moves while preserving click, key, and resize events.
        let click = mouse_click(10, 4);
        let key = Event::Key(KeyEvent::new(KeyCode::Char('j'), KeyModifiers::NONE));
        let resize = Event::Resize(120, 40);
        tx.send(mouse_move(1, 1)).unwrap();
        tx.send(mouse_move(2, 2)).unwrap();
        tx.send(click.clone()).unwrap();
        tx.send(key.clone()).unwrap();
        tx.send(resize.clone()).unwrap();

        assert_eq!(
            wait_and_drain_batch(&rx, None, &mut batch),
            WaitResult::Events
        );
        assert_eq!(batch, vec![mouse_move(2, 2), click, key, resize]);

        // Disconnected sender exits cleanly on both blocking and timed waits.
        drop(tx);
        assert_eq!(
            wait_and_drain_batch(&rx, None, &mut batch),
            WaitResult::Disconnected
        );
        assert_eq!(
            wait_and_drain_batch(&rx, Some(Instant::now()), &mut batch),
            WaitResult::Disconnected
        );
    }
}
