//! Pure leaf UI helpers following RTT's calm editorial design language.
//!
//! Includes CJK-safe width truncation (`truncate_width`, `middle_truncate`), RTT's
//! `clear_box_area` CJK border-corruption guard, single outer rounded frame with
//! border-embedded tabs & clickable hints, and bare hairline scrollbars.

use bitefoundry_tui_mouse::ScrollbarGeom;
use ratatui::buffer::Buffer;
use ratatui::layout::{Position, Rect};
use ratatui::style::Style;
use unicode_width::{UnicodeWidthChar, UnicodeWidthStr};

use crate::hitmap::{ButtonId, HitMap, HitTarget};
use crate::palette::EditorialPalette;

/// Formats a non-negative integer with ASCII thousands separators (e.g. `3777` -> `"3,777"`).
#[must_use]
pub fn format_thousands(n: usize) -> String {
    let digits = n.to_string();
    let len = digits.len();
    if len <= 3 {
        return digits;
    }
    let mut out = String::with_capacity(len + len / 3);
    for (idx, ch) in digits.chars().enumerate() {
        if idx > 0 && (len - idx).is_multiple_of(3) {
            out.push(',');
        }
        out.push(ch);
    }
    out
}

/// Truncates `s` to fit within `max_width` terminal display cells, appending `…` if trimmed.
#[must_use]
pub fn truncate_width(s: &str, max_width: usize) -> String {
    if max_width == 0 {
        return String::new();
    }
    if UnicodeWidthStr::width(s) <= max_width {
        return s.to_string();
    }
    if max_width == 1 {
        return "…".to_string();
    }
    let budget = max_width - 1;
    let mut out = String::new();
    let mut used = 0usize;
    for ch in s.chars() {
        let w = UnicodeWidthChar::width(ch).unwrap_or(0);
        if used + w > budget {
            break;
        }
        out.push(ch);
        used += w;
    }
    out.push('…');
    out
}

/// Truncates `s` in the middle (`prefix…suffix`) preserving both start and end by display width.
#[must_use]
pub fn middle_truncate(s: &str, max_width: usize) -> String {
    if max_width == 0 {
        return String::new();
    }
    if UnicodeWidthStr::width(s) <= max_width {
        return s.to_string();
    }
    if max_width <= 3 {
        return truncate_width(s, max_width);
    }
    let budget = max_width - 1;
    let left_budget = budget.div_ceil(2);
    let right_budget = budget / 2;

    let mut left = String::new();
    let mut left_used = 0usize;
    for ch in s.chars() {
        let w = UnicodeWidthChar::width(ch).unwrap_or(0);
        if left_used + w > left_budget {
            break;
        }
        left.push(ch);
        left_used += w;
    }

    let mut right_rev: Vec<char> = Vec::new();
    let mut right_used = 0usize;
    for ch in s.chars().rev() {
        let w = UnicodeWidthChar::width(ch).unwrap_or(0);
        if right_used + w > right_budget {
            break;
        }
        right_rev.push(ch);
        right_used += w;
    }
    right_rev.reverse();
    let right: String = right_rev.into_iter().collect();

    format!("{left}…{right}")
}

/// Clears `rect` in `buf` before painting a floating modal or dropdown, and guards against
/// CJK/emoji wide-character border corruption along both vertical edges.
///
/// Specifically, for every row in `rect`:
/// - Scans `rect.x - 1`: if that cell holds a wide glyph (`width >= 2`) whose trailing half
///   falls inside `rect.x`, replaces `(rect.x - 1, y)` with a space so the floating box's left
///   border is never torn or offset.
/// - Scans `rect.right()`: if a wide glyph had straddled the right edge, resets the dangling
///   continuation cell at `(rect.right(), y)` to a space.
pub fn clear_box_area(buf: &mut Buffer, rect: Rect) {
    let area = rect.intersection(buf.area);
    if area.width == 0 || area.height == 0 {
        return;
    }

    let buf_right = buf.area.right();
    for y in area.y..area.bottom() {
        // Guard left edge: clear wide glyph sitting at `area.x - 1` whose second cell is `area.x`.
        if area.x > buf.area.x {
            let left_col = area.x - 1;
            let left_w = UnicodeWidthStr::width(buf[(left_col, y)].symbol());
            if left_w >= 2 {
                buf[(left_col, y)].set_symbol(" ");
            }
        }

        // Guard right edge: if the cell at `area.right() - 1` was a wide glyph straddling into
        // `area.right()`, clearing `area` leaves a dangling continuation cell at `area.right()`.
        let right_edge = area.right();
        if right_edge < buf_right {
            let last_inside = right_edge.saturating_sub(1);
            let inside_w = UnicodeWidthStr::width(buf[(last_inside, y)].symbol());
            if inside_w >= 2 {
                buf[(right_edge, y)].set_symbol(" ");
            }
        }

        for x in area.x..area.right() {
            buf[(x, y)].reset();
        }
    }
}

/// Tab pill descriptor embedded directly into the outer frame's top border.
#[derive(Debug, Clone)]
pub struct FrameTab {
    pub index: usize,
    pub label: String,
    pub active: bool,
}

/// Clickable top-right control hint embedded directly into the outer frame's top border.
#[derive(Debug, Clone)]
pub struct FrameHint {
    pub key: String,
    pub label: String,
    pub button: ButtonId,
    pub active: bool,
}

impl FrameHint {
    /// Display width of the rendered hint (`[key label]` or ` key label ` when active).
    #[must_use]
    pub fn display_width(&self) -> u16 {
        let kw = UnicodeWidthStr::width(self.key.as_str());
        let lw = UnicodeWidthStr::width(self.label.as_str());
        // `[` + key + ` ` + label + `]`
        u16::try_from(kw + lw + 3).unwrap_or(0)
    }
}

/// Top-border header content embedded inside the single outer rounded frame.
#[derive(Debug, Clone, Copy)]
pub struct FrameHeader<'a> {
    pub title_prefix: &'a str,
    pub mode_badge: Option<(&'a str, Style)>,
    pub tabs: &'a [FrameTab],
    pub hints: &'a [FrameHint],
}

/// Draws RTT's signature single outer rounded hairline frame (`╭─ ... ─╮` / `╰───╯`)
/// with border-embedded title, clickable tab pills, and right-aligned action hints.
///
/// Returns the inner content [`Rect`] (1-cell inset on all four sides).
pub fn draw_rounded_frame(
    buf: &mut Buffer,
    area: Rect,
    header: &FrameHeader<'_>,
    palette: &EditorialPalette,
    hover_pos: Option<Position>,
    hitmap: &mut HitMap,
) -> Rect {
    let title_prefix = header.title_prefix;
    let tabs = header.tabs;
    let hints = header.hints;
    if area.width < 4 || area.height < 3 {
        return Rect::ZERO;
    }

    let rule = palette.rule();
    let x0 = area.x;
    let y0 = area.y;
    let x1 = area.right() - 1;
    let y1 = area.bottom() - 1;

    // Corners
    buf[(x0, y0)].set_symbol("╭").set_style(rule);
    buf[(x1, y0)].set_symbol("╮").set_style(rule);
    buf[(x0, y1)].set_symbol("╰").set_style(rule);
    buf[(x1, y1)].set_symbol("╯").set_style(rule);

    // Top & bottom horizontal hairlines
    for x in (x0 + 1)..x1 {
        buf[(x, y0)].set_symbol("─").set_style(rule);
        buf[(x, y1)].set_symbol("─").set_style(rule);
    }
    // Left & right vertical hairlines
    for y in (y0 + 1)..y1 {
        buf[(x0, y)].set_symbol("│").set_style(rule);
        buf[(x1, y)].set_symbol("│").set_style(rule);
    }

    // Measure right-aligned clickable hints first so left title/tabs never collide with them.
    // Reserve 1 `─` and 1 `" "` before `╮`, plus `" "` between hints.
    let mut placed_hints: Vec<(&FrameHint, u16, u16)> = Vec::new();
    let mut right_cursor = x1.saturating_sub(2);
    let badge_w = header.mode_badge.map_or(0u16, |(b, _)| {
        u16::try_from(UnicodeWidthStr::width(b)).unwrap_or(0) + 1
    });
    let title_min = u16::try_from(UnicodeWidthStr::width(title_prefix))
        .unwrap_or(10)
        .min(18)
        .saturating_add(badge_w);
    let min_left_reserve = x0.saturating_add(5).saturating_add(title_min).min(x1);
    for hint in hints.iter().rev() {
        let w = hint.display_width();
        if w == 0 {
            continue;
        }
        let needed = w.saturating_add(1);
        if right_cursor <= min_left_reserve.saturating_add(needed) {
            break;
        }
        let start_x = right_cursor.saturating_sub(w);
        placed_hints.push((hint, start_x, w));
        right_cursor = start_x.saturating_sub(1);
    }

    if !placed_hints.is_empty() {
        let right_pad_x = x1.saturating_sub(2);
        if right_pad_x > x0 {
            buf[(right_pad_x, y0)]
                .set_symbol(" ")
                .set_style(Style::default());
        }
        for (hint, hx, hw) in placed_hints {
            let rect = Rect::new(hx, y0, hw, 1);
            let hovered = hover_pos.is_some_and(|p| rect.contains(p));
            if hovered {
                let full = format!("[{} {}]", hint.key, hint.label);
                buf.set_stringn(hx, y0, &full, usize::from(hw), palette.brand_pill_hover());
            } else if hint.active {
                let full = format!(" {} {} ", hint.key, hint.label);
                buf.set_stringn(hx, y0, &full, usize::from(hw), palette.brand_pill());
            } else {
                let kw = u16::try_from(UnicodeWidthStr::width(hint.key.as_str())).unwrap_or(0);
                let lw = u16::try_from(UnicodeWidthStr::width(hint.label.as_str())).unwrap_or(0);
                buf.set_stringn(hx, y0, "[", 1, palette.rule());
                buf.set_stringn(
                    hx.saturating_add(1),
                    y0,
                    &hint.key,
                    usize::from(kw),
                    palette.keycap(),
                );
                buf.set_stringn(
                    hx.saturating_add(1).saturating_add(kw),
                    y0,
                    " ",
                    1,
                    Style::default(),
                );
                buf.set_stringn(
                    hx.saturating_add(2).saturating_add(kw),
                    y0,
                    &hint.label,
                    usize::from(lw),
                    palette.body(),
                );
                buf.set_stringn(
                    hx.saturating_add(2).saturating_add(kw).saturating_add(lw),
                    y0,
                    "]",
                    1,
                    palette.rule(),
                );
            }
            hitmap.push(rect, HitTarget::Button(hint.button));
            if hx > x0 + 1 {
                buf[(hx.saturating_sub(1), y0)]
                    .set_symbol(" ")
                    .set_style(Style::default());
            }
        }
    }

    // Left-aligned Google Docs branded title + mode pill + optional embedded tab pills
    let left_limit = right_cursor;
    let mut cx = x0.saturating_add(3);
    if cx < left_limit {
        buf[(x0.saturating_add(2), y0)]
            .set_symbol(" ")
            .set_style(Style::default());
        let max_title = usize::from(left_limit.saturating_sub(cx));
        let rendered_title = if tabs.len() > 1 {
            let reserve = (max_title / 2).min(36);
            truncate_width(title_prefix, max_title.saturating_sub(reserve).max(8))
        } else {
            truncate_width(title_prefix, max_title)
        };
        let tw = u16::try_from(UnicodeWidthStr::width(rendered_title.as_str())).unwrap_or(0);
        buf.set_stringn(cx, y0, &rendered_title, usize::from(tw), palette.accent());
        cx = cx.saturating_add(tw);

        if let Some((badge, badge_style)) = header.mode_badge {
            let bw = u16::try_from(UnicodeWidthStr::width(badge)).unwrap_or(0);
            if bw > 0 && cx.saturating_add(1).saturating_add(bw) < left_limit {
                buf[(cx, y0)].set_symbol(" ").set_style(Style::default());
                cx = cx.saturating_add(1);
                buf.set_stringn(cx, y0, badge, usize::from(bw), badge_style);
                cx = cx.saturating_add(bw);
            }
        }
    }

    if tabs.len() > 1 {
        for tab in tabs {
            if cx.saturating_add(4) >= left_limit {
                break;
            }
            buf.set_stringn(cx, y0, " · ", 3, palette.muted());
            cx = cx.saturating_add(3);

            let avail = usize::from(left_limit.saturating_sub(cx));
            if avail < 3 {
                break;
            }
            let label = truncate_width(&tab.label, avail.min(24));
            let lw = u16::try_from(UnicodeWidthStr::width(label.as_str())).unwrap_or(0);
            if lw == 0 {
                break;
            }
            let rect = Rect::new(cx, y0, lw, 1);
            let hovered = hover_pos.is_some_and(|p| rect.contains(p));
            let style = if tab.active {
                palette.accent()
            } else if hovered {
                palette.hover()
            } else {
                palette.muted()
            };
            buf.set_stringn(cx, y0, &label, usize::from(lw), style);
            hitmap.push(rect, HitTarget::TabPill(tab.index));
            cx = cx.saturating_add(lw);
        }
    }

    // Small breathing space after left title/tabs before rule resumes
    if cx < left_limit && cx > x0 + 2 {
        buf[(cx, y0)].set_symbol(" ").set_style(Style::default());
    }

    Rect::new(x0 + 1, y0 + 1, area.width - 2, area.height - 2)
}

/// Renders RTT's ultra-clean bare single-cell `│` scrollbar thumb.
///
/// Completely hidden when `!geom.is_scrollable()` so non-overflowing panes stay spotless.
pub fn render_hairline_scrollbar(
    buf: &mut Buffer,
    geom: ScrollbarGeom,
    palette: &EditorialPalette,
    dragging: bool,
) {
    if !geom.is_scrollable() {
        return;
    }
    let track = geom.track.intersection(buf.area);
    if track.width == 0 || track.height == 0 {
        return;
    }
    let style = if dragging {
        palette.accent()
    } else {
        palette.muted()
    };
    let thumb_end = geom
        .thumb_top
        .saturating_add(geom.thumb_len)
        .min(track.bottom());
    let x = track.x;
    for y in geom.thumb_top.max(track.y)..thumb_end {
        buf[(x, y)].set_symbol("│").set_style(style);
    }
}

/// Renders a quiet hairline section header (`─ Title ────`) inside a borderless pane.
pub fn render_section_header(
    buf: &mut Buffer,
    area: Rect,
    title: &str,
    focused: bool,
    palette: &EditorialPalette,
) {
    if area.width < 4 || area.height == 0 {
        return;
    }
    let y = area.y;
    let rule = if focused {
        palette.rule_focused()
    } else {
        palette.rule()
    };
    let label_style = if focused {
        palette.accent()
    } else {
        palette.muted()
    };
    let lead_sym = if focused { "━" } else { "─" };

    buf[(area.x, y)].set_symbol(lead_sym).set_style(rule);
    buf[(area.x + 1, y)]
        .set_symbol(" ")
        .set_style(Style::default());
    let max_label = usize::from(area.width.saturating_sub(4));
    let label = truncate_width(title, max_label);
    let lw = u16::try_from(UnicodeWidthStr::width(label.as_str())).unwrap_or(0);
    buf.set_stringn(area.x + 2, y, &label, usize::from(lw), label_style);

    let after = area.x.saturating_add(2).saturating_add(lw);
    if after < area.right() {
        buf[(after, y)].set_symbol(" ").set_style(Style::default());
        for x in (after + 1)..area.right() {
            buf[(x, y)].set_symbol("─").set_style(rule);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn truncate_and_middle_truncate_respect_cjk_width() {
        assert_eq!(truncate_width("hello", 10), "hello");
        assert_eq!(truncate_width("한글문서제목", 7), "한글문…");
        assert_eq!(
            UnicodeWidthStr::width(truncate_width("한글문서제목", 7).as_str()),
            7
        );

        let mid = middle_truncate("BiteFoundry/google/docs/설계문서.md", 18);
        assert!(UnicodeWidthStr::width(mid.as_str()) <= 18);
        assert!(mid.contains('…'));
        assert!(mid.ends_with(".md"));
    }

    #[test]
    fn clear_box_area_guards_straddling_cjk_on_left_and_right_edges() {
        let mut buf = Buffer::empty(Rect::new(0, 0, 20, 4));
        // "한글테스트문서" occupies cols 0..14 (each char = 2 cells):
        // '한' at 0..2, '글' at 2..4, '테' at 4..6, '스' at 6..8, '트' at 8..10, '문' at 10..12
        buf.set_string(0, 1, "한글테스트문서", Style::default());

        // Modal starts at x = 3 (middle of '글' at cols 2..4!) and ends at right = 11 (middle of '문' at 10..12!)
        clear_box_area(&mut buf, Rect::new(3, 1, 8, 2));

        // Left straddling cell (col 2, row 1) must be scrubbed to " " so modal left border won't tear.
        assert_eq!(buf[(2, 1)].symbol(), " ");
        // Cell at col 0 ('한') untouched.
        assert_eq!(buf[(0, 1)].symbol(), "한");
        // Inside modal cleared.
        assert_eq!(buf[(3, 1)].symbol(), " ");
        // Right continuation cell (col 11, row 1) scrubbed cleanly.
        assert_eq!(buf[(11, 1)].symbol(), " ");
    }
}
