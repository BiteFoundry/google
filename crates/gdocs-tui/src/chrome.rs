//! Pure leaf UI helpers re-exported from [`bitefoundry_tui_chrome`] and [`bitefoundry_tui_mouse`].

use bitefoundry_tui_mouse::{render_scrollbar, ScrollbarGeom, ScrollbarStyle};
use ratatui::buffer::Buffer;

use crate::palette::EditorialPalette;

pub use bitefoundry_tui_chrome::{
    apply_backdrop_scrim, centered_modal_rect, clear_box_area, draw_elevated_card,
    draw_rounded_frame, draw_surface_frame, draw_surface_pill, fill_surface, format_thousands,
    middle_truncate, paint_accent_row, paint_vertical_divider, render_confirm_modal,
    render_confirm_modal_with_layout, render_help_modal, render_responsive_keycap_hints,
    render_responsive_keycap_hints_clickable, render_responsive_keycap_hints_with_ascii,
    render_section_header, render_which_key_for_leader, truncate_width, truncate_width_ascii,
    wrap_plain_text, ConfirmFriction, ConfirmModalLayout, ConfirmOutcome, ConfirmSpec, FrameHeader,
    FrameHint, FrameStyles, FrameTab, HelpModalConfig, IconSet, LeaderState, ASCII_BORDER_SET,
    ASCII_ICONS, UNICODE_ICONS, WHICH_KEY_TIMEOUT,
};

/// Renders RTT's ultra-clean bare single-cell `│` scrollbar thumb via `bitefoundry-tui-mouse`.
///
/// Completely hidden when `!geom.is_scrollable()` so non-overflowing panes stay spotless.
pub fn render_hairline_scrollbar(
    buf: &mut Buffer,
    geom: ScrollbarGeom,
    palette: &EditorialPalette,
    dragging: bool,
    ascii: bool,
) {
    let thumb = if dragging {
        palette.accent()
    } else {
        palette.muted()
    };
    render_scrollbar(
        buf,
        geom,
        thumb,
        palette.rule(),
        if ascii {
            ScrollbarStyle::BareAscii
        } else {
            ScrollbarStyle::BareHairline
        },
    );
}
