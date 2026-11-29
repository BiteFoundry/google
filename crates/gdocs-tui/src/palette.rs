//! Editorial palette wrapping `bitefoundry-theme v0.3.0` (`SemanticStyles` + OSC 11).
//!
//! Provides a calm 4-step neutral contrast ladder (`primary_bold`, `primary`, `body`, `muted`,
//! `rule`) with ZERO `Modifier::DIM` and zero heavy background fills on `editorial-*` themes,
//! while remaining 100% compatible with all 16 built-in `bitefoundry-theme` presets.

use bitefoundry_theme::{
    builtin_theme, discover_themes, editorial_dark, editorial_light, normalize_theme_id,
    resolve_auto_theme_id, SemanticStyles, TerminalBrightness, ThemeCatalog, ThemeTokens,
};
use ratatui::style::{Color, Modifier, Style};

/// Default automatic editorial theme identifier.
pub const THEME_EDITORIAL_AUTO: &str = "editorial-auto";
/// Light editorial theme identifier.
pub const THEME_EDITORIAL_LIGHT: &str = "editorial-light";
/// Dark editorial theme identifier.
pub const THEME_EDITORIAL_DARK: &str = "editorial-dark";

/// Resolves `"editorial-auto"` into `"editorial-light"` or `"editorial-dark"`.
///
/// When OSC 11 probing returns a concrete brightness, [`resolve_auto_theme_id`] chooses the
/// matching editorial palette. When probing returns `None` (non-TTY, CI, or `NO_COLOR`),
/// `--demo` and tests deterministically fall back to `"editorial-light"`, while interactive
/// live sessions fall back to `"editorial-dark"`.
#[must_use]
pub fn resolve_editorial_auto_id(
    probed_brightness: Option<TerminalBrightness>,
    demo_or_test: bool,
) -> &'static str {
    match probed_brightness {
        Some(b) => resolve_auto_theme_id(Some(b), THEME_EDITORIAL_DARK, THEME_EDITORIAL_LIGHT),
        None if demo_or_test => THEME_EDITORIAL_LIGHT,
        None => THEME_EDITORIAL_DARK,
    }
}

/// Editorial role palette backed by [`SemanticStyles`] (`bitefoundry-theme v0.3.0`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EditorialPalette {
    /// Canonical resolved theme ID (e.g. `"editorial-light"`, `"tokyo-night"`).
    pub resolved_id: String,
    /// Wrapped semantic style table from `bitefoundry-theme`.
    pub styles: SemanticStyles,
}

impl EditorialPalette {
    /// Builds a palette directly from resolved [`ThemeTokens`] and its canonical ID.
    #[must_use]
    pub fn from_tokens(resolved_id: impl Into<String>, tokens: ThemeTokens) -> Self {
        Self {
            resolved_id: resolved_id.into(),
            styles: SemanticStyles::new(tokens),
        }
    }

    /// Resolves a requested theme name (including `"editorial-auto"`, aliases, or any catalog
    /// entry) using an optional pre-probed OSC 11 terminal brightness.
    #[must_use]
    pub fn resolve(
        requested: &str,
        catalog: &ThemeCatalog,
        demo_or_test: bool,
        probed_brightness: Option<TerminalBrightness>,
    ) -> Self {
        let norm = normalize_theme_id(requested);
        if norm.is_empty() || norm == THEME_EDITORIAL_AUTO || norm == "auto" {
            let chosen = resolve_editorial_auto_id(probed_brightness, demo_or_test);
            let tokens = catalog
                .get(chosen)
                .map(|e| e.tokens.clone())
                .or_else(|| builtin_theme(chosen))
                .unwrap_or_else(|| {
                    if chosen == THEME_EDITORIAL_LIGHT {
                        editorial_light()
                    } else {
                        editorial_dark()
                    }
                });
            return Self::from_tokens(chosen, tokens);
        }

        if let Some(entry) = catalog.get(&norm) {
            return Self::from_tokens(entry.id.clone(), entry.tokens.clone());
        }
        if let Some(tokens) = builtin_theme(&norm) {
            return Self::from_tokens(norm, tokens);
        }

        let fallback = if demo_or_test {
            (THEME_EDITORIAL_LIGHT, editorial_light())
        } else {
            (THEME_EDITORIAL_DARK, editorial_dark())
        };
        Self::from_tokens(fallback.0, fallback.1)
    }

    /// Returns the built-in 16-theme catalog (`discover_themes(&[])`).
    #[must_use]
    pub fn builtin_catalog() -> ThemeCatalog {
        discover_themes(&[])
    }

    /// Returns a reference to the underlying [`ThemeTokens`].
    #[must_use]
    pub fn tokens(&self) -> &ThemeTokens {
        self.styles.tokens()
    }

    /// Returns `true` when this palette uses a transparent editorial canvas (`bg_canvas == Reset`).
    #[must_use]
    pub fn is_transparent_editorial(&self) -> bool {
        let t = self.tokens();
        t.no_color || t.bg_canvas == Color::Reset
    }

    /// Returns `true` when this palette is one of the built-in neutral `editorial-*` presets.
    #[must_use]
    pub fn is_editorial_preset(&self) -> bool {
        matches!(
            self.resolved_id.as_str(),
            THEME_EDITORIAL_LIGHT | THEME_EDITORIAL_DARK | "default"
        )
    }

    /// Returns `true` when this palette targets a light terminal surface.
    #[must_use]
    pub fn is_light(&self) -> bool {
        if self.resolved_id.contains("light")
            || matches!(
                self.resolved_id.as_str(),
                "solarized-light" | "catppuccin-latte" | "github-light" | "rose-pine-dawn"
            )
        {
            return true;
        }
        match self.tokens().fg_primary {
            Color::Rgb(r, g, b) => {
                (u32::from(r) * 299 + u32::from(g) * 587 + u32::from(b) * 114) < 128_000
            }
            _ => false,
        }
    }

    fn docs_blue_fg(&self) -> Color {
        let t = self.tokens();
        if !self.is_editorial_preset() {
            return t.accent;
        }
        if self.is_light() {
            Color::Rgb(26, 115, 232) // Google Docs Blue #1A73E8
        } else {
            Color::Rgb(102, 157, 246) // Google Docs Blue Dark #669DF6
        }
    }

    fn docs_sub_fg(&self) -> Color {
        let t = self.tokens();
        if !self.is_editorial_preset() {
            return t.info;
        }
        if self.is_light() {
            Color::Rgb(0, 123, 131) // Google Workspace Teal #007B83
        } else {
            Color::Rgb(79, 209, 197) // Luminous Teal #4FD1C5
        }
    }

    fn docs_warm_fg(&self) -> Color {
        let t = self.tokens();
        if !self.is_editorial_preset() {
            return t.accent_soft;
        }
        if self.is_light() {
            Color::Rgb(94, 53, 177) // Editorial Indigo #5E35B1
        } else {
            Color::Rgb(179, 157, 219) // Soft Periwinkle #B39DDB
        }
    }

    /// Base canvas style (transparent on `editorial-*` and `default`; tinted on filled themes).
    #[must_use]
    pub fn canvas(&self) -> Style {
        let t = self.tokens();
        if t.no_color {
            return Style::default();
        }
        let mut s = Style::default().fg(t.fg_secondary);
        if t.bg_canvas != Color::Reset {
            s = s.bg(t.bg_canvas);
        }
        s
    }

    /// Step 1: Highest emphasis bold text (titles, H1/H2 headings, active labels).
    #[must_use]
    pub fn primary_bold(&self) -> Style {
        let t = self.tokens();
        if t.no_color {
            Style::default().add_modifier(Modifier::BOLD)
        } else {
            Style::default()
                .fg(t.fg_primary)
                .add_modifier(Modifier::BOLD)
        }
    }

    /// Step 2: Primary foreground text (list labels, active items, strong text).
    #[must_use]
    pub fn primary(&self) -> Style {
        let t = self.tokens();
        if t.no_color {
            Style::default()
        } else {
            Style::default().fg(t.fg_primary)
        }
    }

    /// Step 3: Comfortable editorial body copy (zero `Modifier::DIM`).
    #[must_use]
    pub fn body(&self) -> Style {
        let t = self.tokens();
        if t.no_color {
            Style::default()
        } else {
            Style::default().fg(t.fg_secondary)
        }
    }

    /// Step 4: Calm secondary/metadata copy (explicitly avoids `Modifier::DIM`).
    #[must_use]
    pub fn muted(&self) -> Style {
        let t = self.tokens();
        if t.no_color {
            Style::default()
        } else {
            Style::default().fg(t.fg_muted)
        }
    }

    /// Hairline frame and pane divider style (explicitly avoids `Modifier::DIM`).
    #[must_use]
    pub fn rule(&self) -> Style {
        let t = self.tokens();
        if t.no_color {
            Style::default()
        } else {
            Style::default().fg(t.divider)
        }
    }

    /// Focused frame/divider highlight style (Google Docs Blue on editorial presets).
    #[must_use]
    pub fn rule_focused(&self) -> Style {
        let t = self.tokens();
        if t.no_color {
            Style::default().add_modifier(Modifier::BOLD)
        } else if self.is_editorial_preset() {
            Style::default().fg(self.docs_blue_fg())
        } else {
            Style::default().fg(t.border_focus)
        }
    }

    /// Single-row selection style (soft Google Docs blue tint on editorial presets).
    #[must_use]
    pub fn selected(&self) -> Style {
        let t = self.tokens();
        if t.no_color || t.ansi16_only {
            Style::default().add_modifier(Modifier::REVERSED | Modifier::BOLD)
        } else if self.is_editorial_preset() {
            if self.is_light() {
                Style::default()
                    .fg(Color::Rgb(23, 78, 166))
                    .bg(Color::Rgb(232, 240, 254))
                    .add_modifier(Modifier::BOLD)
            } else {
                Style::default()
                    .fg(Color::Rgb(210, 227, 252))
                    .bg(Color::Rgb(29, 45, 68))
                    .add_modifier(Modifier::BOLD)
            }
        } else {
            let mut style = Style::default()
                .bg(t.bg_selected)
                .add_modifier(Modifier::BOLD);
            if t.selection_fg != Color::Reset {
                style = style.fg(t.selection_fg);
            } else if t.fg_primary != Color::Reset {
                style = style.fg(t.fg_primary);
            }
            style
        }
    }

    /// Subtle pointer hover style for clickable rows and controls.
    #[must_use]
    pub fn hover(&self) -> Style {
        let t = self.tokens();
        if t.no_color || t.ansi16_only {
            Style::default().add_modifier(Modifier::UNDERLINED)
        } else if self.is_editorial_preset() {
            Style::default()
                .fg(self.docs_blue_fg())
                .add_modifier(Modifier::UNDERLINED)
        } else if t.bg_elevated != Color::Reset && t.bg_elevated != t.bg_canvas {
            Style::default().fg(t.fg_primary).bg(t.bg_elevated)
        } else {
            Style::default()
                .fg(t.fg_primary)
                .add_modifier(Modifier::UNDERLINED)
        }
    }

    /// Primary Google Docs brand accent (bold blue on editorial presets, theme accent otherwise).
    #[must_use]
    pub fn accent(&self) -> Style {
        let t = self.tokens();
        if t.no_color {
            Style::default().add_modifier(Modifier::BOLD)
        } else if self.is_editorial_preset() {
            Style::default()
                .fg(self.docs_blue_fg())
                .add_modifier(Modifier::BOLD)
        } else {
            self.styles.accent_bold_style()
        }
    }

    /// Secondary harmonic accent (Google Workspace Teal — used for H2 headings and key-value keys).
    #[must_use]
    pub fn sub_accent(&self) -> Style {
        let t = self.tokens();
        if t.no_color {
            Style::default().add_modifier(Modifier::BOLD)
        } else {
            Style::default()
                .fg(self.docs_sub_fg())
                .add_modifier(Modifier::BOLD)
        }
    }

    /// Tertiary warm accent (Editorial Indigo — used for H3 headings, numbered lead-ins, and tags).
    #[must_use]
    pub fn warm_accent(&self) -> Style {
        let t = self.tokens();
        if t.no_color {
            Style::default().add_modifier(Modifier::BOLD)
        } else {
            Style::default()
                .fg(self.docs_warm_fg())
                .add_modifier(Modifier::BOLD)
        }
    }

    /// Google Docs signature hairline rule (H1 underline, sticky header left accent bar).
    #[must_use]
    pub fn brand_rule(&self) -> Style {
        let t = self.tokens();
        if t.no_color {
            Style::default().add_modifier(Modifier::BOLD)
        } else {
            Style::default().fg(self.docs_blue_fg())
        }
    }

    /// Active vertical indicator bar `┃` (Google Docs left-rail accent).
    #[must_use]
    pub fn active_bar(&self) -> Style {
        let t = self.tokens();
        if t.no_color {
            Style::default().add_modifier(Modifier::BOLD)
        } else {
            Style::default()
                .fg(self.docs_blue_fg())
                .add_modifier(Modifier::BOLD)
        }
    }

    /// Soft Google Docs Blue pill (`[DOC]`, active tab, `[↗ Open]` CTA, signed-in account pill).
    #[must_use]
    pub fn brand_pill(&self) -> Style {
        let t = self.tokens();
        if t.no_color || t.ansi16_only {
            Style::default().add_modifier(Modifier::REVERSED | Modifier::BOLD)
        } else if self.is_light() {
            Style::default()
                .fg(Color::Rgb(23, 78, 166))
                .bg(Color::Rgb(232, 240, 254))
                .add_modifier(Modifier::BOLD)
        } else {
            Style::default()
                .fg(Color::Rgb(138, 180, 248))
                .bg(Color::Rgb(30, 50, 82))
                .add_modifier(Modifier::BOLD)
        }
    }

    /// High-contrast Google Docs Blue CTA button hover state.
    #[must_use]
    pub fn brand_pill_hover(&self) -> Style {
        let t = self.tokens();
        if t.no_color || t.ansi16_only {
            Style::default().add_modifier(Modifier::REVERSED | Modifier::BOLD)
        } else if self.is_light() {
            Style::default()
                .fg(Color::Rgb(255, 255, 255))
                .bg(Color::Rgb(26, 115, 232))
                .add_modifier(Modifier::BOLD)
        } else {
            Style::default()
                .fg(Color::Rgb(13, 17, 23))
                .bg(Color::Rgb(102, 157, 246))
                .add_modifier(Modifier::BOLD)
        }
    }

    /// Soft Emerald pill (`Public` zero-login badge, `[TXT]` chip).
    #[must_use]
    pub fn ok_pill(&self) -> Style {
        let t = self.tokens();
        if t.no_color || t.ansi16_only {
            Style::default().add_modifier(Modifier::BOLD)
        } else if self.is_light() {
            Style::default()
                .fg(Color::Rgb(19, 115, 51))
                .bg(Color::Rgb(230, 244, 234))
                .add_modifier(Modifier::BOLD)
        } else {
            Style::default()
                .fg(Color::Rgb(129, 201, 149))
                .bg(Color::Rgb(22, 51, 38))
                .add_modifier(Modifier::BOLD)
        }
    }

    /// Soft Amber pill (`Demo` mode badge, attention pills).
    #[must_use]
    pub fn warn_pill(&self) -> Style {
        let t = self.tokens();
        if t.no_color || t.ansi16_only {
            Style::default().add_modifier(Modifier::BOLD)
        } else if self.is_light() {
            Style::default()
                .fg(Color::Rgb(176, 96, 0))
                .bg(Color::Rgb(254, 247, 224))
                .add_modifier(Modifier::BOLD)
        } else {
            Style::default()
                .fg(Color::Rgb(253, 214, 99))
                .bg(Color::Rgb(58, 44, 18))
                .add_modifier(Modifier::BOLD)
        }
    }

    /// Soft Indigo pill (`[MD]` chip).
    #[must_use]
    pub fn indigo_pill(&self) -> Style {
        let t = self.tokens();
        if t.no_color || t.ansi16_only {
            Style::default().add_modifier(Modifier::BOLD)
        } else if self.is_light() {
            Style::default()
                .fg(Color::Rgb(94, 53, 177))
                .bg(Color::Rgb(237, 231, 246))
                .add_modifier(Modifier::BOLD)
        } else {
            Style::default()
                .fg(Color::Rgb(206, 147, 216))
                .bg(Color::Rgb(42, 32, 66))
                .add_modifier(Modifier::BOLD)
        }
    }

    /// Highlighted shortcut keycap (`r`, `c`, `^T`, `/`, `q`) inside top/bottom bars.
    #[must_use]
    pub fn keycap(&self) -> Style {
        let t = self.tokens();
        if t.no_color {
            Style::default().add_modifier(Modifier::BOLD)
        } else {
            Style::default()
                .fg(self.docs_blue_fg())
                .add_modifier(Modifier::BOLD)
        }
    }

    /// Warm Google Gold star indicator (`★`).
    #[must_use]
    pub fn star(&self) -> Style {
        let t = self.tokens();
        if t.no_color {
            Style::default().add_modifier(Modifier::BOLD)
        } else if self.is_light() {
            Style::default().fg(Color::Rgb(227, 116, 0))
        } else {
            Style::default().fg(Color::Rgb(253, 214, 99))
        }
    }

    /// Inline hyperlink style (Google Docs Blue + underline on editorial presets).
    #[must_use]
    pub fn link(&self) -> Style {
        let t = self.tokens();
        if t.no_color {
            Style::default().add_modifier(Modifier::UNDERLINED)
        } else if self.is_editorial_preset() {
            Style::default()
                .fg(self.docs_blue_fg())
                .add_modifier(Modifier::UNDERLINED)
        } else {
            self.styles.link_style(true)
        }
    }

    /// Left bar `▎` for blockquotes and comment quoted excerpts.
    #[must_use]
    pub fn quote_bar(&self) -> Style {
        let t = self.tokens();
        if t.no_color {
            Style::default().add_modifier(Modifier::BOLD)
        } else if self.is_editorial_preset() {
            Style::default().fg(self.docs_blue_fg())
        } else {
            Style::default().fg(t.accent_soft)
        }
    }

    /// Soft code block / inline code style.
    #[must_use]
    pub fn code_bg(&self) -> Style {
        let t = self.tokens();
        if t.no_color {
            Style::default().add_modifier(Modifier::BOLD)
        } else {
            let mut s = Style::default().fg(t.code_fg);
            if t.bg_code != Color::Reset {
                s = s.bg(t.bg_code);
            }
            s
        }
    }

    /// Positive status badge (resolved comments, completed checklist items).
    #[must_use]
    pub fn badge_ok(&self) -> Style {
        let t = self.tokens();
        if t.no_color {
            Style::default().add_modifier(Modifier::BOLD)
        } else {
            Style::default().fg(t.success)
        }
    }

    /// Attention status badge (unresolved comments, read-only / demo notices).
    #[must_use]
    pub fn badge_warn(&self) -> Style {
        let t = self.tokens();
        if t.no_color {
            Style::default().add_modifier(Modifier::BOLD | Modifier::ITALIC)
        } else {
            Style::default().fg(t.warning)
        }
    }

    /// Error status badge.
    #[must_use]
    pub fn badge_err(&self) -> Style {
        let t = self.tokens();
        if t.no_color {
            Style::default().add_modifier(Modifier::REVERSED | Modifier::BOLD)
        } else {
            Style::default().fg(t.error)
        }
    }

    /// Floating modal surface style (elevated surface or clean canvas).
    #[must_use]
    pub fn modal_surface(&self) -> Style {
        let t = self.tokens();
        if t.no_color {
            Style::default()
        } else if t.bg_elevated != Color::Reset {
            Style::default().bg(t.bg_elevated).fg(t.fg_primary)
        } else if t.bg_canvas != Color::Reset {
            Style::default().bg(t.bg_canvas).fg(t.fg_primary)
        } else {
            Style::default().fg(t.fg_primary)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn editorial_auto_resolves_deterministically() {
        assert_eq!(
            resolve_editorial_auto_id(Some(TerminalBrightness::Light), false),
            THEME_EDITORIAL_LIGHT
        );
        assert_eq!(
            resolve_editorial_auto_id(Some(TerminalBrightness::Dark), true),
            THEME_EDITORIAL_DARK
        );
        assert_eq!(resolve_editorial_auto_id(None, true), THEME_EDITORIAL_LIGHT);
        assert_eq!(resolve_editorial_auto_id(None, false), THEME_EDITORIAL_DARK);
    }

    #[test]
    fn editorial_palette_avoids_dim_and_heavy_canvas_fill() {
        let catalog = EditorialPalette::builtin_catalog();
        assert_eq!(catalog.len(), 16);

        for name in ["editorial-light", "editorial-dark"] {
            let pal = EditorialPalette::resolve(name, &catalog, true, None);
            assert_eq!(pal.resolved_id, name);
            assert!(pal.is_transparent_editorial());
            assert_eq!(pal.canvas().bg, None);
            assert!(!pal.muted().add_modifier.contains(Modifier::DIM));
            assert!(!pal.rule().add_modifier.contains(Modifier::DIM));
            assert!(!pal.body().add_modifier.contains(Modifier::DIM));
        }

        let tokyo = EditorialPalette::resolve("tokyo-night", &catalog, true, None);
        assert_eq!(tokyo.resolved_id, "tokyo-night");
        assert!(tokyo.canvas().bg.is_some());
    }
}
