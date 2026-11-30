//! Non-interactive ANSI print mode (`-p` / `--print` and `--pager`) reusing the same
//! editorial Markdown renderer as the interactive TUI.

use std::io::{self, IsTerminal};

use bitefoundry_theme::{detect_terminal_tier, TerminalColorTier};
use bitefoundry_tui_chrome::{lines_to_ansi_string, print_lines_with_pager, IconSet};
use gdocs_core::DocDetail;
use ratatui::text::{Line, Span};

use crate::doc_view::compile_doc_to_ratatui_lines;
use crate::palette::{EditorialPalette, THEME_EDITORIAL_AUTO};

/// Resolves the effective [`TerminalColorTier`] for non-interactive `-p` / `--pager` output.
///
/// Honors `NO_COLOR` (non-empty value) and automatically downgrades non-TTY stdout to
/// [`TerminalColorTier::NoColor`] (zero ESC bytes).
#[must_use]
pub fn resolve_print_color_tier(
    is_tty: bool,
    no_color_env: Option<&str>,
    detected: TerminalColorTier,
) -> TerminalColorTier {
    if no_color_env.is_some_and(|v| !v.is_empty()) {
        return TerminalColorTier::NoColor;
    }
    if !is_tty {
        return TerminalColorTier::NoColor;
    }
    detected
}

/// Builds styled Ratatui [`Line`]s for a [`DocDetail`] (header + compiled editorial Markdown).
#[must_use]
pub fn build_printable_doc_lines(
    doc: &DocDetail,
    width: usize,
    palette: &EditorialPalette,
    icons: IconSet,
) -> Vec<Line<'static>> {
    let max_w = width.clamp(24, 160);
    let mut lines = Vec::new();

    lines.push(Line::from(vec![
        Span::styled(format!("{} ", icons.doc), palette.accent()),
        Span::styled(doc.title.clone(), palette.primary_bold()),
    ]));

    let mut meta_parts = vec![doc.doc_id.clone()];
    if !doc.tab_title.trim().is_empty() {
        meta_parts.push(format!("Tab: {}", doc.tab_title));
    }
    if !doc.revision_id.trim().is_empty() {
        meta_parts.push(doc.revision_id.clone());
    }
    lines.push(Line::from(Span::styled(
        meta_parts.join(" · "),
        palette.muted(),
    )));

    let rule_char = if icons.is_ascii() { "-" } else { "─" };
    lines.push(Line::from(Span::styled(
        rule_char.repeat(max_w.min(64)),
        palette.brand_rule(),
    )));
    lines.push(Line::default());

    lines.extend(compile_doc_to_ratatui_lines(doc, max_w, palette, icons));
    lines
}

/// Renders a [`DocDetail`] into an ANSI SGR string quantized to `tier`.
///
/// When `tier == TerminalColorTier::NoColor`, the returned string contains zero `\x1b` bytes.
#[must_use]
pub fn render_doc_ansi_string(
    doc: &DocDetail,
    width: usize,
    theme_name: Option<&str>,
    tier: TerminalColorTier,
    icons: IconSet,
) -> String {
    let catalog = EditorialPalette::builtin_catalog();
    let requested = theme_name
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or(THEME_EDITORIAL_AUTO);
    let base = EditorialPalette::resolve(requested, &catalog, true, None);
    let tokens = base.tokens().clone();
    let palette = EditorialPalette::from_tokens_for_tier(base.resolved_id, tokens, tier);
    let lines = build_printable_doc_lines(doc, width, &palette, icons);
    lines_to_ansi_string(&lines, tier)
}

/// Prints a [`DocDetail`] to stdout (or pipes through `$PAGER` when `use_pager == true`)
/// without entering the alternate screen.
pub fn print_doc_ansi(
    doc: &DocDetail,
    theme_name: Option<&str>,
    use_pager: bool,
    no_nerd_fonts: bool,
) -> io::Result<()> {
    let is_tty = io::stdout().is_terminal();
    let no_color_env = std::env::var("NO_COLOR").ok();
    let tier = resolve_print_color_tier(is_tty, no_color_env.as_deref(), detect_terminal_tier());
    let icons = IconSet::resolve(no_nerd_fonts);

    let width = ratatui::crossterm::terminal::size()
        .map(|(w, _)| usize::from(w).clamp(40, 120))
        .unwrap_or(88);

    let catalog = EditorialPalette::builtin_catalog();
    let requested = theme_name
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or(THEME_EDITORIAL_AUTO);
    let base = EditorialPalette::resolve(requested, &catalog, true, None);
    let tokens = base.tokens().clone();
    let palette = EditorialPalette::from_tokens_for_tier(base.resolved_id, tokens, tier);
    let lines = build_printable_doc_lines(doc, width, &palette, icons);
    print_lines_with_pager(&lines, tier, use_pager)
}
