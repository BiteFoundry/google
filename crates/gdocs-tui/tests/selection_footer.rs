//! Persistent mouse-up reader selection (explicit `Ctrl+C` / `y` copy, `Esc` / click / overlay /
//! document-switch clear, edge auto-scroll offscreen copy) and clickable footer keycap hints.

use std::time::Instant;

use gdocs_tui::{
    handle_key_event, handle_mouse_event, render, ActionOutcome, ButtonId, FocusPane,
    GdocsActionId, HitTarget, OverlayState, TuiState,
};
use ratatui::backend::TestBackend;
use ratatui::buffer::Buffer;
use ratatui::crossterm::event::{
    KeyCode, KeyEvent, KeyModifiers, MouseButton, MouseEvent, MouseEventKind,
};
use ratatui::layout::Rect;
use ratatui::style::Modifier;
use ratatui::Terminal;
use unicode_width::UnicodeWidthStr;

const DOWN: MouseEventKind = MouseEventKind::Down(MouseButton::Left);
const DRAG: MouseEventKind = MouseEventKind::Drag(MouseButton::Left);
const UP: MouseEventKind = MouseEventKind::Up(MouseButton::Left);

fn draw(state: &mut TuiState, width: u16, height: u16) -> Buffer {
    let mut terminal = Terminal::new(TestBackend::new(width, height)).expect("test terminal");
    terminal.draw(|f| render(f, state)).expect("render frame");
    terminal.backend().buffer().clone()
}

fn press(state: &mut TuiState, code: KeyCode, modifiers: KeyModifiers) -> ActionOutcome {
    handle_key_event(state, KeyEvent::new(code, modifiers))
}

fn ctrl_c(state: &mut TuiState) -> ActionOutcome {
    press(state, KeyCode::Char('c'), KeyModifiers::CONTROL)
}

fn mouse(state: &mut TuiState, kind: MouseEventKind, column: u16, row: u16) -> ActionOutcome {
    let ev = MouseEvent {
        kind,
        column,
        row,
        modifiers: KeyModifiers::NONE,
    };
    handle_mouse_event(state, ev, Instant::now())
}

fn reader_body(state: &TuiState) -> Rect {
    state
        .hitmap
        .find_rect(|t| matches!(t, HitTarget::ReaderBody(_)))
        .expect("reader body hit rect")
}

/// Visible text inside `area` on row `y`, stepping by display width over wide glyphs.
fn row_text(buf: &Buffer, area: Rect, y: u16) -> String {
    let mut out = String::new();
    let mut x = area.x;
    while x < area.right() {
        let sym = buf[(x, y)].symbol();
        out.push_str(sym);
        x += u16::try_from(UnicodeWidthStr::width(sym))
            .unwrap_or(1)
            .max(1);
    }
    out
}

/// Drags from `from` to `to` inside the reader, rendering in between like the event loop.
fn select(state: &mut TuiState, from: (u16, u16), to: (u16, u16)) {
    mouse(state, DOWN, from.0, from.1);
    let drag = mouse(state, DRAG, to.0, to.1);
    assert!(drag.dirty && state.drag_selection.is_active());
    let _ = draw(state, 120, 36);
    let up = mouse(state, UP, to.0, to.1);
    assert_eq!(up.copied_text, None, "mouse-up must never auto-copy");
    assert!(state.drag_selection.has_selection());
}

#[test]
fn mouse_up_keeps_selection_until_explicit_copy_or_clear() {
    let mut state = TuiState::new_demo("editorial-light", None);
    let buf = draw(&mut state, 120, 36);
    let body = reader_body(&state);
    let (from, to) = ((body.x, body.y), (body.x + 20, body.y + 2));

    select(&mut state, from, to);
    assert!(state.pending_osc52.is_none());

    // The highlight stays fixed after release, and ordinary keys keep the selection.
    let after = draw(&mut state, 120, 36);
    assert!(after[(body.x + 3, body.y)]
        .modifier
        .contains(Modifier::REVERSED));
    press(&mut state, KeyCode::Tab, KeyModifiers::NONE);
    assert!(state.drag_selection.has_selection());

    // `Ctrl+C` copies (clipboard + OSC 52 + toast) instead of quitting.
    let out = ctrl_c(&mut state);
    assert!(!state.should_quit);
    let copied = out.copied_text.expect("Ctrl+C copies the selection");
    assert_eq!(copied.split('\n').count(), 3);
    assert_eq!(
        copied.split('\n').next().map(str::trim),
        Some(row_text(&buf, body, body.y).trim())
    );
    let osc52 = state.pending_osc52.as_deref().expect("OSC 52 emitted");
    assert!(osc52.starts_with("\x1b]52;c;"));
    assert!(state
        .toast
        .as_deref()
        .is_some_and(|t| t.starts_with("Copied")));
    assert!(state.drag_selection.has_selection());

    // `y` copies the same text instead of starting the yank leader chord.
    let yank = press(&mut state, KeyCode::Char('y'), KeyModifiers::NONE);
    assert_eq!(yank.copied_text.as_deref(), Some(copied.as_str()));
    assert!(state.leader.is_none());

    // `Esc` clears the selection and is consumed (zoom stays).
    state.zoomed_pane = Some(FocusPane::Reader);
    press(&mut state, KeyCode::Esc, KeyModifiers::NONE);
    assert!(!state.drag_selection.has_selection());
    assert_eq!(state.zoomed_pane, Some(FocusPane::Reader));
    state.zoomed_pane = None;
    let _ = draw(&mut state, 120, 36);

    // A new plain click (padding column, never a link) clears a committed selection.
    select(&mut state, from, to);
    mouse(&mut state, DOWN, body.x, body.y + 4);
    mouse(&mut state, UP, body.x, body.y + 4);
    assert!(!state.drag_selection.has_selection() && !state.drag_selection.is_active());

    // Clicking an inline link inside the reader clears it too.
    let link = (body.y..body.bottom())
        .flat_map(|y| (body.x..body.right()).map(move |x| (x, y)))
        .find(|&(x, y)| state.link_hits.hit(x, y).is_some())
        .expect("demo reader shows a link");
    select(&mut state, from, to);
    mouse(&mut state, DOWN, link.0, link.1);
    assert!(state.pending_open_url.is_some());
    assert!(!state.drag_selection.has_selection());
    state.pending_open_url = None;

    // Opening an overlay or switching documents clears it as well.
    select(&mut state, from, to);
    press(&mut state, KeyCode::Char('/'), KeyModifiers::NONE);
    assert!(matches!(state.overlay, OverlayState::Search { .. }));
    assert!(!state.drag_selection.has_selection());
    press(&mut state, KeyCode::Esc, KeyModifiers::NONE);
    let _ = draw(&mut state, 120, 36);
    select(&mut state, from, to);
    state.select_doc(1);
    assert!(!state.drag_selection.has_selection());

    // Without a selection `Ctrl+C` still quits.
    ctrl_c(&mut state);
    assert!(state.should_quit);
}

#[test]
fn edge_drag_auto_scrolls_and_copies_offscreen_lines() {
    let (w, h) = (120, 20);
    let mut state = TuiState::new_demo("editorial-light", None);
    let mut buf = draw(&mut state, w, h);
    let body = reader_body(&state);
    assert!(state.metrics.reader_content_len > state.metrics.reader_viewport_rows + 4);
    let first = row_text(&buf, body, body.y);

    mouse(&mut state, DOWN, body.x, body.y);
    mouse(&mut state, DRAG, body.x + 10, body.bottom() - 1);
    assert!(state.drag_selection.is_active());
    buf = draw(&mut state, w, h);

    // Dragging past the bottom edge scrolls the reader one line per drag event.
    for _ in 0..4 {
        mouse(&mut state, DRAG, body.x + 10, body.bottom());
        buf = draw(&mut state, w, h);
    }
    assert_eq!(state.reader_scroll, 4);
    let last = row_text(&buf, body, body.bottom() - 1);
    mouse(&mut state, UP, body.x + 10, body.bottom());
    assert!(state.drag_selection.has_selection());

    // Wheel-scrolling away keeps the committed selection (projected to the new offset).
    mouse(&mut state, MouseEventKind::ScrollUp, body.x + 3, body.y + 1);
    let _ = draw(&mut state, w, h);
    assert_eq!(state.reader_scroll, 1);
    assert!(state.drag_selection.has_selection());

    let copied = ctrl_c(&mut state).copied_text.expect("offscreen copy");
    let lines: Vec<&str> = copied.split('\n').collect();
    assert_eq!(lines.len(), usize::from(body.height) + 4);
    assert_eq!(
        lines[0].trim(),
        first.trim(),
        "scrolled-off first line kept"
    );
    let tail = lines.last().map(|l| l.trim()).unwrap_or_default();
    assert!(last.trim().starts_with(tail), "last={last:?} tail={tail:?}");
    assert!(!state.should_quit);
}

#[test]
fn main_footer_keycap_hints_are_clickable() {
    let mut state = TuiState::new_demo("editorial-light", None);
    let buf = draw(&mut state, 120, 36);
    let hint = |state: &TuiState, id: GdocsActionId| {
        state
            .hitmap
            .find_rect(|t| *t == HitTarget::Action(id))
            .expect("clickable footer hint")
    };
    for id in [
        GdocsActionId::Search,
        GdocsActionId::CommandPalette,
        GdocsActionId::OpenInBrowser,
        GdocsActionId::ToggleComments,
        GdocsActionId::Quit,
    ] {
        assert_eq!(hint(&state, id).y, 35, "{id:?} hint sits on the footer row");
    }
    let search = hint(&state, GdocsActionId::Search);
    assert_eq!(row_text(&buf, search, search.y), "/ Search");
    assert_eq!(
        row_text(&buf, hint(&state, GdocsActionId::Quit), 35),
        "q Quit"
    );

    mouse(&mut state, DOWN, search.x, search.y);
    assert!(matches!(state.overlay, OverlayState::Search { .. }));
    press(&mut state, KeyCode::Esc, KeyModifiers::NONE);

    let _ = draw(&mut state, 120, 36);
    let palette = hint(&state, GdocsActionId::CommandPalette);
    mouse(&mut state, DOWN, palette.x + 1, palette.y);
    assert!(matches!(state.overlay, OverlayState::CommandPalette { .. }));
    press(&mut state, KeyCode::Esc, KeyModifiers::NONE);

    let _ = draw(&mut state, 120, 36);
    let shown = state.show_comments;
    let comments = hint(&state, GdocsActionId::ToggleComments);
    mouse(&mut state, DOWN, comments.right() - 1, comments.y);
    assert_ne!(state.show_comments, shown);

    let _ = draw(&mut state, 120, 36);
    let quit = hint(&state, GdocsActionId::Quit);
    mouse(&mut state, DOWN, quit.x, quit.y);
    assert!(state.should_quit);
}

#[test]
fn onboarding_footer_ctrl_t_theme_demo_and_quit_are_clickable() {
    let footer_hint = |state: &TuiState, target: HitTarget| {
        state
            .hitmap
            .entries()
            .iter()
            .find(|(r, t)| r.y == 35 && *t == target)
            .map(|(r, _)| *r)
            .expect("clickable onboarding footer hint")
    };
    let theme_target = HitTarget::Button(ButtonId::OpenThemePicker);
    let demo_target = HitTarget::Button(ButtonId::LaunchDemo);

    let mut state = TuiState::new_onboarding("editorial-light", None);
    let buf = draw(&mut state, 120, 36);
    let theme = footer_hint(&state, theme_target);
    assert_eq!(row_text(&buf, theme, 35), "Ctrl+T Theme");
    mouse(&mut state, DOWN, theme.x + 2, theme.y);
    assert!(matches!(state.overlay, OverlayState::ThemePicker(_)));
    press(&mut state, KeyCode::Esc, KeyModifiers::NONE);
    assert!(!state.overlay.is_open());

    let buf = draw(&mut state, 120, 36);
    let demo = footer_hint(&state, demo_target);
    assert_eq!(row_text(&buf, demo, 35), "d Demo");
    mouse(&mut state, DOWN, demo.x, demo.y);
    assert!(!state.onboarding && state.demo_mode);

    let mut state = TuiState::new_onboarding("editorial-light", None);
    let _ = draw(&mut state, 120, 36);
    let quit = footer_hint(&state, HitTarget::Action(GdocsActionId::Quit));
    mouse(&mut state, DOWN, quit.x, quit.y);
    assert!(state.should_quit);
}
