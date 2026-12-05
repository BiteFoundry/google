//! Deterministic `insta` snapshot tests (6 frames) and full mouse/IME/overlay integration tests
//! for `gdocs-tui`.

use std::time::{Duration, Instant};

use gdocs_tui::{
    handle_key_event, handle_mouse_event, render, DividerId, FocusPane, HitTarget, OverlayState,
    TuiState,
};
use ratatui::backend::TestBackend;
use ratatui::buffer::Buffer;
use ratatui::crossterm::event::{
    KeyCode, KeyEvent, KeyEventKind, KeyEventState, KeyModifiers, MouseButton, MouseEvent,
    MouseEventKind,
};
use ratatui::Terminal;
use unicode_width::UnicodeWidthStr;

fn draw_to_buffer(state: &mut TuiState, width: u16, height: u16) -> Buffer {
    let backend = TestBackend::new(width, height);
    let mut terminal = Terminal::new(backend).expect("test terminal");
    terminal.draw(|f| render(f, state)).expect("render frame");
    terminal.backend().buffer().clone()
}

fn buffer_to_text(buf: &Buffer) -> String {
    let area = buf.area;
    let mut out = String::new();
    for y in area.y..area.bottom() {
        let mut x = area.x;
        let mut line = String::new();
        while x < area.right() {
            let sym = buf[(x, y)].symbol();
            let w = UnicodeWidthStr::width(sym);
            if sym.is_empty() {
                line.push(' ');
                x += 1;
            } else {
                line.push_str(sym);
                x += u16::try_from(w).unwrap_or(1).max(1);
            }
        }
        out.push_str(line.trim_end());
        out.push('\n');
    }
    out
}

fn key(code: KeyCode, modifiers: KeyModifiers) -> KeyEvent {
    KeyEvent::new(code, modifiers)
}

fn mouse(kind: MouseEventKind, column: u16, row: u16) -> MouseEvent {
    MouseEvent {
        kind,
        column,
        row,
        modifiers: KeyModifiers::NONE,
    }
}

#[test]
fn outline_wheel_scrolls_only_the_outline_in_split_and_zoomed_layouts() {
    for zoomed_pane in [None, Some(FocusPane::Outline)] {
        let mut state = TuiState::new_demo("editorial-light", None);
        state.docs = vec![state.docs[0].clone(); 12];
        state.docs_scroll = 2;
        let sections = &mut state.active_doc.as_mut().unwrap().sections;
        *sections = vec![sections[0].clone(); 32];
        sections[3].heading = "Scrolled heading".to_string();
        state.zoomed_pane = zoomed_pane;
        draw_to_buffer(&mut state, 120, 14);
        let outline = state.metrics.outline_area;
        assert!(outline.height > 1);

        let scroll = |state: &mut TuiState, kind| {
            handle_mouse_event(state, mouse(kind, outline.x, outline.y + 1), Instant::now());
        };
        scroll(&mut state, MouseEventKind::ScrollDown);
        assert_eq!(state.outline_scroll, 3);
        assert_eq!(state.docs_scroll, 2);

        let buf = draw_to_buffer(&mut state, 120, 14);
        assert!(buffer_to_text(&buf).contains("Scrolled heading"));
        let first_row = state
            .hitmap
            .find_rect(|t| *t == HitTarget::SectionRow(3))
            .unwrap();
        assert_eq!(first_row.y, outline.y + 1);

        scroll(&mut state, MouseEventKind::ScrollUp);
        assert_eq!(state.outline_scroll, 0);
        assert_eq!(state.docs_scroll, 2);

        state.outline_scroll = usize::MAX;
        draw_to_buffer(&mut state, 120, 14);
        assert_eq!(state.outline_scroll, 32 - usize::from(outline.height - 1));
    }
}

// =============================================================================
// 6 Deterministic `insta` Visual Snapshots (Pure LF via `.gitattributes`)
// =============================================================================

#[test]
fn snapshot_01_wide_demo_editorial_light() {
    let mut state = TuiState::new_demo("editorial-auto", None);
    assert_eq!(state.palette.resolved_id, "editorial-light");
    let buf = draw_to_buffer(&mut state, 120, 36);
    insta::assert_snapshot!("01_wide_demo_editorial_light", buffer_to_text(&buf));
}

#[test]
fn snapshot_02_wide_demo_editorial_dark() {
    let mut state = TuiState::new_demo("editorial-dark", None);
    assert_eq!(state.palette.resolved_id, "editorial-dark");
    let buf = draw_to_buffer(&mut state, 120, 36);
    insta::assert_snapshot!("02_wide_demo_editorial_dark", buffer_to_text(&buf));
}

#[test]
fn snapshot_03_narrow_demo_responsive_72x24() {
    let mut state = TuiState::new_demo("editorial-light", None);
    let buf = draw_to_buffer(&mut state, 72, 24);
    assert!(state.metrics.narrow_mode);
    insta::assert_snapshot!("03_narrow_demo_responsive_72x24", buffer_to_text(&buf));
}

#[test]
fn comments_focus_is_visible_at_80x24() {
    let mut state = TuiState::new_demo("editorial-light", None);
    draw_to_buffer(&mut state, 80, 24);
    for (keycode, focus) in [
        (KeyCode::Char('c'), FocusPane::Comments),
        (KeyCode::Tab, FocusPane::Reader),
        (KeyCode::Tab, FocusPane::Comments),
        (KeyCode::Char('c'), FocusPane::Reader),
        (KeyCode::Char('g'), FocusPane::Reader),
        (KeyCode::Char('c'), FocusPane::Comments),
    ] {
        handle_key_event(&mut state, key(keycode, KeyModifiers::NONE));
        draw_to_buffer(&mut state, 80, 24);
        assert_eq!(state.focus, focus);
        assert_eq!(
            state.metrics.comments_area.height > 0,
            focus == FocusPane::Comments
        );
    }
}

#[test]
fn snapshot_04_comments_open_and_outline_jump() {
    let mut state = TuiState::new_demo("editorial-light", None);
    // Toggle comments open via `c` at 120x24 so content overflows and Outline jump scrolls cleanly
    let _ = draw_to_buffer(&mut state, 120, 24);
    handle_key_event(&mut state, key(KeyCode::Char('c'), KeyModifiers::NONE));
    assert!(state.show_comments);
    let _ = draw_to_buffer(&mut state, 120, 24);
    state.jump_to_section(2);
    assert!(state.reader_scroll > 0);
    let buf = draw_to_buffer(&mut state, 120, 24);
    insta::assert_snapshot!("04_comments_open_and_outline_jump", buffer_to_text(&buf));
}

#[test]
fn snapshot_05_theme_picker_modal_open() {
    let mut state = TuiState::new_demo("editorial-light", None);
    let _ = draw_to_buffer(&mut state, 120, 36);
    handle_key_event(&mut state, key(KeyCode::Char('t'), KeyModifiers::CONTROL));
    assert!(matches!(state.overlay, OverlayState::ThemePicker(_)));
    let buf = draw_to_buffer(&mut state, 120, 36);
    insta::assert_snapshot!("05_theme_picker_modal_open", buffer_to_text(&buf));
}

#[test]
fn snapshot_06_frameless_onboarding_screen() {
    let mut state = TuiState::new_onboarding("editorial-auto", None);
    assert!(state.onboarding);
    let buf = draw_to_buffer(&mut state, 120, 36);
    insta::assert_snapshot!("06_frameless_onboarding_screen", buffer_to_text(&buf));
}

// =============================================================================
// Interactive Behavioral Tests (IME, Mouse, Drag, Dividers, Scrollbar, Links)
// =============================================================================

#[test]
fn korean_2beolsik_ime_shortcuts_work_in_command_mode() {
    let mut state = TuiState::new_demo("editorial-light", None);
    let _ = draw_to_buffer(&mut state, 120, 36);

    // 'ㅊ' -> 'c' toggles comments sidebar
    assert!(!state.show_comments);
    handle_key_event(&mut state, key(KeyCode::Char('ㅊ'), KeyModifiers::NONE));
    assert!(state.show_comments);

    // 'Ctrl+ㅅ' -> 'Ctrl+t' opens Theme Picker
    handle_key_event(&mut state, key(KeyCode::Char('ㅅ'), KeyModifiers::CONTROL));
    assert!(matches!(state.overlay, OverlayState::ThemePicker(_)));
    handle_key_event(&mut state, key(KeyCode::Esc, KeyModifiers::NONE));
    assert!(!state.overlay.is_open());

    // 'Alt+ㅡ' -> 'Alt+m' toggles mouse capture
    let out = handle_key_event(&mut state, key(KeyCode::Char('ㅡ'), KeyModifiers::ALT));
    assert_eq!(out.toggle_mouse_capture, Some(false));
    assert!(!state.hover.capture_enabled);

    // 'ㅂ' -> 'q' quits
    handle_key_event(&mut state, key(KeyCode::Char('ㅂ'), KeyModifiers::NONE));
    assert!(state.should_quit);
}

#[test]
fn theme_picker_mouse_hover_click_cancel_and_confirm() {
    let mut state = TuiState::new_demo("editorial-light", None);
    let _ = draw_to_buffer(&mut state, 120, 36);

    // Open Theme Picker
    handle_key_event(&mut state, key(KeyCode::Char('t'), KeyModifiers::CONTROL));
    let _ = draw_to_buffer(&mut state, 120, 36);
    let t0 = Instant::now();

    // Hover over row 0 ("default")
    let (row0_idx, row0_rect) = state.theme_picker_layout.row_rects[0];
    let mv = handle_mouse_event(
        &mut state,
        mouse(MouseEventKind::Moved, row0_rect.x + 2, row0_rect.y),
        t0,
    );
    assert!(mv.dirty);
    assert_eq!(state.theme_picker_hover, Some(row0_idx));

    // Single-click row 1 ("midnight-dark") -> live preview without closing
    let (_, row1_rect) = state.theme_picker_layout.row_rects[1];
    handle_mouse_event(
        &mut state,
        mouse(
            MouseEventKind::Down(MouseButton::Left),
            row1_rect.x + 2,
            row1_rect.y,
        ),
        t0 + Duration::from_millis(50),
    );
    assert!(matches!(state.overlay, OverlayState::ThemePicker(_)));
    assert_eq!(state.palette.resolved_id, "midnight-dark");

    // Click outside modal -> reverts cleanly back to editorial-light!
    handle_mouse_event(
        &mut state,
        mouse(MouseEventKind::Down(MouseButton::Left), 0, 0),
        t0 + Duration::from_millis(600),
    );
    assert!(!state.overlay.is_open());
    assert_eq!(state.palette.resolved_id, "editorial-light");

    // Re-open, click filter bar -> activates filter typing, then double-click a row to confirm
    handle_key_event(&mut state, key(KeyCode::Char('t'), KeyModifiers::CONTROL));
    let _ = draw_to_buffer(&mut state, 120, 36);
    let filter = state.theme_picker_layout.filter_area;
    handle_mouse_event(
        &mut state,
        mouse(
            MouseEventKind::Down(MouseButton::Left),
            filter.x + 1,
            filter.y,
        ),
        t0 + Duration::from_secs(2),
    );
    if let OverlayState::ThemePicker(ref picker) = state.overlay {
        assert!(picker.filter_active);
    } else {
        panic!("expected ThemePicker open");
    }

    let (_, row2_rect) = state.theme_picker_layout.row_rects[2];
    handle_mouse_event(
        &mut state,
        mouse(
            MouseEventKind::Down(MouseButton::Left),
            row2_rect.x + 2,
            row2_rect.y,
        ),
        t0 + Duration::from_secs(3),
    );
    // Second click on same row confirms & closes!
    handle_mouse_event(
        &mut state,
        mouse(
            MouseEventKind::Down(MouseButton::Left),
            row2_rect.x + 2,
            row2_rect.y,
        ),
        t0 + Duration::from_secs(3) + Duration::from_millis(120),
    );
    assert!(!state.overlay.is_open());
    assert!(state.pending_theme_save.is_some());
}

#[test]
fn drag_selection_persists_and_ctrl_c_copies_korean_text_with_osc52() {
    let mut state = TuiState::new_demo("editorial-light", None);
    let buf = draw_to_buffer(&mut state, 120, 36);
    let reader = state.metrics.reader_area;

    // Locate the row containing Korean text "한글" inside the rendered reader pane
    // (stepping by Unicode display width to skip wide-character continuation cells).
    let mut target_row = None;
    for y in reader.y..reader.bottom() {
        let mut row_txt = String::new();
        let mut x = reader.x;
        while x < reader.right() {
            let sym = buf[(x, y)].symbol();
            let w = UnicodeWidthStr::width(sym);
            row_txt.push_str(sym);
            x += u16::try_from(w).unwrap_or(1).max(1);
        }
        if row_txt.contains("한글") {
            target_row = Some(y);
            break;
        }
    }
    let y = target_row.expect("rendered reader should contain Korean text");
    let t0 = Instant::now();

    handle_mouse_event(
        &mut state,
        mouse(MouseEventKind::Down(MouseButton::Left), reader.x + 2, y),
        t0,
    );
    handle_mouse_event(
        &mut state,
        mouse(
            MouseEventKind::Drag(MouseButton::Left),
            reader.right() - 2,
            y,
        ),
        t0 + Duration::from_millis(30),
    );
    assert!(state.drag_selection.is_active());
    let _ = draw_to_buffer(&mut state, 120, 36);

    // Mouse-up commits a persistent selection without auto-copying.
    let up = handle_mouse_event(
        &mut state,
        mouse(MouseEventKind::Up(MouseButton::Left), reader.right() - 2, y),
        t0 + Duration::from_millis(60),
    );
    assert_eq!(up.copied_text, None);
    assert!(state.drag_selection.has_selection());
    assert!(state.pending_osc52.is_none());

    let out = handle_key_event(&mut state, key(KeyCode::Char('c'), KeyModifiers::CONTROL));
    assert!(!state.should_quit);
    let copied = out.copied_text.expect("expected copied Korean text");
    assert!(copied.contains("한글"), "copied={copied:?}");
    let osc52 = state.pending_osc52.as_deref().expect("expected OSC 52");
    assert!(osc52.starts_with("\x1b]52;c;"));
    assert!(osc52.ends_with('\x07'));
}

#[test]
fn pane_divider_drag_clamps_and_double_click_resets() {
    let mut state = TuiState::new_demo("editorial-light", None);
    let _ = draw_to_buffer(&mut state, 120, 36);

    let div_rect = state
        .hitmap
        .find_rect(|t| *t == HitTarget::PaneDivider(DividerId::Left))
        .expect("left divider hit rect");
    let div_x = div_rect.x + 1;
    let div_y = div_rect.y + 4;
    let t0 = Instant::now();

    // Start drag & drag right by 10 cols
    handle_mouse_event(
        &mut state,
        mouse(MouseEventKind::Down(MouseButton::Left), div_x, div_y),
        t0,
    );
    assert!(state.divider_drag.is_dragging());
    handle_mouse_event(
        &mut state,
        mouse(MouseEventKind::Drag(MouseButton::Left), div_x + 10, div_y),
        t0 + Duration::from_millis(40),
    );
    let widened = state.left_width_override.expect("width override set");
    assert!(widened > state.metrics.left_width);

    // Drag far left clamps cleanly to minimum 18
    handle_mouse_event(
        &mut state,
        mouse(MouseEventKind::Drag(MouseButton::Left), 0, div_y),
        t0 + Duration::from_millis(80),
    );
    assert_eq!(state.left_width_override, Some(18));

    handle_mouse_event(
        &mut state,
        mouse(MouseEventKind::Up(MouseButton::Left), 0, div_y),
        t0 + Duration::from_millis(120),
    );
    assert!(!state.divider_drag.is_dragging());

    // Re-render and double-click divider -> resets left_width_override to None!
    let _ = draw_to_buffer(&mut state, 120, 36);
    let new_div = state
        .hitmap
        .find_rect(|t| *t == HitTarget::PaneDivider(DividerId::Left))
        .expect("new left divider rect");
    let t1 = t0 + Duration::from_secs(2);
    handle_mouse_event(
        &mut state,
        mouse(
            MouseEventKind::Down(MouseButton::Left),
            new_div.x + 1,
            new_div.y + 2,
        ),
        t1,
    );
    handle_mouse_event(
        &mut state,
        mouse(
            MouseEventKind::Up(MouseButton::Left),
            new_div.x + 1,
            new_div.y + 2,
        ),
        t1 + Duration::from_millis(20),
    );
    handle_mouse_event(
        &mut state,
        mouse(
            MouseEventKind::Down(MouseButton::Left),
            new_div.x + 1,
            new_div.y + 2,
        ),
        t1 + Duration::from_millis(100),
    );
    assert_eq!(state.left_width_override, None);
}

#[test]
fn scrollbar_drag_and_link_hover_preview_and_alt_m_toggle() {
    // Use compact height so Reader overflows and exposes a hairline scrollbar.
    let mut state = TuiState::new_demo("editorial-light", None);
    let _ = draw_to_buffer(&mut state, 120, 14);

    let sb_rect = state
        .hitmap
        .find_rect(|t| matches!(t, HitTarget::Scrollbar { .. }))
        .expect("reader scrollbar should be visible when content overflows");
    let t0 = Instant::now();

    // Grab thumb at top of track and drag to bottom
    handle_mouse_event(
        &mut state,
        mouse(
            MouseEventKind::Down(MouseButton::Left),
            sb_rect.x,
            sb_rect.y,
        ),
        t0,
    );
    assert!(state.scrollbar_drag.is_dragging());
    handle_mouse_event(
        &mut state,
        mouse(
            MouseEventKind::Drag(MouseButton::Left),
            sb_rect.x,
            sb_rect.bottom() - 1,
        ),
        t0 + Duration::from_millis(40),
    );
    assert!(state.reader_scroll > 0);
    handle_mouse_event(
        &mut state,
        mouse(
            MouseEventKind::Up(MouseButton::Left),
            sb_rect.x,
            sb_rect.bottom() - 1,
        ),
        t0 + Duration::from_millis(80),
    );
    assert!(!state.scrollbar_drag.is_dragging());

    // Reset to top at taller height so inline link is visible and inspect hover URL preview
    state.reader_scroll = 0;
    let _ = draw_to_buffer(&mut state, 120, 36);
    let (link_rect, link_url) = state
        .link_hits
        .entries()
        .first()
        .cloned()
        .expect("demo spec doc has inline hyperlinks");
    handle_mouse_event(
        &mut state,
        mouse(MouseEventKind::Moved, link_rect.x + 1, link_rect.y),
        t0 + Duration::from_secs(1),
    );
    assert_eq!(
        state.link_hits.hovered_url(state.hover.pos),
        Some(link_url.as_str())
    );
    let hovered_buf = draw_to_buffer(&mut state, 120, 36);
    let rendered = buffer_to_text(&hovered_buf);
    assert!(
        rendered.contains("↗ "),
        "status bar should preview hovered link URL"
    );

    // Click inline link queues browser open
    handle_mouse_event(
        &mut state,
        mouse(
            MouseEventKind::Down(MouseButton::Left),
            link_rect.x + 1,
            link_rect.y,
        ),
        t0 + Duration::from_secs(2),
    );
    assert_eq!(state.pending_open_url.as_deref(), Some(link_url.as_str()));

    // Alt+M toggles mouse capture cleanly
    let off = handle_key_event(&mut state, key(KeyCode::Char('m'), KeyModifiers::ALT));
    assert_eq!(off.toggle_mouse_capture, Some(false));
    assert!(!state.hover.capture_enabled);
    let on = handle_key_event(&mut state, key(KeyCode::Char('m'), KeyModifiers::ALT));
    assert_eq!(on.toggle_mouse_capture, Some(true));
    assert!(state.hover.capture_enabled);

    // Small viewport < 40x10 degrades cleanly without panicking
    let small_buf = draw_to_buffer(&mut state, 30, 8);
    assert!(buffer_to_text(&small_buf).contains("resize >="));
    let _ = FocusPane::Docs;
}

#[test]
fn reader_header_tabs_refresh_open_and_zero_double_bar_collisions() {
    let mut state = TuiState::new_demo("editorial-light", None);
    let buf_wide = draw_to_buffer(&mut state, 120, 36);
    let txt_wide = buffer_to_text(&buf_wide);
    assert!(!txt_wide.contains("││"), "wide frame must not contain ││");
    assert!(
        !txt_wide.contains("## "),
        "reader must strip raw ## headings"
    );
    assert!(
        !txt_wide.contains("### "),
        "reader must strip raw ### headings"
    );

    // Clickable TabPill(1) inside Reader header switches to tab 1 (회의록 (KR))
    let tab1_rect = state
        .hitmap
        .find_rect(|t| *t == HitTarget::TabPill(1))
        .expect("tab pill 1 hit target");
    let t0 = Instant::now();
    handle_mouse_event(
        &mut state,
        mouse(
            MouseEventKind::Down(MouseButton::Left),
            tab1_rect.x + 1,
            tab1_rect.y,
        ),
        t0,
    );
    assert_eq!(state.active_tab_idx, 1);

    // Korean 'ㄱ' -> 'r' triggers pending_refresh; 'ㅐ' -> 'o' triggers pending_open_url
    state.pending_refresh = false;
    handle_key_event(&mut state, key(KeyCode::Char('ㄱ'), KeyModifiers::NONE));
    assert!(state.pending_refresh);

    state.pending_open_url = None;
    handle_key_event(&mut state, key(KeyCode::Char('ㅐ'), KeyModifiers::NONE));
    assert!(state.pending_open_url.is_some());

    // 3-pane comments open + scrolled must have ZERO `││` collisions anywhere!
    let mut state3 = TuiState::new_demo("editorial-light", None);
    let _ = draw_to_buffer(&mut state3, 120, 24);
    handle_key_event(&mut state3, key(KeyCode::Char('c'), KeyModifiers::NONE));
    let _ = draw_to_buffer(&mut state3, 120, 24);
    state3.jump_to_section(2);
    let buf3 = draw_to_buffer(&mut state3, 120, 24);
    let txt3 = buffer_to_text(&buf3);
    assert!(
        !txt3.contains("││"),
        "3-pane comments frame must never have ││ collision:\n{txt3}"
    );
}

#[test]
fn windows_key_release_events_do_not_double_step() {
    let mut state = TuiState::new_demo("editorial-light", None);
    let _ = draw_to_buffer(&mut state, 120, 36);

    // Open Theme Picker
    handle_key_event(&mut state, key(KeyCode::Char('t'), KeyModifiers::CONTROL));
    let start_idx = match &state.overlay {
        OverlayState::ThemePicker(p) => p.selected,
        other => panic!("expected ThemePicker, got {other:?}"),
    };

    // Simulate Windows crossterm Up Press + Up Release: must move by exactly 1, not 2.
    handle_key_event(&mut state, key(KeyCode::Up, KeyModifiers::NONE));
    let release_up = KeyEvent {
        code: KeyCode::Up,
        modifiers: KeyModifiers::NONE,
        kind: KeyEventKind::Release,
        state: KeyEventState::NONE,
    };
    let rel_out = handle_key_event(&mut state, release_up);
    assert!(!rel_out.dirty);

    let after_idx = match &state.overlay {
        OverlayState::ThemePicker(p) => p.selected,
        other => panic!("expected ThemePicker, got {other:?}"),
    };
    assert_eq!(after_idx, start_idx - 1);
}

#[test]
fn windows_altgr_symbols_work_in_search_and_command_palette() {
    let mut state = TuiState::new_demo("editorial-light", None);
    let _ = draw_to_buffer(&mut state, 120, 36);

    // Open Search modal and type AltGr `@` and `€` (CONTROL | ALT + non-alphanumeric symbol).
    handle_key_event(&mut state, key(KeyCode::Char('/'), KeyModifiers::NONE));
    let altgr = KeyModifiers::CONTROL | KeyModifiers::ALT;
    handle_key_event(&mut state, key(KeyCode::Char('@'), altgr));
    handle_key_event(&mut state, key(KeyCode::Char('€'), altgr));
    // Ctrl+Alt+A is a shortcut, not AltGr symbol -> ignored.
    handle_key_event(&mut state, key(KeyCode::Char('a'), altgr));
    match &state.overlay {
        OverlayState::Search { query, .. } => assert_eq!(query, "@€"),
        other => panic!("expected Search overlay, got {other:?}"),
    }

    // Esc closes Search; Ctrl+K opens Command Palette and accepts AltGr `\` too.
    handle_key_event(&mut state, key(KeyCode::Esc, KeyModifiers::NONE));
    handle_key_event(&mut state, key(KeyCode::Char('k'), KeyModifiers::CONTROL));
    handle_key_event(&mut state, key(KeyCode::Char('\\'), altgr));
    match &state.overlay {
        OverlayState::CommandPalette { query, .. } => assert_eq!(query, "\\"),
        other => panic!("expected CommandPalette overlay, got {other:?}"),
    }
}

#[test]
fn reader_render_cache_recompiles_when_doc_width_or_theme_changes() {
    let fresh = |prepare: &dyn Fn(&mut TuiState), width: u16| {
        let mut state = TuiState::new_demo("editorial-light", None);
        prepare(&mut state);
        draw_to_buffer(&mut state, width, 30)
    };
    let mut state = TuiState::new_demo("editorial-light", None);
    let first = draw_to_buffer(&mut state, 120, 30);

    state.select_doc(1);
    let switched = draw_to_buffer(&mut state, 120, 30);
    assert_ne!(switched, first);
    assert_eq!(switched, fresh(&|s| s.select_doc(1), 120));
    assert_eq!(
        draw_to_buffer(&mut state, 96, 30),
        fresh(&|s| s.select_doc(1), 96)
    );

    state.apply_theme_preview("editorial-dark");
    let dark = |s: &mut TuiState| {
        s.select_doc(1);
        s.apply_theme_preview("editorial-dark");
    };
    assert_eq!(draw_to_buffer(&mut state, 96, 30), fresh(&dark, 96));
}
