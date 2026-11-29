//! Soft editorial Markdown document reader with heading anchor tracking and `LinkHitMap`.

mod markdown;

pub use markdown::wrap_plain_text;

use bitefoundry_tui_mouse::{LinkHitMap, ScrollbarGeom};
use gdocs_core::DocDetail;
use ratatui::buffer::Buffer;
use ratatui::layout::Rect;
use ratatui::style::{Modifier, Style};
use unicode_width::UnicodeWidthStr;

use crate::chrome::{format_thousands, render_hairline_scrollbar, truncate_width};
use crate::hitmap::{ButtonId, HitTarget, ScrollId};
use crate::palette::EditorialPalette;
use crate::state::TuiState;

use markdown::{
    parse_inline_markdown, render_heading_lines, render_table_block, wrap_inline_segments,
    RenderedLine, StyledSegment,
};

/// Rendered editorial document lines plus exact heading line anchors.
struct CompiledDoc {
    lines: Vec<RenderedLine>,
    section_line_map: Vec<(usize, usize)>,
}

/// Renders the center editorial Markdown reader pane, populating `state.link_hits`,
/// `state.hitmap`, and `state.metrics.section_line_map`.
pub fn render_doc_view(buf: &mut Buffer, area: Rect, state: &mut TuiState) {
    if area.width < 6 || area.height == 0 {
        return;
    }

    state.metrics.reader_area = area;
    state.hitmap.push(area, HitTarget::ReaderBody(area));

    // Inset hairline scrollbar 1 col left of any adjacent divider/frame border (`area.right() - 2`),
    // with 1 col breathing space between content and scrollbar so `││` NEVER occurs!
    let pad_x: u16 = if area.width >= 30 { 2 } else { 1 };
    let content_x = area.x.saturating_add(pad_x);
    let track_x = area.right().saturating_sub(2);
    let content_w = track_x.saturating_sub(1).saturating_sub(content_x);
    if content_w < 4 {
        return;
    }

    let Some(doc) = state.active_doc.as_ref() else {
        let msg = "Select a document from the left list to start reading.";
        buf.set_stringn(
            content_x,
            area.y
                .saturating_add(1)
                .min(area.bottom().saturating_sub(1)),
            msg,
            usize::from(content_w),
            state.palette.muted(),
        );
        state.metrics.reader_content_len = 1;
        state.metrics.reader_viewport_rows = usize::from(area.height);
        state.metrics.section_line_map.clear();
        return;
    };

    // Clone only the lightweight header metadata we need before mutating `state.hitmap`.
    let header_rows = render_reader_header(
        buf,
        Rect::new(content_x, area.y, content_w, area.height),
        doc,
        state.active_tab_idx,
        &state.palette,
        state
            .hover
            .capture_enabled
            .then_some(state.hover.pos)
            .flatten(),
        &mut state.hitmap,
    );

    let body_y = area.y.saturating_add(header_rows);
    let body_h = area.height.saturating_sub(header_rows);
    if body_h == 0 {
        state.metrics.reader_content_len = 0;
        state.metrics.reader_viewport_rows = 0;
        state.metrics.section_line_map.clear();
        return;
    }

    let compiled = compile_doc_lines(doc, usize::from(content_w), &state.palette);
    let total_lines = compiled.lines.len();
    let viewport_rows = usize::from(body_h);
    state.metrics.reader_content_len = total_lines;
    state.metrics.reader_viewport_rows = viewport_rows;
    state.metrics.section_line_map = compiled.section_line_map;

    let max_scroll = total_lines.saturating_sub(viewport_rows);
    if state.reader_scroll > max_scroll {
        state.reader_scroll = max_scroll;
    }

    for (row_offset, line) in compiled
        .lines
        .iter()
        .skip(state.reader_scroll)
        .take(viewport_rows)
        .enumerate()
    {
        let y = body_y.saturating_add(row_offset as u16);
        paint_line(buf, content_x, y, content_w, line, &mut state.link_hits);
    }

    let track = Rect::new(track_x, body_y, 1, body_h);
    let geom = ScrollbarGeom::new(track, total_lines, viewport_rows, state.reader_scroll);
    render_hairline_scrollbar(
        buf,
        geom,
        &state.palette,
        state.scrollbar_drag.active_id() == Some(ScrollId::Reader),
    );
    if geom.is_scrollable() {
        state.hitmap.push(
            track,
            HitTarget::Scrollbar {
                id: ScrollId::Reader,
                geom,
            },
        );
    }
}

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
fn render_reader_header(
    buf: &mut Buffer,
    area: Rect,
    doc: &DocDetail,
    active_tab_idx: usize,
    palette: &EditorialPalette,
    hover_pos: Option<ratatui::layout::Position>,
    hitmap: &mut crate::hitmap::HitMap,
) -> u16 {
    if area.height < 2 || area.width < 8 {
        return 0;
    }

    let max_w = usize::from(area.width);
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
    let rendered_title = truncate_width(&doc.title, title_budget);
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
                hover_pos,
                hitmap,
            );
        }
    }

    // Metadata row: colored stats on left + right-aligned Google Docs Blue CTA ` ↗ Open [o] `.
    if next_y < area.bottom() {
        let est_mins = (doc.char_count / 600).max(1);
        let meta_base = format!(
            "{} · {} sections · {} chars · ~{} min",
            doc.revision_id,
            doc.sections.len(),
            format_thousands(doc.char_count),
            est_mins
        );
        let open_label = " ↗ Open [o] ";
        let open_w = UnicodeWidthStr::width(open_label);
        let has_link = !doc.web_view_link.trim().is_empty();

        if has_link && max_w >= open_w + 12 {
            let left_budget = max_w.saturating_sub(open_w + 2);
            let left_fit = truncate_width(&meta_base, left_budget);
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
            buf.set_stringn(btn_x, next_y, open_label, open_w, btn_style);
            hitmap.push(btn_rect, HitTarget::Button(ButtonId::OpenInBrowser));
        } else {
            let fit = truncate_width(&meta_base, max_w);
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
            "━".repeat(accent_w),
            accent_w,
            palette.brand_rule(),
        );
        let rest_w = max_w.saturating_sub(accent_w);
        if rest_w > 0 {
            buf.set_stringn(
                area.x.saturating_add(accent_w as u16),
                next_y,
                "─".repeat(rest_w),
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
    hover_pos: Option<ratatui::layout::Position>,
    hitmap: &mut crate::hitmap::HitMap,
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
            format!(" {} ", truncate_width(&tab.title, avail.saturating_sub(2)))
        } else {
            truncate_width(&tab.title, avail)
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

fn paint_line(
    buf: &mut Buffer,
    start_x: u16,
    y: u16,
    max_w: u16,
    line: &RenderedLine,
    link_hits: &mut LinkHitMap,
) {
    let mut cx = start_x;
    let limit = start_x.saturating_add(max_w);
    for seg in &line.segments {
        if cx >= limit {
            break;
        }
        let avail = usize::from(limit.saturating_sub(cx));
        let seg_w = UnicodeWidthStr::width(seg.text.as_str());
        let clipped = if seg_w > avail {
            truncate_width(&seg.text, avail)
        } else {
            seg.text.clone()
        };
        let drawn_w = u16::try_from(UnicodeWidthStr::width(clipped.as_str())).unwrap_or(0);
        if drawn_w == 0 {
            continue;
        }
        buf.set_stringn(cx, y, &clipped, usize::from(drawn_w), seg.style);
        if let Some(url) = seg.link_url.as_deref() {
            link_hits.add_span(cx, y, drawn_w, url);
        }
        cx = cx.saturating_add(drawn_w);
    }
}

fn compile_doc_lines(doc: &DocDetail, max_w: usize, palette: &EditorialPalette) -> CompiledDoc {
    let mut lines: Vec<RenderedLine> = Vec::new();
    let mut section_line_map: Vec<(usize, usize)> = Vec::new();

    let raw_lines: Vec<&str> = doc.markdown.lines().collect();
    let mut i = 0usize;
    let mut in_code_block = false;
    let mut next_section_cursor = 0usize;

    while i < raw_lines.len() {
        let raw = raw_lines[i];
        let trimmed = raw.trim();

        if trimmed.starts_with("```") {
            in_code_block = !in_code_block;
            if !in_code_block {
                lines.push(RenderedLine::empty());
            }
            i += 1;
            continue;
        }

        if in_code_block {
            let code_w = max_w.saturating_sub(2).max(4);
            let padded = format!("  {}", truncate_width(raw, code_w));
            lines.push(RenderedLine::plain(padded, palette.code_bg()));
            i += 1;
            continue;
        }

        if trimmed.is_empty() {
            if lines.last().is_some_and(|l| !l.segments.is_empty()) {
                lines.push(RenderedLine::empty());
            }
            i += 1;
            continue;
        }

        if trimmed.starts_with('|') && trimmed.ends_with('|') && trimmed.matches('|').count() >= 2 {
            let start = i;
            while i < raw_lines.len() {
                let t = raw_lines[i].trim();
                if t.starts_with('|') && t.ends_with('|') {
                    i += 1;
                } else {
                    break;
                }
            }
            render_table_block(&raw_lines[start..i], max_w, palette, &mut lines);
            lines.push(RenderedLine::empty());
            continue;
        }

        // Plain-text banner section (`======\nTitle\n======` or `------\nTitle\n------`)
        if i + 2 < raw_lines.len()
            && is_banner_rule(trimmed)
            && is_banner_rule(raw_lines[i + 2].trim())
        {
            let banner_title = raw_lines[i + 1].trim();
            if !banner_title.is_empty() && !is_banner_rule(banner_title) {
                let level = if trimmed.starts_with('=') { 1 } else { 2 };
                let line_idx =
                    render_heading_lines(level, banner_title, max_w, palette, &mut lines);
                if let Some(sec_pos) = doc.sections[next_section_cursor..]
                    .iter()
                    .position(|s| s.heading == banner_title && s.level == level)
                {
                    let exact_idx = next_section_cursor + sec_pos;
                    section_line_map.push((exact_idx, line_idx));
                    next_section_cursor = exact_idx + 1;
                }
                i += 3;
                continue;
            }
        }

        // Standalone horizontal rule (`---`, `===`, `***`) -> clean hairline
        if is_horizontal_rule(trimmed) {
            lines.push(RenderedLine::plain(
                "─".repeat(max_w.min(48)),
                palette.rule(),
            ));
            i += 1;
            continue;
        }

        if let Some((level, heading_text)) = parse_heading_line(trimmed) {
            let line_idx = render_heading_lines(level, heading_text, max_w, palette, &mut lines);
            if let Some(sec_pos) = doc.sections[next_section_cursor..]
                .iter()
                .position(|s| s.heading == heading_text && s.level == level)
            {
                let exact_idx = next_section_cursor + sec_pos;
                section_line_map.push((exact_idx, line_idx));
                next_section_cursor = exact_idx + 1;
            }
            i += 1;
            continue;
        }

        // Standalone bracketed callout banner (e.g. `[Build with Qwen: ...]` or `[프로젝트명: ...]`)
        if trimmed.starts_with('[')
            && trimmed.ends_with(']')
            && !trimmed.contains("](")
            && trimmed.len() >= 4
        {
            let inner = trimmed[1..trimmed.len() - 1].trim();
            if !inner.is_empty() {
                let inner_w = max_w.saturating_sub(2).max(4);
                for wrapped in wrap_inline_segments(
                    parse_inline_markdown(inner, palette.primary_bold(), palette),
                    inner_w,
                ) {
                    let mut segs = Vec::with_capacity(wrapped.segments.len() + 1);
                    segs.push(StyledSegment {
                        text: "┃ ".to_string(),
                        style: palette.active_bar(),
                        link_url: None,
                    });
                    segs.extend(wrapped.segments);
                    lines.push(RenderedLine { segments: segs });
                }
                i += 1;
                continue;
            }
        }

        if let Some(quoted) = trimmed.strip_prefix('>') {
            let body = quoted.trim_start();
            let quote_style = palette.body().add_modifier(Modifier::ITALIC);
            let inner_w = max_w.saturating_sub(2).max(4);
            for wrapped in
                wrap_inline_segments(parse_inline_markdown(body, quote_style, palette), inner_w)
            {
                let mut segs = Vec::with_capacity(wrapped.segments.len() + 1);
                segs.push(StyledSegment {
                    text: "▎ ".to_string(),
                    style: palette.quote_bar(),
                    link_url: None,
                });
                segs.extend(wrapped.segments);
                lines.push(RenderedLine { segments: segs });
            }
            i += 1;
            continue;
        }

        if let Some((indent_cols, marker, marker_style, is_numbered, rest)) =
            parse_list_line(raw, palette)
        {
            let prefix_w = indent_cols + UnicodeWidthStr::width(marker.as_str());
            let inner_w = max_w.saturating_sub(prefix_w).max(8);
            let parsed = parse_lead_in_or_inline(rest, palette.body(), palette, is_numbered);
            let wrapped = wrap_inline_segments(parsed, inner_w);
            for (w_idx, wl) in wrapped.into_iter().enumerate() {
                let mut segs = Vec::with_capacity(wl.segments.len() + 2);
                if w_idx == 0 {
                    if indent_cols > 0 {
                        segs.push(StyledSegment {
                            text: " ".repeat(indent_cols),
                            style: palette.body(),
                            link_url: None,
                        });
                    }
                    segs.push(StyledSegment {
                        text: marker.clone(),
                        style: marker_style,
                        link_url: None,
                    });
                } else {
                    segs.push(StyledSegment {
                        text: " ".repeat(prefix_w),
                        style: palette.body(),
                        link_url: None,
                    });
                }
                segs.extend(wl.segments);
                lines.push(RenderedLine { segments: segs });
            }
            i += 1;
            continue;
        }

        // Concise Key: Value metadata lines (e.g. `이름: 김가경`, `GitHub 프로필 URL: https://...`)
        if let Some((key_part, val_part)) = split_key_value_line(trimmed) {
            let mut segs = Vec::new();
            segs.push(StyledSegment {
                text: key_part.to_string(),
                style: palette.sub_accent(),
                link_url: None,
            });
            segs.push(StyledSegment {
                text: ": ".to_string(),
                style: palette.rule(),
                link_url: None,
            });
            segs.extend(parse_inline_markdown(val_part, palette.body(), palette));
            lines.extend(wrap_inline_segments(segs, max_w));
            i += 1;
            continue;
        }

        let inline = parse_inline_markdown(trimmed, palette.body(), palette);
        lines.extend(wrap_inline_segments(inline, max_w));
        i += 1;
    }

    if let Some(hint) = doc.compact_hint.as_deref() {
        lines.push(RenderedLine::empty());
        lines.push(RenderedLine::plain(
            truncate_width(&format!("ℹ {hint}"), max_w),
            palette.badge_warn(),
        ));
    }

    CompiledDoc {
        lines,
        section_line_map,
    }
}

fn is_banner_rule(trimmed: &str) -> bool {
    trimmed.len() >= 6 && (trimmed.bytes().all(|b| b == b'=') || trimmed.bytes().all(|b| b == b'-'))
}

fn is_horizontal_rule(trimmed: &str) -> bool {
    trimmed.len() >= 3
        && (trimmed.bytes().all(|b| b == b'-')
            || trimmed.bytes().all(|b| b == b'=')
            || trimmed.bytes().all(|b| b == b'*'))
}

fn parse_heading_line(trimmed: &str) -> Option<(u8, &str)> {
    let hashes = trimmed.bytes().take_while(|&b| b == b'#').count();
    if (1..=6).contains(&hashes) {
        let rest = trimmed[hashes..].trim();
        if !rest.is_empty() {
            return Some((hashes as u8, rest));
        }
    }
    None
}

fn parse_list_line<'a>(
    raw: &'a str,
    palette: &EditorialPalette,
) -> Option<(usize, String, Style, bool, &'a str)> {
    let leading_spaces = raw.bytes().take_while(|&b| b == b' ').count();
    let rest = &raw[leading_spaces..];
    if let Some(body) = rest
        .strip_prefix("- [x] ")
        .or_else(|| rest.strip_prefix("- [X] "))
    {
        return Some((
            leading_spaces,
            "☑ ".to_string(),
            palette.badge_ok(),
            false,
            body,
        ));
    }
    if let Some(body) = rest.strip_prefix("- [ ] ") {
        return Some((
            leading_spaces,
            "☐ ".to_string(),
            palette.muted(),
            false,
            body,
        ));
    }
    if let Some(body) = rest.strip_prefix("- ").or_else(|| rest.strip_prefix("* ")) {
        let (glyph, style) = if leading_spaces >= 2 {
            ("◦ ", palette.sub_accent())
        } else {
            ("• ", palette.accent())
        };
        return Some((leading_spaces, glyph.to_string(), style, false, body));
    }
    // Numbered items (`1. ...`, `2. ...`)
    let digits = rest.bytes().take_while(u8::is_ascii_digit).count();
    if (1..=3).contains(&digits) && rest[digits..].starts_with(". ") {
        let body = &rest[digits + 2..];
        if !body.is_empty() {
            let marker = format!("{}. ", &rest[..digits]);
            return Some((leading_spaces, marker, palette.accent(), true, body));
        }
    }
    // Parenthesized sub-items (`(1) ...`, `(2) ...`)
    if let Some(after_open) = rest.strip_prefix('(') {
        let p_digits = after_open.bytes().take_while(u8::is_ascii_digit).count();
        if (1..=2).contains(&p_digits) && after_open[p_digits..].starts_with(") ") {
            let body = &after_open[p_digits + 2..];
            if !body.is_empty() {
                let marker = format!("({}) ", &after_open[..p_digits]);
                return Some((leading_spaces, marker, palette.warm_accent(), false, body));
            }
        }
    }
    None
}

fn split_key_value_line(trimmed: &str) -> Option<(&str, &str)> {
    let (key, val) = trimmed.split_once(": ")?;
    let key = key.trim();
    let val = val.trim();
    if key.is_empty() || val.is_empty() {
        return None;
    }
    if key.contains("http") || key.starts_with('[') || key.starts_with('`') {
        return None;
    }
    let kw = UnicodeWidthStr::width(key);
    if !(2..=28).contains(&kw) {
        return None;
    }
    Some((key, val))
}

fn parse_lead_in_or_inline(
    rest: &str,
    base_style: Style,
    palette: &EditorialPalette,
    is_numbered: bool,
) -> Vec<StyledSegment> {
    if let Some((lead, tail)) = split_key_value_line(rest) {
        let mut segs = Vec::new();
        segs.push(StyledSegment {
            text: lead.to_string(),
            style: palette.primary_bold(),
            link_url: None,
        });
        segs.push(StyledSegment {
            text: ": ".to_string(),
            style: palette.rule(),
            link_url: None,
        });
        segs.extend(parse_inline_markdown(tail, base_style, palette));
        return segs;
    }
    // Concise heading-like numbered item (no sentence-ending period, <= 56 display cols)
    let rw = UnicodeWidthStr::width(rest);
    if is_numbered
        && rw <= 56
        && !rest.ends_with('.')
        && !rest.ends_with("다.")
        && !rest.contains("http://")
        && !rest.contains("https://")
        && !rest.contains("**")
        && !rest.contains('`')
    {
        return vec![StyledSegment {
            text: rest.to_string(),
            style: palette.primary_bold(),
            link_url: None,
        }];
    }
    parse_inline_markdown(rest, base_style, palette)
}
