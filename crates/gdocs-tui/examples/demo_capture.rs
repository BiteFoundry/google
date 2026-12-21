//! Captures real `ratatui::TestBackend` frames (`120x34`) from `gdocs_tui::render`
//! using 100% English demo data and emits JSON frames for `render_frames_media.mjs`.
//!
//! Run with:
//!   DEMO_THEME_MODE=dark DEMO_FRAMES_OUT=out-dark.json cargo run -p gdocs-tui --example demo_capture
//!   DEMO_THEME_MODE=light DEMO_FRAMES_OUT=out-light.json cargo run -p gdocs-tui --example demo_capture

use std::fmt::Write as _;
use std::path::PathBuf;

use bitefoundry_theme::ThemeTokens;
use gdocs_core::{
    doc_web_view_link, DocComment, DocDetail, DocLink, DocReply, DocSection, DocSummary,
    DocTabSummary, GOOGLE_DOC_MIME,
};
use gdocs_tui::{render, FocusPane, OverlayState, TuiState};
use ratatui::backend::TestBackend;
use ratatui::buffer::Buffer;
use ratatui::style::{Color, Modifier};
use ratatui::Terminal;
use unicode_width::UnicodeWidthStr;

const DEFAULT_WIDTH: u16 = 120;
const DEFAULT_HEIGHT: u16 = 34;

fn demo_cols() -> u16 {
    std::env::var("DEMO_COLS")
        .ok()
        .and_then(|v| v.trim().parse().ok())
        .unwrap_or(DEFAULT_WIDTH)
}

fn demo_rows() -> u16 {
    std::env::var("DEMO_ROWS")
        .ok()
        .and_then(|v| v.trim().parse().ok())
        .unwrap_or(DEFAULT_HEIGHT)
}

const DOC_SPEC_ID: &str = "demo-gdocs-v041-spec";
const DOC_ROADMAP_ID: &str = "demo-q4-platform-roadmap";
const DOC_RUNBOOK_ID: &str = "demo-oncall-quota-runbook";
const DOC_SYNC_ID: &str = "demo-weekly-eng-sync";

fn env_path(name: &str) -> Option<PathBuf> {
    std::env::var_os(name)
        .filter(|value| !value.is_empty())
        .map(PathBuf::from)
}

fn is_light_mode() -> bool {
    std::env::var("DEMO_THEME_MODE")
        .map(|v| v.trim().eq_ignore_ascii_case("light"))
        .unwrap_or(false)
}

fn indexed_to_rgb(idx: u8) -> [u8; 3] {
    match idx {
        0 => [24, 26, 33],
        1 => [247, 118, 142],
        2 => [158, 206, 106],
        3 => [224, 175, 104],
        4 => [122, 162, 247],
        5 => [187, 154, 247],
        6 => [125, 207, 255],
        7 => [169, 177, 214],
        8 => [86, 95, 137],
        9 => [255, 140, 160],
        10 => [175, 224, 128],
        11 => [240, 200, 130],
        12 => [148, 184, 255],
        13 => [205, 176, 255],
        14 => [155, 222, 255],
        15 => [240, 244, 252],
        16..=231 => {
            let n = idx - 16;
            let b = n % 6;
            let g = (n / 6) % 6;
            let r = n / 36;
            let map = |v: u8| if v == 0 { 0 } else { 55 + v * 40 };
            [map(r), map(g), map(b)]
        }
        232..=255 => {
            let v = 8 + (idx - 232) * 10;
            [v, v, v]
        }
    }
}

fn theme_rgb(c: Color, fallback: [u8; 3]) -> [u8; 3] {
    match c {
        Color::Rgb(r, g, b) => [r, g, b],
        Color::Indexed(idx) => indexed_to_rgb(idx),
        _ => fallback,
    }
}

fn frame_bg_fg(tokens: &ThemeTokens) -> ([u8; 3], [u8; 3]) {
    let default_bg = if tokens.is_light() {
        [255, 255, 255]
    } else {
        [16, 18, 23]
    };
    let default_fg = if tokens.is_light() {
        [24, 28, 38]
    } else {
        [232, 236, 244]
    };
    (
        theme_rgb(tokens.bg_canvas, default_bg),
        theme_rgb(tokens.fg_primary, default_fg),
    )
}

fn modifier_to_flags(m: Modifier) -> u8 {
    let mut f = 0u8;
    if m.contains(Modifier::BOLD) {
        f |= 1;
    }
    if m.contains(Modifier::ITALIC) {
        f |= 2;
    }
    if m.contains(Modifier::DIM) {
        f |= 4;
    }
    if m.contains(Modifier::UNDERLINED) {
        f |= 8;
    }
    if m.contains(Modifier::REVERSED) {
        f |= 16;
    }
    f
}

fn write_json_str(out: &mut String, s: &str) {
    out.push('"');
    for ch in s.chars() {
        match ch {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if (c as u32) < 0x20 => {
                let _ = write!(out, "\\u{:04x}", c as u32);
            }
            c => out.push(c),
        }
    }
    out.push('"');
}

fn write_color_json(out: &mut String, c: Color) {
    match c {
        Color::Reset => out.push_str("null"),
        Color::Rgb(r, g, b) => {
            let _ = write!(out, "[{r},{g},{b}]");
        }
        Color::Indexed(idx) => {
            let [r, g, b] = indexed_to_rgb(idx);
            let _ = write!(out, "[{r},{g},{b}]");
        }
        Color::Black => out.push_str("\"Black\""),
        Color::Red => out.push_str("\"Red\""),
        Color::Green => out.push_str("\"Green\""),
        Color::Yellow => out.push_str("\"Yellow\""),
        Color::Blue => out.push_str("\"Blue\""),
        Color::Magenta => out.push_str("\"Magenta\""),
        Color::Cyan => out.push_str("\"Cyan\""),
        Color::Gray => out.push_str("\"Gray\""),
        Color::DarkGray => out.push_str("\"DarkGray\""),
        Color::LightRed => out.push_str("\"LightRed\""),
        Color::LightGreen => out.push_str("\"LightGreen\""),
        Color::LightYellow => out.push_str("\"LightYellow\""),
        Color::LightBlue => out.push_str("\"LightBlue\""),
        Color::LightMagenta => out.push_str("\"LightMagenta\""),
        Color::LightCyan => out.push_str("\"LightCyan\""),
        Color::White => out.push_str("\"White\""),
    }
}

fn normalize_cell_char(sym: &str) -> &str {
    match sym {
        "" => " ",
        "☰" => "≡",
        "★" => "*",
        "⟳" => "◎",
        "☑" => "✓",
        "☐" => "□",
        "↗" | "↳" => "›",
        "⤢" => "+",
        other => other,
    }
}

fn serialize_frame(buf: &Buffer, duration_ms: u32, bg: [u8; 3], fg: [u8; 3]) -> String {
    let area = buf.area;
    let mut out = String::with_capacity(24 * 1024);
    let _ = write!(
        out,
        "{{\"duration_ms\":{duration_ms},\"bg\":[{},{},{}],\"fg\":[{},{},{}],\"rows\":[",
        bg[0], bg[1], bg[2], fg[0], fg[1], fg[2]
    );

    for y in area.y..area.bottom() {
        if y > area.y {
            out.push(',');
        }
        out.push('[');

        let mut cur_text = String::new();
        let mut cur_fg: Option<Color> = None;
        let mut cur_bg: Option<Color> = None;
        let mut cur_flags: u8 = 0;
        let mut first_run = true;

        let flush_run = |out: &mut String,
                         first: &mut bool,
                         text: &mut String,
                         fg: Option<Color>,
                         bg: Option<Color>,
                         flags: u8| {
            if text.is_empty() {
                return;
            }
            if !*first {
                out.push(',');
            }
            *first = false;
            out.push('[');
            write_json_str(out, text);
            out.push(',');
            write_color_json(out, fg.unwrap_or(Color::Reset));
            out.push(',');
            write_color_json(out, bg.unwrap_or(Color::Reset));
            let _ = write!(out, ",{flags}]");
            text.clear();
        };

        let mut x = area.x;
        while x < area.right() {
            let cell = &buf[(x, y)];
            let sym = cell.symbol();
            let step = u16::try_from(UnicodeWidthStr::width(sym))
                .unwrap_or(1)
                .max(1);
            let piece = normalize_cell_char(sym);
            let piece_w = u16::try_from(UnicodeWidthStr::width(piece))
                .unwrap_or(1)
                .max(1);
            let pad_spaces = usize::from(step.saturating_sub(piece_w));
            let c_fg = cell.fg;
            let c_bg = cell.bg;
            let c_flags = modifier_to_flags(cell.modifier);

            if cur_fg == Some(c_fg) && cur_bg == Some(c_bg) && cur_flags == c_flags {
                cur_text.push_str(piece);
                for _ in 0..pad_spaces {
                    cur_text.push(' ');
                }
            } else {
                flush_run(
                    &mut out,
                    &mut first_run,
                    &mut cur_text,
                    cur_fg,
                    cur_bg,
                    cur_flags,
                );
                cur_text.push_str(piece);
                for _ in 0..pad_spaces {
                    cur_text.push(' ');
                }
                cur_fg = Some(c_fg);
                cur_bg = Some(c_bg);
                cur_flags = c_flags;
            }
            x = x.saturating_add(step);
        }
        flush_run(
            &mut out,
            &mut first_run,
            &mut cur_text,
            cur_fg,
            cur_bg,
            cur_flags,
        );
        out.push(']');
    }
    out.push_str("]}");
    out
}

fn render_and_capture(state: &mut TuiState, duration_ms: u32) -> String {
    let backend = TestBackend::new(demo_cols(), demo_rows());
    let mut terminal = Terminal::new(backend).expect("test terminal");
    terminal
        .draw(|frame| render(frame, state))
        .expect("render gdocs frame");
    let (bg, fg) = frame_bg_fg(state.palette.tokens());
    serialize_frame(terminal.backend().buffer(), duration_ms, bg, fg)
}

fn make_section(index: usize, level: u8, heading: &str, start: usize, end: usize) -> DocSection {
    DocSection {
        index,
        level,
        heading: heading.to_string(),
        start_utf16: start,
        end_utf16: end,
        body_start_utf16: start + heading.len() + 2,
        char_count: end.saturating_sub(start),
    }
}

fn build_summaries() -> Vec<DocSummary> {
    vec![
        DocSummary {
            doc_id: DOC_SPEC_ID.into(),
            title: "gdocs v0.4.2 Architecture Spec".into(),
            mime_type: GOOGLE_DOC_MIME.into(),
            modified_time: Some("2026-12-10T09:15:00Z".into()),
            parent_id: Some("folder-eng".into()),
            web_view_link: doc_web_view_link(DOC_SPEC_ID, None),
            owners: vec!["Elena Park".into(), "Alex Rivera".into()],
            starred: true,
        },
        DocSummary {
            doc_id: DOC_ROADMAP_ID.into(),
            title: "Q4 Platform Roadmap".into(),
            mime_type: GOOGLE_DOC_MIME.into(),
            modified_time: Some("2026-12-08T16:40:00Z".into()),
            parent_id: Some("folder-product".into()),
            web_view_link: doc_web_view_link(DOC_ROADMAP_ID, None),
            owners: vec!["Marcus Chen".into()],
            starred: true,
        },
        DocSummary {
            doc_id: DOC_RUNBOOK_ID.into(),
            title: "On-Call Runbook — Quota & Latency".into(),
            mime_type: GOOGLE_DOC_MIME.into(),
            modified_time: Some("2026-12-05T04:10:00Z".into()),
            parent_id: Some("folder-sre".into()),
            web_view_link: doc_web_view_link(DOC_RUNBOOK_ID, None),
            owners: vec!["Priya Patel".into()],
            starred: false,
        },
        DocSummary {
            doc_id: DOC_SYNC_ID.into(),
            title: "Weekly Engineering Sync Notes".into(),
            mime_type: GOOGLE_DOC_MIME.into(),
            modified_time: Some("2026-12-02T02:00:00Z".into()),
            parent_id: Some("folder-eng".into()),
            web_view_link: doc_web_view_link(DOC_SYNC_ID, None),
            owners: vec!["Elena Park".into()],
            starred: false,
        },
    ]
}

fn build_spec_doc() -> DocDetail {
    let markdown = "\
# Overview & Architecture

**BiteFoundry gdocs v0.4.2** delivers a *Modern TUI v2 borderless editorial reader*, zero-login public Docs & Drive URL reading, UTF-16 safe edits, a local HTTP API on **127.0.0.1:8794**, and **11 MCP tools**. See [Google Docs API](https://developers.google.com/docs/api) and [BiteFoundry/google](https://github.com/BiteFoundry/google).

## Core Workspace Crates

| Crate | Role | Status |
| --- | --- | --- |
| google-core | OAuth PKCE / ADC / SQLite WAL / MCP | Ready |
| gdocs-core | Multi-tab parser, UTF-16 edit, HTTP :8794 | Ready |
| gdocs-tui | Modern TUI v2 borderless editorial chrome | Ready |

### UTF-16 & Edit Safety

- Zero-login public Docs and Drive shared-link export
  - Protected trailing newline guard at `body_end - 1`
- Optimistic `writeControl.requiredRevisionId` lock & `--dry-run` diffs

## Release Checklist

- [x] Zero-login public Docs & Drive URL reading
- [x] 11 typed MCP tools (stdio + Streamable HTTP /mcp)
- [x] Modern TUI v2 tonal borderless chrome & 16 live themes
- [x] Shared zero-login Docs & Drive URL parser across CLI and MCP
";
    DocDetail {
        doc_id: DOC_SPEC_ID.into(),
        tab_id: "t.0".into(),
        tab_title: "Architecture".into(),
        title: "gdocs v0.4.2 Architecture Spec".into(),
        revision_id: "rev-spec-v042".into(),
        tabs: vec![
            DocTabSummary {
                tab_id: "t.0".into(),
                title: "Architecture".into(),
                index: 0,
                level: 0,
                parent_tab_id: None,
            },
            DocTabSummary {
                tab_id: "t.1".into(),
                title: "MCP & HTTP :8794".into(),
                index: 1,
                level: 0,
                parent_tab_id: None,
            },
        ],
        sections: vec![
            make_section(0, 1, "Overview & Architecture", 1, 320),
            make_section(1, 2, "Core Workspace Crates", 320, 620),
            make_section(2, 3, "UTF-16 & Edit Safety", 620, 840),
            make_section(3, 2, "Release Checklist", 840, 1080),
        ],
        char_count: markdown.chars().count(),
        markdown: markdown.to_string(),
        links: vec![
            DocLink {
                text: "Google Docs API".into(),
                url: "https://developers.google.com/docs/api".into(),
            },
            DocLink {
                text: "BiteFoundry/google".into(),
                url: "https://github.com/BiteFoundry/google".into(),
            },
        ],
        omitted_chars: 0,
        compact_hint: None,
        web_view_link: doc_web_view_link(DOC_SPEC_ID, Some("t.0")),
    }
}

fn build_spec_comments() -> Vec<DocComment> {
    vec![
        DocComment {
            id: "cmt-101".into(),
            author: "Alex Rivera".into(),
            content:
                "Verified surrogate-pair UTF-16 indices across all dry-run unified diff tests."
                    .into(),
            quote: Some("UTF-16 safe edits".into()),
            resolved: false,
            created_time: Some("2026-12-09T11:20:00Z".into()),
            replies: vec![DocReply {
                id: "rep-101-1".into(),
                author: "Elena Park".into(),
                content: "Merged for v0.4.2 with optimistic revisionId checks enabled.".into(),
                created_time: Some("2026-12-09T12:05:00Z".into()),
            }],
        },
        DocComment {
            id: "cmt-102".into(),
            author: "Marcus Chen".into(),
            content: "Keep compact mode default at 8,000 chars across all 11 MCP tools.".into(),
            quote: Some("11 MCP tools".into()),
            resolved: false,
            created_time: Some("2026-12-10T03:15:00Z".into()),
            replies: Vec::new(),
        },
        DocComment {
            id: "cmt-103".into(),
            author: "Priya Patel".into(),
            content: "Confirmed loopback bind and CSRF guards on 127.0.0.1:8794.".into(),
            quote: Some("127.0.0.1:8794".into()),
            resolved: true,
            created_time: Some("2026-12-08T08:00:00Z".into()),
            replies: Vec::new(),
        },
    ]
}

fn build_roadmap_doc() -> DocDetail {
    let markdown = "\
# Q4 Platform Roadmap

Quarterly milestones across **gdocs v0.4.2**, zero-login public URL reading, and the shared BiteFoundry Google Workspace engine. Track progress on [Workspace Tracker](https://github.com/BiteFoundry/google/issues).

## Release Milestones

| Target | Deliverable | Owner |
| --- | --- | --- |
| Q4 W1 | gdocs v0.4.2 — 11 MCP tools + :8794 | Elena Park |
| Q4 W2 | Zero-login public Docs & Drive URLs | Alex Rivera |
| Q4 W3 | Modern TUI v2 borderless chrome | Marcus Chen |

### Agent Integration Goals

- Sub-5ms local SQLite WAL + FTS5 document queries
- Strict `--read-only` mode across CLI, HTTP :8794, and MCP

## Exit Criteria

- [x] Zero clippy warnings under `-D warnings`
- [x] Full UTF-16 contract suite passing on CI
- [x] Publish `@bitefoundry/gdocs` v0.4.2 npm binaries
";
    DocDetail {
        doc_id: DOC_ROADMAP_ID.into(),
        tab_id: String::new(),
        tab_title: "Main".into(),
        title: "Q4 Platform Roadmap".into(),
        revision_id: "rev-roadmap-18".into(),
        tabs: vec![DocTabSummary {
            tab_id: String::new(),
            title: "Main".into(),
            index: 0,
            level: 0,
            parent_tab_id: None,
        }],
        sections: vec![
            make_section(0, 1, "Q4 Platform Roadmap", 1, 260),
            make_section(1, 2, "Release Milestones", 260, 520),
            make_section(2, 3, "Agent Integration Goals", 520, 720),
            make_section(3, 2, "Exit Criteria", 720, 920),
        ],
        char_count: markdown.chars().count(),
        markdown: markdown.to_string(),
        links: vec![DocLink {
            text: "Workspace Tracker".into(),
            url: "https://github.com/BiteFoundry/google/issues".into(),
        }],
        omitted_chars: 0,
        compact_hint: None,
        web_view_link: doc_web_view_link(DOC_ROADMAP_ID, None),
    }
}

fn build_roadmap_comments() -> Vec<DocComment> {
    vec![DocComment {
        id: "cmt-201".into(),
        author: "Elena Park".into(),
        content: "All 11 MCP tools now share the same zero-login public URL parser.".into(),
        quote: Some("Zero-login public Docs & Drive URLs".into()),
        resolved: false,
        created_time: Some("2026-12-08T14:00:00Z".into()),
        replies: Vec::new(),
    }]
}

fn set_active_doc(state: &mut TuiState, idx: usize, doc: DocDetail, comments: Vec<DocComment>) {
    state.active_doc_idx = idx;
    state.active_tab_idx = 0;
    state.active_section_idx = 0;
    state.active_comment_idx = 0;
    state.reader_scroll = 0;
    state.outline_scroll = 0;
    state.comments_scroll = 0;
    state.active_doc = Some(doc);
    state.comments = comments;
    state.doc_gen += 1;
}

fn main() {
    let light_mode = is_light_mode();
    let base_theme_id = if light_mode {
        "editorial-light"
    } else {
        "editorial-dark"
    };

    let mut state = TuiState::new_demo(base_theme_id, None);
    state.demo_workspace = None;
    state.docs = build_summaries();
    let spec_doc = build_spec_doc();
    let spec_comments = build_spec_comments();
    let roadmap_doc = build_roadmap_doc();
    let roadmap_comments = build_roadmap_comments();
    set_active_doc(&mut state, 0, spec_doc.clone(), spec_comments.clone());

    let (base_bg, base_fg) = frame_bg_fg(state.palette.tokens());
    let mut frames: Vec<String> = Vec::new();

    // Frame 1: Main editorial doc view (Documents + Outline + styled Architecture Spec)
    state.focus = FocusPane::Reader;
    state.show_comments = false;
    state.zoomed_pane = None;
    frames.push(render_and_capture(&mut state, 2200));

    // Frame 2: Comments drawer open (`c`) with English review threads
    state.show_comments = true;
    state.focus = FocusPane::Comments;
    state.active_comment_idx = 0;
    frames.push(render_and_capture(&mut state, 2100));

    // Frame 3: Command Palette (`Ctrl+K`) over the editorial workspace
    state.show_comments = false;
    state.focus = FocusPane::Reader;
    state.overlay = OverlayState::CommandPalette {
        query: String::new(),
        selected: 2,
    };
    frames.push(render_and_capture(&mut state, 1950));
    state.overlay = OverlayState::None;

    // Frame 4: Switch to Q4 Platform Roadmap document
    state.show_comments = false;
    state.focus = FocusPane::Docs;
    set_active_doc(&mut state, 1, roadmap_doc, roadmap_comments);
    frames.push(render_and_capture(&mut state, 2000));

    // Frame 5: Pane Zoom (`z`) on full-width Spec editorial reader
    set_active_doc(&mut state, 0, spec_doc, spec_comments);
    state.focus = FocusPane::Reader;
    state.zoomed_pane = Some(FocusPane::Reader);
    frames.push(render_and_capture(&mut state, 1950));

    // Frames 6-8: Live-Preview Theme Picker (`Ctrl+T`) cycling 3 distinct built-in themes
    state.zoomed_pane = None;
    state.show_comments = false;
    state.open_theme_picker();
    let theme_steps: &[&str] = if light_mode {
        &["daylight-light", "catppuccin-latte", "gruvbox-light"]
    } else {
        &["catppuccin-mocha", "tokyo-night", "gruvbox-dark"]
    };

    for theme_id in theme_steps {
        state.apply_theme_preview(theme_id);
        if let OverlayState::ThemePicker(ref mut picker) = state.overlay {
            if let Some(pos) = picker
                .filtered
                .iter()
                .position(|&idx| picker.entries[idx].id == *theme_id)
            {
                picker.selected = pos;
            }
        }
        frames.push(render_and_capture(&mut state, 950));
    }
    state.overlay = OverlayState::None;

    let mode_str = if light_mode { "light" } else { "dark" };
    let cols = demo_cols();
    let rows = demo_rows();
    let mut json_doc = String::with_capacity(frames.iter().map(String::len).sum::<usize>() + 256);
    let _ = write!(
        json_doc,
        "{{\"width\":{cols},\"height\":{rows},\"mode\":\"{mode_str}\",\"bg\":[{},{},{}],\"fg\":[{},{},{}],\"frames\":[",
        base_bg[0], base_bg[1], base_bg[2], base_fg[0], base_fg[1], base_fg[2]
    );
    for (idx, frame_json) in frames.iter().enumerate() {
        if idx > 0 {
            json_doc.push(',');
        }
        json_doc.push_str(frame_json);
    }
    json_doc.push_str("]}");

    let out_path = env_path("DEMO_FRAMES_OUT").unwrap_or_else(|| {
        PathBuf::from("target")
            .join("demo-frames")
            .join(format!("gdocs-{mode_str}.json"))
    });
    if let Some(parent) = out_path.parent() {
        std::fs::create_dir_all(parent).expect("create frames output dir");
    }
    std::fs::write(&out_path, json_doc).expect("write frames json");
    println!(
        "Wrote {} frames ({mode_str}) to {}",
        frames.len(),
        out_path.display()
    );
}
