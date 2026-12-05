//! Top-level RTT-style borderless editorial layout composer (`render`).

use bitefoundry_tui_mouse::divider_hit_rect;
use ratatui::buffer::Buffer;
use ratatui::layout::{Position, Rect};
use ratatui::style::Style;
use ratatui::Frame;
use unicode_width::UnicodeWidthStr;

use crate::actions_registry::{
    hint_action, leader_title, responsive_hint_tiers, GdocsActionId, GDOCS_ACTIONS,
};
use crate::chrome::{
    draw_surface_frame, fill_surface, middle_truncate, paint_vertical_divider,
    render_confirm_modal_with_layout, render_responsive_keycap_hints_clickable,
    render_which_key_for_leader, truncate_width_ascii, ConfirmModalLayout, FrameHeader, FrameHint,
};
use crate::doc_view::render_doc_view;
use crate::hitmap::{ButtonId, DividerId, HitTarget};
use crate::overlays::{ascii_kit_overlay, render_onboarding, render_overlay};
use crate::sidebars::{
    render_docs_section, render_left_sidebar, render_outline_section, render_right_comments,
};
use crate::state::{FocusPane, TuiState};

const MIN_VIEWPORT_W: u16 = 40;
const MIN_VIEWPORT_H: u16 = 10;
const COMMENTS_WIDE_BREAKPOINT: u16 = 88;

/// Renders the entire `gdocs` TUI frame into `frame`, updating `state.hitmap`,
/// `state.link_hits`, and `state.metrics`.
pub fn render(frame: &mut Frame, state: &mut TuiState) {
    let area = frame.area();
    state.hitmap.clear();
    state.link_hits.clear();
    state.metrics.viewport_width = area.width;
    state.metrics.viewport_height = area.height;
    state.metrics.left_area = Rect::ZERO;
    state.metrics.outline_area = Rect::ZERO;

    // Paint canvas background only for non-transparent themes (zero fill on editorial-*).
    let canvas_style = state.palette.canvas();
    if canvas_style.bg.is_some() {
        let buf = frame.buffer_mut();
        for y in area.y..area.bottom() {
            for x in area.x..area.right() {
                buf[(x, y)].set_style(canvas_style);
            }
        }
    }

    if area.width < MIN_VIEWPORT_W || area.height < MIN_VIEWPORT_H {
        render_too_small(frame.buffer_mut(), area, state);
        return;
    }

    // Reserve bottom 1 row for unboxed status bar; main frame sits above it.
    let frame_area = Rect::new(area.x, area.y, area.width, area.height.saturating_sub(1));
    let status_area = Rect::new(area.x, area.bottom().saturating_sub(1), area.width, 1);

    let hover_pos: Option<Position> = if state.hover.capture_enabled {
        state.hover.pos
    } else {
        None
    };

    let title_prefix = format!("{} gdocs", state.icons.doc);
    let ascii = state.icons.is_ascii();
    let mut frame_styles = state.palette.frame_styles();
    frame_styles.ascii = ascii;

    let workspace_inner = if state.onboarding {
        let hints = vec![
            FrameHint {
                key: "Ctrl+T".to_string(),
                label: "Theme".to_string(),
                button: ButtonId::OpenThemePicker,
                active: false,
            },
            FrameHint {
                key: "?".to_string(),
                label: "Help".to_string(),
                button: ButtonId::OpenHelp,
                active: false,
            },
        ];
        let header = FrameHeader {
            title_prefix: title_prefix.as_str(),
            mode_badge: None,
            tabs: &[],
            hints: &hints,
        };
        let inner = draw_surface_frame(
            frame.buffer_mut(),
            frame_area,
            &header,
            &frame_styles,
            hover_pos,
            &mut state.hitmap,
            HitTarget::TabPill,
            HitTarget::Button,
        );
        render_onboarding(frame, inner, state);
        inner
    } else {
        let (base_mode_label, mode_style) = if state.demo_mode {
            (
                format!(" {} Demo ", state.icons.bullet),
                state.palette.warn_pill(),
            )
        } else if state.account_label.eq_ignore_ascii_case("public") {
            let dot = if ascii { "o" } else { "○" };
            (format!(" {dot} Public "), state.palette.ok_pill())
        } else {
            (
                format!(" {} {} ", state.icons.active_dot, state.account_label),
                state.palette.brand_pill(),
            )
        };
        let mode_label = if state.zoomed_pane.is_some() {
            let sep = if ascii { " | " } else { " · " };
            format!(
                "{}{sep}{} ZOOM ",
                base_mode_label.trim_end(),
                state.icons.zoom
            )
        } else {
            base_mode_label
        };

        let comment_label = if state.comments.is_empty() {
            "Comments".to_string()
        } else {
            format!("Comments ({})", state.unresolved_comment_count())
        };
        let mut hints = Vec::with_capacity(5);
        if state.zoomed_pane.is_some() {
            hints.push(FrameHint {
                key: "z".to_string(),
                label: "Unzoom".to_string(),
                button: ButtonId::ToggleZoom,
                active: true,
            });
        }
        hints.extend([
            FrameHint {
                key: "r".to_string(),
                label: "Refresh".to_string(),
                button: ButtonId::Refresh,
                active: false,
            },
            FrameHint {
                key: "c".to_string(),
                label: comment_label,
                button: ButtonId::ToggleComments,
                active: state.show_comments,
            },
            FrameHint {
                key: "Ctrl+T".to_string(),
                label: "Theme".to_string(),
                button: ButtonId::OpenThemePicker,
                active: false,
            },
            FrameHint {
                key: "?".to_string(),
                label: "Help".to_string(),
                button: ButtonId::OpenHelp,
                active: false,
            },
        ]);

        let header = FrameHeader {
            title_prefix: title_prefix.as_str(),
            mode_badge: Some((mode_label.as_str(), mode_style)),
            tabs: &[],
            hints: &hints,
        };
        let inner = draw_surface_frame(
            frame.buffer_mut(),
            frame_area,
            &header,
            &frame_styles,
            hover_pos,
            &mut state.hitmap,
            HitTarget::TabPill,
            HitTarget::Button,
        );
        render_workspace_panes(frame.buffer_mut(), inner, state);
        inner
    };

    // Status bar renders AFTER doc_view so hovered link URL reflects current frame links!
    render_status_bar(frame.buffer_mut(), status_area, state);

    // Floating modal overlay (guards CJK borders and clears background hitmap).
    render_overlay(frame, frame_area, state);

    // Contextual `which-key` leader popup card (`g` Go / `y` Yank) when no modal is open.
    if !state.onboarding && !state.overlay.is_open() && state.pending_confirm.is_none() {
        if let Some(leader) = state.leader {
            let dock_area = if workspace_inner.is_empty() {
                frame_area
            } else {
                workspace_inner
            };
            let popup = render_which_key_for_leader(
                frame.buffer_mut(),
                dock_area,
                &GDOCS_ACTIONS,
                leader.leader,
                state.focus,
                leader_title(leader.leader),
                &state.palette.styles,
            );
            ascii_kit_overlay(frame.buffer_mut(), popup.unwrap_or_default(), ascii);
        }
    }

    // Highest z-order: destructive confirmation modal (`Shift+Y` required).
    if let Some(confirm) = state.pending_confirm.as_ref() {
        state.hitmap.clear();
        state.link_hits.clear();
        state.confirm_layout = render_confirm_modal_with_layout(
            frame.buffer_mut(),
            area,
            &confirm.spec,
            &state.palette.styles,
        );
        ascii_kit_overlay(frame.buffer_mut(), state.confirm_layout.modal, ascii);
    } else {
        state.confirm_layout = ConfirmModalLayout::default();
    }

    // Final pass: capture reader lines (offscreen copy) and highlight the active/committed
    // selection projected to the reader scroll; a stale pane (resize, zoom, modal) clears it.
    let reader_body = state
        .hitmap
        .find_rect(|t| matches!(t, HitTarget::ReaderBody(_)));
    match state.drag_selection.pane() {
        Some(pane) if Some(pane) == reader_body => {
            let sel_scroll = state.reader_scroll;
            let buf = frame.buffer_mut();
            state
                .drag_selection
                .record_and_highlight(buf, sel_scroll, Style::default());
        }
        Some(_) => state.drag_selection.clear(),
        None => {}
    }
}

fn render_too_small(buf: &mut Buffer, area: Rect, state: &TuiState) {
    let msg = format!("gdocs: resize >= {MIN_VIEWPORT_W}x{MIN_VIEWPORT_H}");
    let fit = truncate_width_ascii(&msg, usize::from(area.width), state.icons.is_ascii());
    let w = u16::try_from(UnicodeWidthStr::width(fit.as_str())).unwrap_or(0);
    let x = area.x + area.width.saturating_sub(w) / 2;
    let y = area.y + area.height / 2;
    buf.set_stringn(x, y, &fit, usize::from(w), state.palette.muted());
}

fn render_workspace_panes(buf: &mut Buffer, inner: Rect, state: &mut TuiState) {
    if inner.width < 12 || inner.height < 3 {
        return;
    }

    let narrow = inner.width < COMMENTS_WIDE_BREAKPOINT;
    state.metrics.narrow_mode = narrow;

    // Single-key pane zoom (`z` / `Esc`): allocate the entire inner frame to the zoomed pane.
    if let Some(zoomed) = state.zoomed_pane {
        state.metrics.left_width = 0;
        state.metrics.right_width = 0;
        state.metrics.reader_area = Rect::ZERO;
        state.metrics.comments_area = Rect::ZERO;
        match zoomed {
            FocusPane::Docs => render_docs_section(buf, inner, state),
            FocusPane::Outline => render_outline_section(buf, inner, state),
            FocusPane::Reader => {
                render_doc_view(buf, inner, state);
            }
            FocusPane::Comments => {
                render_right_comments(buf, inner, state);
            }
        }
        return;
    }

    if narrow {
        state.metrics.left_width = 0;
        state.metrics.right_width = 0;
        // Compact 1-row doc switcher strip at top of narrow viewport
        render_narrow_strip(buf, Rect::new(inner.x, inner.y, inner.width, 1), state);
        let body_rect = Rect::new(
            inner.x,
            inner.y.saturating_add(1),
            inner.width,
            inner.height.saturating_sub(1),
        );
        if state.show_comments && state.focus == FocusPane::Comments {
            state.metrics.reader_area = Rect::ZERO;
            render_right_comments(buf, body_rect, state);
        } else {
            state.metrics.comments_area = Rect::ZERO;
            render_doc_view(buf, body_rect, state);
        }
        return;
    }

    // Wide borderless multi-pane layout separated by crisp 1-cell vertical hairlines `│`.
    let show_right = state.show_comments;

    let default_left = ((u32::from(inner.width) * 26) / 100).clamp(22, 36) as u16;
    let max_left = inner
        .width
        .saturating_sub(if show_right { 52 } else { 32 })
        .max(18);
    let left_w = state
        .left_width_override
        .unwrap_or(default_left)
        .clamp(18, max_left);

    let right_w = if show_right {
        let default_right = ((u32::from(inner.width) * 26) / 100).clamp(24, 38) as u16;
        let max_right = inner.width.saturating_sub(left_w + 30).max(20);
        state
            .right_width_override
            .unwrap_or(default_right)
            .clamp(20, max_right)
    } else {
        0
    };

    state.metrics.left_width = left_w;
    state.metrics.right_width = right_w;

    let left_rect = Rect::new(inner.x, inner.y, left_w, inner.height);
    let div_left_x = inner.x.saturating_add(left_w);
    let center_x = div_left_x.saturating_add(1);

    let center_w = if show_right {
        inner.width.saturating_sub(left_w + 1 + 1 + right_w)
    } else {
        inner.width.saturating_sub(left_w + 1)
    };
    let center_rect = Rect::new(center_x, inner.y, center_w, inner.height);

    let mut frame_styles = state.palette.frame_styles();
    frame_styles.ascii = state.icons.is_ascii();
    let show_hairlines = !frame_styles.use_tonal_chrome();

    // Paint left sidebar on subtle tonal surface
    fill_surface(buf, left_rect, frame_styles.sidebar);
    render_left_sidebar(buf, left_rect, state);

    // Paint left vertical hairline divider `│` when dragging or on non-tonal terminals
    let left_dragging = state.divider_drag.active_id() == Some(DividerId::Left);
    if left_dragging || show_hairlines {
        paint_vertical_divider(
            buf,
            div_left_x,
            inner.y,
            inner.height,
            left_dragging,
            &frame_styles,
        );
    }
    state.hitmap.push(
        divider_hit_rect(div_left_x, inner.y, inner.height, 1),
        HitTarget::PaneDivider(DividerId::Left),
    );

    // Paint center editorial Markdown reader
    render_doc_view(buf, center_rect, state);

    // Paint optional right vertical divider + Comments pane
    if show_right {
        let div_right_x = center_x.saturating_add(center_w);
        let right_x = div_right_x.saturating_add(1);
        let right_rect = Rect::new(right_x, inner.y, right_w, inner.height);

        let right_dragging = state.divider_drag.active_id() == Some(DividerId::Right);
        if right_dragging || show_hairlines {
            paint_vertical_divider(
                buf,
                div_right_x,
                inner.y,
                inner.height,
                right_dragging,
                &frame_styles,
            );
        }
        state.hitmap.push(
            divider_hit_rect(div_right_x, inner.y, inner.height, 1),
            HitTarget::PaneDivider(DividerId::Right),
        );
        fill_surface(buf, right_rect, frame_styles.sidebar);
        render_right_comments(buf, right_rect, state);
    } else {
        state.metrics.comments_area = Rect::ZERO;
    }
}

fn render_narrow_strip(buf: &mut Buffer, area: Rect, state: &mut TuiState) {
    if area.width < 12 || area.height == 0 {
        return;
    }
    let doc_pos = if state.docs.is_empty() {
        "0/0".to_string()
    } else {
        format!("{}/{}", state.active_doc_idx + 1, state.docs.len())
    };
    let ascii = state.icons.is_ascii();
    let prefix = if ascii { " | " } else { " · § " };
    let sec_hint = state
        .active_doc
        .as_ref()
        .and_then(|d| d.sections.get(state.active_section_idx))
        .map(|s| format!("{prefix}{}", s.heading))
        .unwrap_or_default();
    let label = format!(" Doc {doc_pos}{sec_hint}");
    let w = usize::from(area.width);
    buf.set_stringn(
        area.x,
        area.y,
        truncate_width_ascii(&label, w, ascii),
        w,
        state.palette.muted(),
    );
}

fn render_status_bar(buf: &mut Buffer, area: Rect, state: &mut TuiState) {
    if area.width < 12 || area.height == 0 {
        return;
    }
    let y = area.y;
    let p = &state.palette;
    let ascii = state.icons.is_ascii();
    let bar_style = p.styles.tokens().surface_bar_style();
    fill_surface(buf, area, bar_style);
    let with_bar_bg = |st: Style| match bar_style.bg {
        Some(bg) => st.bg(bg),
        None => st,
    };

    // Right-aligned mouse toggle + widest-first responsive keycap-highlighted hints
    // derived from `GDOCS_ACTIONS` single-source-of-truth registry.
    let mouse_label = if state.hover.capture_enabled {
        "[Alt+M] Mouse:ON"
    } else {
        "[Alt+M] Mouse:OFF"
    };
    let owned_tiers: Vec<Vec<(String, &'static str)>>;
    let tier_slices: Vec<Vec<(&str, &str, Option<HitTarget>)>>;
    let tier_refs: Vec<&[(&str, &str, Option<HitTarget>)]>;
    let demo = Some(HitTarget::Button(ButtonId::LaunchDemo));
    let theme = Some(HitTarget::Button(ButtonId::OpenThemePicker));
    let quit = Some(HitTarget::Action(GdocsActionId::Quit));
    let onboarding_sets: &[&[(&str, &str, Option<HitTarget>)]] = &[
        &[
            ("d", "Demo", demo),
            ("Ctrl+T", "Theme", theme),
            ("q", "Quit", quit),
        ],
        &[("d", "Demo", demo), ("q", "Quit", quit)],
        &[("q", "Quit", quit)],
    ];
    let hint_sets: &[&[(&str, &str, Option<HitTarget>)]] = if state.onboarding {
        onboarding_sets
    } else {
        owned_tiers = responsive_hint_tiers(state.focus);
        tier_slices = owned_tiers
            .iter()
            .map(|tier| {
                tier.iter()
                    .map(|(k, lbl)| (k.as_str(), *lbl, hint_action(lbl).map(HitTarget::Action)))
                    .collect::<Vec<_>>()
            })
            .collect();
        tier_refs = tier_slices.iter().map(Vec::as_slice).collect();
        &tier_refs
    };

    let mouse_w = u16::try_from(UnicodeWidthStr::width(mouse_label)).unwrap_or(0);
    let hints_budget = area.width.saturating_sub(18).saturating_sub(mouse_w + 3);
    let right_edge = area.right().saturating_sub(1);
    let hints_left = render_responsive_keycap_hints_clickable(
        buf,
        right_edge,
        y,
        hints_budget,
        hint_sets,
        with_bar_bg(p.keycap()),
        with_bar_bg(p.muted()),
        with_bar_bg(p.rule()),
        ascii,
        &mut state.hitmap,
        |target| target,
    );
    let mut right_x = if hints_left < right_edge {
        hints_left.saturating_sub(2)
    } else {
        right_edge
    };

    if right_x > area.x.saturating_add(mouse_w + 8) {
        right_x = right_x.saturating_sub(mouse_w);
        let mouse_rect = Rect::new(right_x, y, mouse_w, 1);
        let m_style = if state.hover.is_hovered(mouse_rect) {
            p.hover()
        } else if state.hover.capture_enabled {
            p.badge_ok()
        } else {
            p.badge_warn()
        };
        buf.set_stringn(right_x, y, mouse_label, usize::from(mouse_w), m_style);
        state
            .hitmap
            .push(mouse_rect, HitTarget::Button(ButtonId::ToggleMouse));
    }

    // Left-aligned account/demo badge + hovered link URL preview (or toast / theme ID).
    let left_limit = right_x.saturating_sub(2);
    if left_limit <= area.x + 2 {
        return;
    }
    let avail = usize::from(left_limit.saturating_sub(area.x + 1));

    let badge = if state.demo_mode {
        "demo".to_string()
    } else {
        state.account_label.clone()
    };

    let status_detail = if let Some(url) = state.link_hits.hovered_url(state.hover.pos) {
        let budget = avail.saturating_sub(badge.len() + 6).max(10);
        let preview = if ascii {
            truncate_width_ascii(url, budget, true)
        } else {
            middle_truncate(url, budget)
        };
        format!("{} {preview}", state.icons.link)
    } else if let Some(toast) = state.toast.as_deref() {
        toast.to_string()
    } else {
        format!("theme: {}", state.palette.resolved_id)
    };

    let mut cx = area.x.saturating_add(1);
    let badge_style = with_bar_bg(if state.demo_mode {
        p.badge_warn()
    } else if state.onboarding {
        p.muted()
    } else {
        p.badge_ok()
    });
    let bw = u16::try_from(UnicodeWidthStr::width(badge.as_str())).unwrap_or(0);
    if cx.saturating_add(bw) < left_limit {
        buf.set_stringn(cx, y, &badge, usize::from(bw), badge_style);
        cx = cx.saturating_add(bw);
    }
    if cx.saturating_add(3) < left_limit {
        buf.set_stringn(
            cx,
            y,
            if ascii { " | " } else { " · " },
            3,
            with_bar_bg(p.muted()),
        );
        cx = cx.saturating_add(3);
        let detail_budget = usize::from(left_limit.saturating_sub(cx));
        let detail_style = with_bar_bg(if state.link_hits.hovered_url(state.hover.pos).is_some() {
            p.link()
        } else if state.toast.is_some() {
            p.primary()
        } else {
            p.muted()
        });
        buf.set_stringn(
            cx,
            y,
            truncate_width_ascii(&status_detail, detail_budget, ascii),
            detail_budget,
            detail_style,
        );
    }
}

/// Renders a single TUI frame into an in-memory [`ratatui::backend::TestBackend`] and returns
/// the UTF-8 visual text (with trailing spaces trimmed per line).
#[must_use]
pub fn render_frame_text(state: &mut TuiState, width: u16, height: u16) -> String {
    let backend = ratatui::backend::TestBackend::new(width, height);
    let Ok(mut terminal) = ratatui::Terminal::new(backend);
    let Ok(_) = terminal.draw(|f| render(f, state));
    let buf = terminal.backend().buffer();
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
