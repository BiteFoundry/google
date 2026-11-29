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

    /// Focused frame/divider highlight style.
    #[must_use]
    pub fn rule_focused(&self) -> Style {
        let t = self.tokens();
        if t.no_color {
            Style::default().add_modifier(Modifier::BOLD)
        } else {
            Style::default().fg(t.border_focus)
        }
    }

    /// Single-row selection style (the ONLY tinted row fill on editorial themes).
    #[must_use]
    pub fn selected(&self) -> Style {
        let t = self.tokens();
        if t.no_color || t.ansi16_only {
            Style::default().add_modifier(Modifier::REVERSED | Modifier::BOLD)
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
        } else if t.bg_elevated != Color::Reset && t.bg_elevated != t.bg_canvas {
            Style::default().fg(t.fg_primary).bg(t.bg_elevated)
        } else {
            Style::default()
                .fg(t.fg_primary)
                .add_modifier(Modifier::UNDERLINED)
        }
    }

    /// Accent highlight (focus indicator, active tab pill, primary CTA).
    #[must_use]
    pub fn accent(&self) -> Style {
        self.styles.accent_bold_style()
    }

    /// Inline hyperlink style (accent + underline).
    #[must_use]
    pub fn link(&self) -> Style {
        self.styles.link_style(true)
    }

    /// Left bar `▎` for blockquotes and comment quoted excerpts.
    #[must_use]
    pub fn quote_bar(&self) -> Style {
        let t = self.tokens();
        if t.no_color {
            Style::default().add_modifier(Modifier::BOLD)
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
