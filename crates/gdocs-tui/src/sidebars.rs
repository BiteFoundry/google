//! Borderless RTT-style left sidebar (`─ Documents ─` + `─ Outline ─`)
//! and toggleable right sidebar (`─ Comments ─`).

use bitefoundry_tui_mouse::ScrollbarGeom;
use ratatui::buffer::Buffer;
use ratatui::layout::Rect;
use unicode_width::UnicodeWidthStr;

use crate::chrome::{
    format_thousands, render_hairline_scrollbar, render_section_header, truncate_width_ascii,
};
use crate::doc_view::wrap_plain_text;
use crate::hitmap::{HitTarget, ScrollId};
use crate::state::{FocusPane, TuiState};

/// Renders the left borderless pane (`─ Documents ─` on top + `─ Outline ─` below).
pub fn render_left_sidebar(buf: &mut Buffer, area: Rect, state: &mut TuiState) {
    if area.width < 8 || area.height < 4 {
        return;
    }
    // Split vertically: adapt Documents height when only 1-2 docs are loaded so the left
    // sidebar never wastes half its height on empty space above Outline.
    let docs_h = if state.docs.len() <= 2 {
        let compact = u32::try_from(state.docs.len()).unwrap_or(1) + 2;
        compact.max(4).min(u32::from(area.height.saturating_sub(4))) as u16
    } else {
        ((u32::from(area.height) * 42) / 100)
            .max(5)
            .min(u32::from(area.height.saturating_sub(3))) as u16
    };
    let docs_area = Rect::new(area.x, area.y, area.width, docs_h);
    let outline_area = Rect::new(
        area.x,
        area.y.saturating_add(docs_h),
        area.width,
        area.height.saturating_sub(docs_h),
    );

    render_docs_section(buf, docs_area, state);
    render_outline_section(buf, outline_area, state);
}

/// Renders the `Documents` list section (used in the left sidebar or full-screen when zoomed).
pub fn render_docs_section(buf: &mut Buffer, area: Rect, state: &mut TuiState) {
    if area.height < 2 {
        return;
    }
    state.metrics.left_area = area;
    let header_rect = Rect::new(area.x, area.y, area.width, 1);
    let title = format!("Documents ({})", state.docs.len());
    let ascii = state.icons.is_ascii();
    let mut frame_styles = state.palette.frame_styles();
    frame_styles.ascii = ascii;
    render_section_header(
        buf,
        header_rect,
        &title,
        state.focus == FocusPane::Docs,
        &frame_styles,
    );

    let list_y = area.y.saturating_add(1);
    let list_h = area.height.saturating_sub(1);
    let viewport = usize::from(list_h);
    state.metrics.docs_viewport_rows = viewport;
    state.metrics.docs_content_len = state.docs.len();

    let max_scroll = state.docs.len().saturating_sub(viewport);
    if state.docs_scroll > max_scroll {
        state.docs_scroll = max_scroll;
    }

    // Inset scrollbar 1 col from the adjacent right vertical divider so `││` never collides.
    let track_x = area.right().saturating_sub(2);
    let text_w = usize::from(area.width.saturating_sub(3)).max(1);
    for (row_offset, (idx, summary)) in state
        .docs
        .iter()
        .enumerate()
        .skip(state.docs_scroll)
        .take(viewport)
        .enumerate()
    {
        let y = list_y.saturating_add(row_offset as u16);
        let row_rect = Rect::new(area.x, y, area.width.saturating_sub(2), 1);
        let selected = idx == state.active_doc_idx;
        let hovered = !selected && state.hover.is_hovered(row_rect);

        let style = if selected {
            state.palette.selected()
        } else if hovered {
            state.palette.hover()
        } else {
            state.palette.body()
        };

        let mut cx = area.x;
        let mut rem_w = text_w;
        if selected {
            let bar_style = state.palette.active_bar().bg(style.bg.unwrap_or_default());
            let bar = if ascii { "| " } else { "┃ " };
            buf.set_stringn(cx, y, bar, 2.min(rem_w), bar_style);
        } else {
            buf.set_stringn(cx, y, "  ", 2.min(rem_w), style);
        }
        cx = cx.saturating_add(2);
        rem_w = rem_w.saturating_sub(2);

        if summary.starred && rem_w >= 2 {
            let star_style = if let Some(bg) = style.bg {
                state.palette.star().bg(bg)
            } else {
                state.palette.star()
            };
            let star_glyph = if ascii { "* " } else { "★ " };
            buf.set_stringn(cx, y, star_glyph, 2, star_style);
            cx = cx.saturating_add(2);
            rem_w = rem_w.saturating_sub(2);
        }

        if rem_w > 0 {
            let label = truncate_width_ascii(&summary.title, rem_w, ascii);
            let pad = rem_w.saturating_sub(UnicodeWidthStr::width(label.as_str()));
            buf.set_stringn(cx, y, format!("{label}{}", " ".repeat(pad)), rem_w, style);
        }
        state.hitmap.push(row_rect, HitTarget::DocRow(idx));
    }

    let track = Rect::new(track_x, list_y, 1, list_h);
    let geom = ScrollbarGeom::new(track, state.docs.len(), viewport, state.docs_scroll);
    render_hairline_scrollbar(
        buf,
        geom,
        &state.palette,
        state.scrollbar_drag.active_id() == Some(ScrollId::Docs),
        ascii,
    );
    if geom.is_scrollable() {
        state.hitmap.push(
            track,
            HitTarget::Scrollbar {
                id: ScrollId::Docs,
                geom,
            },
        );
    }
}

/// Renders the `Outline` heading section (used in the left sidebar or full-screen when zoomed).
pub fn render_outline_section(buf: &mut Buffer, area: Rect, state: &mut TuiState) {
    if area.height < 2 {
        return;
    }
    state.metrics.outline_area = area;
    state.clamp_outline_scroll();
    let header_rect = Rect::new(area.x, area.y, area.width, 1);
    let ascii = state.icons.is_ascii();
    let mut frame_styles = state.palette.frame_styles();
    frame_styles.ascii = ascii;
    render_section_header(
        buf,
        header_rect,
        "Outline",
        state.focus == FocusPane::Outline,
        &frame_styles,
    );

    let list_y = area.y.saturating_add(1);
    let list_h = usize::from(area.height.saturating_sub(1));
    let Some(doc) = state.active_doc.as_ref() else {
        return;
    };

    if doc.sections.is_empty() {
        let p = &state.palette;
        let inner_w = usize::from(area.width.saturating_sub(3)).max(4);
        let est_mins = (doc.char_count / 600).max(1);
        let is_drive = doc.web_view_link.contains("drive.google.com");
        let kind_label = if is_drive { "Drive file" } else { "Google Doc" };
        let rows: [(&str, String); 4] = [
            ("Type", kind_label.to_string()),
            ("Chars", format_thousands(doc.char_count)),
            ("Links", doc.links.len().to_string()),
            ("Read", format!("~{est_mins} min")),
        ];
        for (idx, (k, v)) in rows.iter().enumerate().take(list_h) {
            let y = list_y.saturating_add(idx as u16);
            let key_txt = format!("{k:<6}");
            let kw = u16::try_from(UnicodeWidthStr::width(key_txt.as_str())).unwrap_or(6);
            buf.set_stringn(
                area.x.saturating_add(2),
                y,
                &key_txt,
                usize::from(kw),
                p.sub_accent(),
            );
            let val_w = inner_w.saturating_sub(usize::from(kw) + 1);
            if val_w > 0 {
                buf.set_stringn(
                    area.x
                        .saturating_add(2)
                        .saturating_add(kw)
                        .saturating_add(1),
                    y,
                    truncate_width_ascii(v, val_w, ascii),
                    val_w,
                    p.body(),
                );
            }
        }
        return;
    }

    let text_w = usize::from(area.width.saturating_sub(1));
    for (section_idx, sec) in doc
        .sections
        .iter()
        .enumerate()
        .skip(state.outline_scroll)
        .take(list_h)
    {
        let y = list_y.saturating_add((section_idx - state.outline_scroll) as u16);
        let row_rect = Rect::new(area.x, y, area.width.saturating_sub(1), 1);
        let active = section_idx == state.active_section_idx;
        let hovered = !active && state.hover.is_hovered(row_rect);

        let indent = usize::from(sec.level.saturating_sub(1)).min(3) * 2;
        let style = if active && state.focus == FocusPane::Outline {
            state.palette.selected()
        } else if active {
            state.palette.accent()
        } else if hovered {
            state.palette.hover()
        } else if sec.level == 1 {
            state.palette.primary()
        } else if sec.level == 2 {
            state.palette.body()
        } else {
            state.palette.muted()
        };

        if active {
            let bar_style = if let Some(bg) = style.bg {
                state.palette.active_bar().bg(bg)
            } else {
                state.palette.active_bar()
            };
            let bar = if ascii { "| " } else { "┃ " };
            buf.set_stringn(area.x, y, bar, 2.min(text_w), bar_style);
        } else {
            buf.set_stringn(area.x, y, "  ", 2.min(text_w), style);
        }
        let rem_w = text_w.saturating_sub(2);
        if rem_w > 0 {
            let raw = format!("{}{}", " ".repeat(indent), sec.heading);
            let label = truncate_width_ascii(&raw, rem_w, ascii);
            let pad = rem_w.saturating_sub(UnicodeWidthStr::width(label.as_str()));
            buf.set_stringn(
                area.x.saturating_add(2),
                y,
                format!("{label}{}", " ".repeat(pad)),
                rem_w,
                style,
            );
        }
        state
            .hitmap
            .push(row_rect, HitTarget::SectionRow(section_idx));
    }
}

/// Renders the toggleable right borderless pane (`─ Comments ─`).
pub fn render_right_comments(buf: &mut Buffer, area: Rect, state: &mut TuiState) {
    if area.width < 12 || area.height < 3 {
        return;
    }
    state.metrics.comments_area = area;

    let open_count = state.unresolved_comment_count();
    let header_title = format!("Comments ({open_count} open)");
    let ascii = state.icons.is_ascii();
    let mut frame_styles = state.palette.frame_styles();
    frame_styles.ascii = ascii;
    render_section_header(
        buf,
        Rect::new(area.x, area.y, area.width, 1),
        &header_title,
        state.focus == FocusPane::Comments,
        &frame_styles,
    );

    let body_y = area.y.saturating_add(1);
    let body_h = area.height.saturating_sub(1);
    let viewport = usize::from(body_h);
    state.metrics.comments_viewport_rows = viewport;

    // Leave a 1-col empty gutter between the hairline scrollbar and the outer frame right `│`.
    let inner_x = area.x.saturating_add(1);
    let track_x = area.right().saturating_sub(2);
    let inner_w = usize::from(area.width.saturating_sub(4)).max(6);

    if state.comments.is_empty() {
        buf.set_stringn(
            inner_x,
            body_y,
            "No comments on this document.",
            inner_w,
            state.palette.muted(),
        );
        state.metrics.comments_content_len = 1;
        return;
    }

    // Flatten comment threads into virtual lines tagged with owning comment index.
    struct CommentLine {
        comment_idx: usize,
        kind: CommentLineKind,
        text: String,
        badge: Option<(String, bool)>,
    }
    enum CommentLineKind {
        Header,
        Quote,
        Body,
        ReplyAuthor,
        ReplyBody,
        Blank,
    }

    let reply_prefix = if ascii { ">" } else { "↳" };
    let mut lines: Vec<CommentLine> = Vec::new();
    for (c_idx, cmt) in state.comments.iter().enumerate() {
        let badge = if cmt.resolved {
            (format!("{} resolved", state.icons.success), true)
        } else {
            (format!("{} open", state.icons.active_dot), false)
        };
        lines.push(CommentLine {
            comment_idx: c_idx,
            kind: CommentLineKind::Header,
            text: cmt.author.clone(),
            badge: Some(badge),
        });
        if let Some(quote) = cmt.quote.as_deref() {
            for qline in wrap_plain_text(quote, inner_w.saturating_sub(2).max(4)) {
                lines.push(CommentLine {
                    comment_idx: c_idx,
                    kind: CommentLineKind::Quote,
                    text: qline,
                    badge: None,
                });
            }
        }
        for bline in wrap_plain_text(&cmt.content, inner_w) {
            lines.push(CommentLine {
                comment_idx: c_idx,
                kind: CommentLineKind::Body,
                text: bline,
                badge: None,
            });
        }
        for reply in &cmt.replies {
            lines.push(CommentLine {
                comment_idx: c_idx,
                kind: CommentLineKind::ReplyAuthor,
                text: format!("{reply_prefix} {}", reply.author),
                badge: None,
            });
            for rline in wrap_plain_text(&reply.content, inner_w.saturating_sub(2).max(4)) {
                lines.push(CommentLine {
                    comment_idx: c_idx,
                    kind: CommentLineKind::ReplyBody,
                    text: rline,
                    badge: None,
                });
            }
        }
        lines.push(CommentLine {
            comment_idx: c_idx,
            kind: CommentLineKind::Blank,
            text: String::new(),
            badge: None,
        });
    }

    state.metrics.comments_content_len = lines.len();
    let max_scroll = lines.len().saturating_sub(viewport);
    if state.comments_scroll > max_scroll {
        state.comments_scroll = max_scroll;
    }

    for (row_offset, line) in lines
        .iter()
        .skip(state.comments_scroll)
        .take(viewport)
        .enumerate()
    {
        let y = body_y.saturating_add(row_offset as u16);
        let row_rect = Rect::new(area.x, y, area.width.saturating_sub(2), 1);
        let is_selected =
            line.comment_idx == state.active_comment_idx && state.focus == FocusPane::Comments;

        match line.kind {
            CommentLineKind::Header => {
                let (badge_txt, resolved) = line
                    .badge
                    .as_ref()
                    .map_or(("", false), |(s, r)| (s.as_str(), *r));
                let badge_w = UnicodeWidthStr::width(badge_txt);
                let author_budget = inner_w.saturating_sub(badge_w + 1).max(4);
                let author = truncate_width_ascii(&line.text, author_budget, ascii);
                let author_style = if is_selected {
                    state.palette.selected()
                } else {
                    state.palette.primary_bold()
                };
                buf.set_stringn(inner_x, y, &author, author_budget, author_style);
                if !badge_txt.is_empty() && inner_w > badge_w {
                    let bx = inner_x.saturating_add((inner_w - badge_w) as u16);
                    let b_style = if resolved {
                        state.palette.badge_ok()
                    } else {
                        state.palette.badge_warn()
                    };
                    buf.set_stringn(bx, y, badge_txt, badge_w, b_style);
                }
            }
            CommentLineKind::Quote => {
                let bar = if ascii { "| " } else { "▎ " };
                buf.set_stringn(inner_x, y, bar, 2, state.palette.quote_bar());
                buf.set_stringn(
                    inner_x.saturating_add(2),
                    y,
                    truncate_width_ascii(&line.text, inner_w.saturating_sub(2), ascii),
                    inner_w.saturating_sub(2),
                    state.palette.muted(),
                );
            }
            CommentLineKind::Body => {
                buf.set_stringn(
                    inner_x,
                    y,
                    truncate_width_ascii(&line.text, inner_w, ascii),
                    inner_w,
                    state.palette.body(),
                );
            }
            CommentLineKind::ReplyAuthor => {
                buf.set_stringn(
                    inner_x.saturating_add(1),
                    y,
                    truncate_width_ascii(&line.text, inner_w.saturating_sub(1), ascii),
                    inner_w.saturating_sub(1),
                    state.palette.primary(),
                );
            }
            CommentLineKind::ReplyBody => {
                buf.set_stringn(
                    inner_x.saturating_add(2),
                    y,
                    truncate_width_ascii(&line.text, inner_w.saturating_sub(2), ascii),
                    inner_w.saturating_sub(2),
                    state.palette.muted(),
                );
            }
            CommentLineKind::Blank => {}
        }

        if !matches!(line.kind, CommentLineKind::Blank) {
            state
                .hitmap
                .push(row_rect, HitTarget::CommentRow(line.comment_idx));
        }
    }

    let track = Rect::new(track_x, body_y, 1, body_h);
    let geom = ScrollbarGeom::new(track, lines.len(), viewport, state.comments_scroll);
    render_hairline_scrollbar(
        buf,
        geom,
        &state.palette,
        state.scrollbar_drag.active_id() == Some(ScrollId::Comments),
        ascii,
    );
    if geom.is_scrollable() {
        state.hitmap.push(
            track,
            HitTarget::Scrollbar {
                id: ScrollId::Comments,
                geom,
            },
        );
    }
}
