//! Sticky Google Docs Native Reader Header (type chip, title, clickable tabs, metadata, CTA).

use gdocs_core::DocDetail;
use ratatui::buffer::Buffer;
use ratatui::layout::{Position, Rect};
use ratatui::style::Style;
use unicode_width::UnicodeWidthStr;

use crate::chrome::{format_thousands, truncate_width_ascii, IconSet};
use crate::hitmap::{ButtonId, HitMap, HitTarget};
use crate::palette::EditorialPalette;

fn doc_type_chip(doc: &DocDetail, palette: &EditorialPalette) -> (&'static str, Style) {
    let lower = doc.title.to_ascii_lowercase();
    if lower.ends_with(".md") || lower.ends_with(".markdown") {
        (" MD ", palette.indigo_pill())
    } else if doc.web_view_link.contains("drive.google.com") || lower.ends_with(".txt") {
        (" TXT ", palette.ok_pill())
    } else {
        (" DOC ", palette.brand_pill())
    }
}

/// Renders the sticky Google Docs Native Reader Header
/// (tinted type chip + Document Title + clickable Tab pills + metadata + Docs Blue CTA button).
///
/// Returns the number of rows consumed by the header (including its signature two-tone divider).
#[allow(clippy::too_many_arguments)]
pub(crate) fn render_reader_header(
    buf: &mut Buffer,
    area: Rect,
    doc: &DocDetail,
    active_tab_idx: usize,
    palette: &EditorialPalette,
    icons: IconSet,
    hover_pos: Option<Position>,
    hitmap: &mut HitMap,
) -> u16 {
    if area.height < 2 || area.width < 8 {
        return 0;
    }

    let max_w = usize::from(area.width);
    let ascii = icons.is_ascii();
    let (chip_txt, chip_style) = doc_type_chip(doc, palette);
    let chip_w = UnicodeWidthStr::width(chip_txt);
    let chip_prefix_w = chip_w + 1;

    let has_multi_tabs = doc.tabs.len() > 1;
    let title_w = UnicodeWidthStr::width(doc.title.as_str());
    let tab_sep = "  ";
    let tab_sep_w = UnicodeWidthStr::width(tab_sep);
    let full_tabs_w: usize = if has_multi_tabs {
        doc.tabs
            .iter()
            .enumerate()
            .map(|(i, t)| {
                let tw = UnicodeWidthStr::width(t.title.as_str());
                if i == active_tab_idx {
                    tw + 2
                } else {
                    tw
                }
            })
            .sum::<usize>()
            + tab_sep_w.saturating_mul(doc.tabs.len().saturating_sub(1))
    } else {
        0
    };

    let inline_tabs = has_multi_tabs
        && chip_prefix_w
            .saturating_add(title_w)
            .saturating_add(3)
            .saturating_add(full_tabs_w)
            <= max_w;
    let stacked_tabs = has_multi_tabs && !inline_tabs && area.height >= 7;

    // Row 0: Tinted Type Chip (` DOC ` / ` TXT ` / ` MD `) + Document Title + inline Tab pills.
    let y0 = area.y;
    let mut title_x = area.x;
    let mut rem_title_w = max_w;
    if max_w > chip_prefix_w + 8 {
        buf.set_stringn(area.x, y0, chip_txt, chip_w, chip_style);
        title_x = area.x.saturating_add(chip_prefix_w as u16);
        rem_title_w = max_w.saturating_sub(chip_prefix_w);
    }

    let title_budget = if inline_tabs {
        rem_title_w
            .saturating_sub(full_tabs_w.saturating_add(2))
            .max(10)
    } else {
        rem_title_w
    };
    let rendered_title = truncate_width_ascii(&doc.title, title_budget, ascii);
    let rendered_tw = u16::try_from(UnicodeWidthStr::width(rendered_title.as_str())).unwrap_or(0);
    buf.set_stringn(
        title_x,
        y0,
        &rendered_title,
        usize::from(rendered_tw),
        palette.primary_bold(),
    );

    if inline_tabs {
        let tabs_start_x = area.right().saturating_sub(full_tabs_w as u16);
        paint_tab_pills(
            buf,
            tabs_start_x,
            y0,
            area.right().saturating_sub(tabs_start_x),
            doc,
            active_tab_idx,
            tab_sep,
            palette,
            ascii,
            hover_pos,
            hitmap,
        );
    }

    let mut next_y = y0.saturating_add(1);

    // Optional stacked clickable tabs row on narrower multi-pane layouts so title stays untruncated.
    if stacked_tabs && next_y < area.bottom() {
        paint_tab_pills(
            buf,
            area.x,
            next_y,
            area.width,
            doc,
            active_tab_idx,
            tab_sep,
            palette,
            ascii,
            hover_pos,
            hitmap,
        );
        next_y = next_y.saturating_add(1);
    } else if has_multi_tabs && !inline_tabs && !stacked_tabs {
        let after_title = title_x.saturating_add(rendered_tw).saturating_add(2);
        let avail = area.right().saturating_sub(after_title);
        if avail >= 10 {
            paint_tab_pills(
                buf,
                after_title,
                y0,
                avail,
                doc,
                active_tab_idx,
                " ",
                palette,
                ascii,
                hover_pos,
                hitmap,
            );
        }
    }

    // Metadata row: colored stats on left + right-aligned Google Docs Blue CTA ` ↗ Open [o] `.
    if next_y < area.bottom() {
        let est_mins = (doc.char_count / 600).max(1);
        let sep = if ascii { " | " } else { " · " };
        let meta_base = format!(
            "{}{sep}{} sections{sep}{} chars{sep}~{} min",
            doc.revision_id,
            doc.sections.len(),
            format_thousands(doc.char_count),
            est_mins
        );
        let open_label = format!(" {} Open [o] ", icons.link);
        let open_w = UnicodeWidthStr::width(open_label.as_str());
        let has_link = !doc.web_view_link.trim().is_empty();

        if has_link && max_w >= open_w + 12 {
            let left_budget = max_w.saturating_sub(open_w + 2);
            let left_fit = truncate_width_ascii(&meta_base, left_budget, ascii);
            let left_w = u16::try_from(UnicodeWidthStr::width(left_fit.as_str())).unwrap_or(0);
            buf.set_stringn(
                area.x,
                next_y,
                &left_fit,
                usize::from(left_w),
                palette.muted(),
            );
            let btn_w = u16::try_from(open_w).unwrap_or(0);
            let btn_x = area.right().saturating_sub(btn_w);
            let btn_rect = Rect::new(btn_x, next_y, btn_w, 1);
            let hovered = hover_pos.is_some_and(|p| btn_rect.contains(p));
            let btn_style = if hovered {
                palette.brand_pill_hover()
            } else {
                palette.brand_pill()
            };
            buf.set_stringn(btn_x, next_y, &open_label, open_w, btn_style);
            hitmap.push(btn_rect, HitTarget::Button(ButtonId::OpenInBrowser));
        } else {
            let fit = truncate_width_ascii(&meta_base, max_w, ascii);
            buf.set_stringn(area.x, next_y, &fit, max_w, palette.muted());
        }
        next_y = next_y.saturating_add(1);
    }

    // Two-tone Google Docs signature divider: bold Docs Blue accent lead-in + calm hairline.
    if area.height >= 6 && next_y < area.bottom() {
        let accent_w = max_w.min(6);
        buf.set_stringn(
            area.x,
            next_y,
            if ascii { "=" } else { "━" }.repeat(accent_w),
            accent_w,
            palette.brand_rule(),
        );
        let rest_w = max_w.saturating_sub(accent_w);
        if rest_w > 0 {
            buf.set_stringn(
                area.x.saturating_add(accent_w as u16),
                next_y,
                if ascii { "-" } else { "─" }.repeat(rest_w),
                rest_w,
                palette.rule(),
            );
        }
        next_y = next_y.saturating_add(1);
    }

    next_y.saturating_sub(area.y)
}

#[allow(clippy::too_many_arguments)]
fn paint_tab_pills(
    buf: &mut Buffer,
    start_x: u16,
    y: u16,
    max_w: u16,
    doc: &DocDetail,
    active_tab_idx: usize,
    sep: &str,
    palette: &EditorialPalette,
    ascii: bool,
    hover_pos: Option<Position>,
    hitmap: &mut HitMap,
) {
    let limit = start_x.saturating_add(max_w);
    let sep_w = u16::try_from(UnicodeWidthStr::width(sep)).unwrap_or(2);
    let mut cx = start_x;

    for (idx, tab) in doc.tabs.iter().enumerate() {
        if idx > 0 {
            if cx.saturating_add(sep_w) >= limit {
                break;
            }
            buf.set_stringn(cx, y, sep, usize::from(sep_w), palette.rule());
            cx = cx.saturating_add(sep_w);
        }
        let avail = usize::from(limit.saturating_sub(cx));
        if avail < 2 {
            break;
        }
        let is_active = idx == active_tab_idx;
        let label = if is_active && avail >= 4 {
            format!(
                " {} ",
                truncate_width_ascii(&tab.title, avail.saturating_sub(2), ascii)
            )
        } else {
            truncate_width_ascii(&tab.title, avail, ascii)
        };
        let lw = u16::try_from(UnicodeWidthStr::width(label.as_str())).unwrap_or(0);
        if lw == 0 {
            break;
        }
        let rect = Rect::new(cx, y, lw, 1);
        let hovered = hover_pos.is_some_and(|p| rect.contains(p));
        let style = if is_active {
            palette.brand_pill()
        } else if hovered {
            palette.hover()
        } else {
            palette.muted()
        };
        buf.set_stringn(cx, y, &label, usize::from(lw), style);
        hitmap.push(rect, HitTarget::TabPill(idx));
        cx = cx.saturating_add(lw);
    }
}
