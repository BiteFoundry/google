//! Per-frame mouse hit-testing registry (`HitMap` & `HitTarget`).

use bitefoundry_tui_mouse::ScrollbarGeom;
use ratatui::layout::{Position, Rect};

/// Vertical pane divider identifier.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum DividerId {
    /// Divider between the left sidebar (Documents/Outline) and center Reader.
    Left,
    /// Divider between the center Reader and right Comments pane.
    Right,
}

/// Scrollable pane identifier.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ScrollId {
    Docs,
    Reader,
    Comments,
}

/// Interactive button / chrome hint identifier.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ButtonId {
    Refresh,
    OpenInBrowser,
    ToggleComments,
    OpenThemePicker,
    OpenHelp,
    OpenSearch,
    OpenCommandPalette,
    LaunchDemo,
    ToggleMouse,
}

/// Semantic target mapped to a rendered terminal [`Rect`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HitTarget {
    /// Document row in the left `Documents` list.
    DocRow(usize),
    /// Tab pill in the outer frame top border.
    TabPill(usize),
    /// Outline heading row in the left `Outline` list.
    SectionRow(usize),
    /// Comment thread row in the right `Comments` pane.
    CommentRow(usize),
    /// Clickable button or chrome hint.
    Button(ButtonId),
    /// Draggable vertical pane divider (double-click resets width).
    PaneDivider(DividerId),
    /// Draggable/clickable hairline scrollbar track.
    Scrollbar { id: ScrollId, geom: ScrollbarGeom },
    /// Main editorial Markdown reader body (supports drag text selection & links).
    ReaderBody(Rect),
    /// Full-screen dimmed/transparent backdrop behind an active modal (click dismisses).
    OverlayBackdrop,
    /// Active modal body (prevents click-through to backdrop).
    OverlayBody(Rect),
    /// Selectable item inside Search or Command Palette overlay.
    OverlayItem(usize),
}

/// Per-frame ordered hit-testing registry (later entries win on overlap).
#[derive(Debug, Clone, Default)]
pub struct HitMap {
    entries: Vec<(Rect, HitTarget)>,
}

impl HitMap {
    /// Creates an empty hit map.
    #[must_use]
    pub const fn new() -> Self {
        Self {
            entries: Vec::new(),
        }
    }

    /// Clears all entries at the beginning of a frame while preserving allocation.
    pub fn clear(&mut self) {
        self.entries.clear();
    }

    /// Registers a non-empty hit rectangle for `target`.
    pub fn push(&mut self, rect: Rect, target: HitTarget) {
        if rect.width == 0 || rect.height == 0 {
            return;
        }
        self.entries.push((rect, target));
    }

    /// Resolves the topmost [`HitTarget`] containing `(col, row)`.
    #[must_use]
    pub fn hit(&self, col: u16, row: u16) -> Option<HitTarget> {
        let pos = Position::new(col, row);
        self.entries
            .iter()
            .rev()
            .find(|(rect, _)| rect.contains(pos))
            .map(|(_, target)| *target)
    }

    /// Returns the first registered [`Rect`] matching `predicate` (useful in integration tests).
    #[must_use]
    pub fn find_rect(&self, predicate: impl Fn(HitTarget) -> bool) -> Option<Rect> {
        self.entries
            .iter()
            .rev()
            .find(|(_, target)| predicate(*target))
            .map(|(rect, _)| *rect)
    }
}
