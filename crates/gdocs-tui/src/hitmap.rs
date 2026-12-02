//! Per-frame mouse hit-testing registry (`HitMap` & `HitTarget`).

use bitefoundry_tui_mouse::ScrollbarGeom;
use ratatui::layout::Rect;

use crate::actions_registry::GdocsActionId;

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
    Outline,
    Reader,
    Comments,
}

/// Interactive button / chrome hint identifier.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ButtonId {
    Refresh,
    OpenInBrowser,
    ToggleComments,
    ToggleZoom,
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
    /// Clickable footer keycap hint dispatching a registry action.
    Action(GdocsActionId),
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
pub type HitMap = bitefoundry_tui_mouse::HitMap<HitTarget>;
