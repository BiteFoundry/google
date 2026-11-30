//! Interactive terminal event loop (`run_tui`) with pre-raw-mode OSC 11 probing,
//! DEC Mode 2026 synchronized rendering, `?1003h` hover capture, `Alt+M` live toggle,
//! panic-safe teardown, zero-wakeup OS-blocking [`EventReader`], [`FramePacer`] 100fps
//! coalescing, and dual-bounded event batching.

mod bootstrap;
mod effects;

use std::io;
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, TryRecvError};
use std::sync::Arc;
use std::time::{Duration, Instant};

use anyhow::Result;
use bitefoundry_tui_chrome::{
    draw_synchronized, event_invalidates_hitmap, install_panic_hook, next_loop_deadline,
    open_resilient_terminal, EventReader, FramePacer, SafeCursorBackend, TermEventBacklog,
    TerminalGuard, TerminalOptions, BATCH_EVENT_CAP, BATCH_TIME_CAP, WHICH_KEY_TIMEOUT,
};
use gdocs_core::{DocDetail, GdocsService};
use google_core::resolve_config_dir;
use ratatui::backend::CrosstermBackend;
use ratatui::buffer::Buffer;
use ratatui::crossterm::event::Event;
use ratatui::Terminal;

pub(super) type TuiTerminal = Terminal<SafeCursorBackend<CrosstermBackend<io::Stdout>>>;

use self::bootstrap::bootstrap_tui_state;
use self::effects::{dispatch_side_effects, TerminalContext};
use crate::action::{handle_key_event, handle_mouse_event, handle_paste_event};
use crate::render::render;
use crate::state::TuiState;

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
    let mut state = bootstrap_tui_state(config, service.as_deref(), config_dir.as_deref()).await;

    // Install idempotent panic hook that restores ?2026l, cursor, mouse, alt-screen & ConPTY QuickEdit.
    install_panic_hook();

    let mut guard = TerminalGuard::enter_with_options(TerminalOptions::default())?;
    let mut terminal = open_resilient_terminal(io::stdout())?;
    terminal.clear()?;
    let (event_reader, event_rx) = EventReader::spawn_channel()?;

    let mut pacer = FramePacer::default();
    let mut dirty = true;
    let mut last_buffer: Option<Buffer> = None;
    let mut backlog = TermEventBacklog::new();

    while !state.should_quit {
        render_frame_pass(
            &mut terminal,
            &mut state,
            &mut pacer,
            &mut dirty,
            &mut last_buffer,
        )?;

        let mut term = TerminalContext {
            terminal: &mut terminal,
            guard: &mut guard,
            event_reader: &event_reader,
        };
        if dispatch_side_effects(
            &mut state,
            service.as_deref(),
            config_dir.as_deref(),
            &mut term,
            &mut dirty,
        )
        .await
        {
            continue;
        }

        match wait_for_next_batch(&event_rx, &mut state, &pacer, &mut backlog, &mut dirty) {
            LoopWait::Process => {}
            LoopWait::Continue => continue,
            LoopWait::Break => break,
        }

        handle_input_batch(
            &mut state,
            &mut backlog,
            &guard,
            last_buffer.as_ref(),
            &mut dirty,
        );
    }

    Ok(())
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum WaitResult {
    Events,
    Timeout,
    Disconnected,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum LoopWait {
    Process,
    Continue,
    Break,
}

fn render_frame_pass(
    terminal: &mut TuiTerminal,
    state: &mut TuiState,
    pacer: &mut FramePacer,
    dirty: &mut bool,
    last_buffer: &mut Option<Buffer>,
) -> Result<()> {
    if state.expire_leader(Instant::now()) {
        *dirty = true;
    }
    if *dirty {
        let now = Instant::now();
        if pacer.next_render_delay(now).is_none() || has_pending_io(state) {
            if draw_synchronized(terminal, |f| render(f, state))? {
                *last_buffer = Some(terminal.current_buffer_mut().clone());
            }
            pacer.mark_rendered(Instant::now());
            *dirty = false;
        }
    }
    Ok(())
}

fn wait_for_next_batch(
    event_rx: &Receiver<Event>,
    state: &mut TuiState,
    pacer: &FramePacer,
    backlog: &mut TermEventBacklog,
    dirty: &mut bool,
) -> LoopWait {
    // Wait cleanly for next terminal event (true infinite OS block when idle -> 0.0% CPU).
    if !backlog.is_empty() {
        if *dirty {
            let dl = compute_loop_deadline(true, pacer, ui_timer_deadline(state), Instant::now());
            if let Some(wait) = dl.map(|d| d.saturating_duration_since(Instant::now())) {
                if !wait.is_zero() {
                    match event_rx.recv_timeout(wait) {
                        Ok(ev) => backlog.push(ev),
                        Err(RecvTimeoutError::Timeout) => {}
                        Err(RecvTimeoutError::Disconnected) => return LoopWait::Break,
                    }
                }
            }
            return LoopWait::Continue;
        }
        return LoopWait::Process;
    }

    let deadline = compute_loop_deadline(*dirty, pacer, ui_timer_deadline(state), Instant::now());
    match wait_into_backlog(event_rx, deadline, backlog, BATCH_TIME_CAP, BATCH_EVENT_CAP) {
        WaitResult::Events => LoopWait::Process,
        WaitResult::Timeout => {
            if state.expire_leader(Instant::now()) {
                *dirty = true;
            }
            LoopWait::Continue
        }
        WaitResult::Disconnected => LoopWait::Break,
    }
}

fn handle_input_batch(
    state: &mut TuiState,
    backlog: &mut TermEventBacklog,
    guard: &TerminalGuard,
    last_buffer: Option<&Buffer>,
    dirty: &mut bool,
) {
    let now = Instant::now();
    for ev in backlog.drain_batch(BATCH_EVENT_CAP, BATCH_TIME_CAP) {
        handle_input_event(state, ev, guard, last_buffer, now, dirty);
        if state.should_quit {
            break;
        }
    }
}

fn handle_input_event(
    state: &mut TuiState,
    ev: Event,
    guard: &TerminalGuard,
    last_buffer: Option<&Buffer>,
    now: Instant,
    dirty: &mut bool,
) {
    if event_invalidates_hitmap(&ev) {
        *dirty = true;
    }
    match ev {
        Event::Key(key) => {
            let out = handle_key_event(state, key);
            apply_outcome(out, guard, dirty);
        }
        Event::Paste(text) => {
            let out = handle_paste_event(state, &text);
            apply_outcome(out, guard, dirty);
        }
        Event::Mouse(mouse) => {
            let out = handle_mouse_event(state, mouse, last_buffer, now);
            apply_outcome(out, guard, dirty);
        }
        _ => {}
    }
}

fn has_pending_io(state: &TuiState) -> bool {
    state.pending_refresh
        || state.pending_doc_load.is_some()
        || state.pending_search_query.is_some()
        || state.pending_external_edit
        || state.pending_push_edit.is_some()
}

fn ui_timer_deadline(state: &TuiState) -> Option<Instant> {
    state.leader.map(|l| l.expiry(WHICH_KEY_TIMEOUT))
}

fn compute_loop_deadline(
    dirty: bool,
    pacer: &FramePacer,
    ui_deadline: Option<Instant>,
    now: Instant,
) -> Option<Instant> {
    let pacer_deadline = dirty.then(|| pacer.next_render_deadline(now).unwrap_or(now));
    next_loop_deadline(
        false,
        Duration::ZERO,
        None,
        ui_deadline,
        pacer_deadline,
        None,
        now,
    )
}

fn wait_into_backlog(
    event_rx: &Receiver<Event>,
    deadline: Option<Instant>,
    backlog: &mut TermEventBacklog,
    time_cap: Duration,
    event_cap: usize,
) -> WaitResult {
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

    let batch_start = Instant::now();
    backlog.push(first);
    let mut drained = 1usize;
    while drained < event_cap && batch_start.elapsed() < time_cap {
        match event_rx.try_recv() {
            Ok(ev) => {
                backlog.push(ev);
                drained += 1;
            }
            Err(_) => break,
        }
    }
    WaitResult::Events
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

    fn mouse_ev(kind: MouseEventKind, column: u16, row: u16) -> Event {
        Event::Mouse(MouseEvent {
            kind,
            column,
            row,
            modifiers: KeyModifiers::NONE,
        })
    }

    #[test]
    fn compute_loop_deadline_handles_idle_pacer_and_leader_timers() {
        let mut pacer = FramePacer::default();
        let mut state = TuiState::new_demo("editorial-light", None);
        let t0 = Instant::now();

        assert_eq!(ui_timer_deadline(&state), None);
        assert_eq!(compute_loop_deadline(false, &pacer, None, t0), None);

        pacer.mark_rendered(t0);
        assert_eq!(compute_loop_deadline(false, &pacer, None, t0), None);

        state.leader = Some(bitefoundry_tui_chrome::LeaderState::new('g', t0));
        assert_eq!(ui_timer_deadline(&state), Some(t0 + WHICH_KEY_TIMEOUT));

        let toast_expiry = t0 + Duration::from_millis(250);
        assert_eq!(
            compute_loop_deadline(false, &pacer, Some(toast_expiry), t0),
            Some(toast_expiry)
        );
        assert_eq!(
            compute_loop_deadline(true, &pacer, Some(toast_expiry), t0),
            Some(t0 + FRAME_MIN_INTERVAL)
        );
        let urgent = t0 + Duration::from_millis(3);
        assert_eq!(
            compute_loop_deadline(true, &pacer, Some(urgent), t0),
            Some(urgent)
        );
        let t_past = t0 + FRAME_MIN_INTERVAL + Duration::from_millis(2);
        assert_eq!(
            compute_loop_deadline(true, &pacer, None, t_past),
            Some(t_past)
        );
    }

    #[test]
    fn wait_into_backlog_caps_storms_splits_hitmap_boundaries_and_disconnects() {
        let (tx, rx) = mpsc::channel();
        let mut backlog = TermEventBacklog::new();

        assert_eq!(
            wait_into_backlog(&rx, Some(Instant::now()), &mut backlog, BATCH_TIME_CAP, 64),
            WaitResult::Timeout
        );
        assert_eq!(
            wait_into_backlog(
                &rx,
                Some(Instant::now() + Duration::from_millis(5)),
                &mut backlog,
                BATCH_TIME_CAP,
                64
            ),
            WaitResult::Timeout
        );

        // Hover storm capped at 64 drained events and coalesced in place.
        for i in 0..200u16 {
            tx.send(mouse_ev(MouseEventKind::Moved, i, 5)).unwrap();
        }
        assert_eq!(
            wait_into_backlog(&rx, None, &mut backlog, BATCH_TIME_CAP, 64),
            WaitResult::Events
        );
        assert_eq!(
            backlog.drain_batch(64, BATCH_TIME_CAP),
            vec![mouse_ev(MouseEventKind::Moved, 63, 5)]
        );
        while rx.try_recv().is_ok() {}

        // Hitmap-invalidating clicks and resizes split batches cleanly.
        let click = mouse_ev(MouseEventKind::Down(MouseButton::Left), 10, 4);
        let key = Event::Key(KeyEvent::new(KeyCode::Char('j'), KeyModifiers::NONE));
        let resize = Event::Resize(120, 40);
        tx.send(mouse_ev(MouseEventKind::Moved, 1, 1)).unwrap();
        tx.send(mouse_ev(MouseEventKind::Moved, 2, 2)).unwrap();
        tx.send(click.clone()).unwrap();
        tx.send(key.clone()).unwrap();
        tx.send(resize.clone()).unwrap();

        assert_eq!(
            wait_into_backlog(&rx, None, &mut backlog, BATCH_TIME_CAP, BATCH_EVENT_CAP),
            WaitResult::Events
        );
        assert_eq!(
            backlog.drain_batch(BATCH_EVENT_CAP, BATCH_TIME_CAP),
            vec![mouse_ev(MouseEventKind::Moved, 2, 2), click]
        );
        assert_eq!(
            backlog.drain_batch(BATCH_EVENT_CAP, BATCH_TIME_CAP),
            vec![key]
        );
        assert_eq!(
            backlog.drain_batch(BATCH_EVENT_CAP, BATCH_TIME_CAP),
            vec![resize]
        );
        assert!(backlog.is_empty());

        drop(tx);
        assert_eq!(
            wait_into_backlog(&rx, None, &mut backlog, BATCH_TIME_CAP, BATCH_EVENT_CAP),
            WaitResult::Disconnected
        );
        assert_eq!(
            wait_into_backlog(
                &rx,
                Some(Instant::now()),
                &mut backlog,
                BATCH_TIME_CAP,
                BATCH_EVENT_CAP
            ),
            WaitResult::Disconnected
        );
    }
}
