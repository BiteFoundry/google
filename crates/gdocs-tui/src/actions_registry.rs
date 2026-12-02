//! Single-source-of-truth [`ActionRegistry`] for `gdocs-tui` (`GDOCS_ACTIONS`).
//!
//! Drives the responsive bottom hint bar, `Ctrl+K` Command Palette, `? Help` overlay,
//! and contextual `which-key` leader popups (`g` Go chords, `y` Yank chords) from one table.

use bitefoundry_tui_chrome::{ActionDescriptor, ActionRegistry};

use crate::state::FocusPane;

/// Canonical keyboard & palette action identifiers for `gdocs-tui`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum GdocsActionId {
    Search,
    CommandPalette,
    OpenInBrowser,
    ToggleComments,
    Quit,
    ToggleZoom,
    EditExternal,
    Refresh,
    OpenThemePicker,
    OpenHelp,
    NextTab,
    PrevTab,
    CycleFocus,
    PreviewScrollDown,
    PreviewScrollUp,
    HalfPageDown,
    HalfPageUp,
    JumpBottom,
    ResetPaneWidths,
    ToggleMouseCapture,
    // `g` Go leader chords
    GoDocs,
    GoOutline,
    GoReader,
    GoComments,
    GoTop,
    // `y` Yank leader chords
    YankUrl,
    YankMarkdown,
    YankDocId,
}

const LIST_SCOPES: &[FocusPane] = &[FocusPane::Docs, FocusPane::Outline];

const ACTIONS: &[ActionDescriptor<GdocsActionId, FocusPane>] = &[
    // Primary bottom-bar hints (priorities 1..=5 preserve the calm 5-item wide hint bar)
    ActionDescriptor {
        id: GdocsActionId::Search,
        keys: &["/"],
        leader: None,
        chord: None,
        label: "Search documents (local FTS5 / CJK)",
        group: "Navigation",
        scopes: &[],
        priority: 1,
        hint_label: Some("Search"),
    },
    ActionDescriptor {
        id: GdocsActionId::CommandPalette,
        keys: &["Ctrl+K"],
        leader: None,
        chord: None,
        label: "Open Command Palette",
        group: "General",
        scopes: &[],
        priority: 2,
        hint_label: Some("Cmd"),
    },
    ActionDescriptor {
        id: GdocsActionId::OpenInBrowser,
        keys: &["o"],
        leader: None,
        chord: None,
        label: "Open active document in browser",
        group: "Actions",
        scopes: &[],
        priority: 3,
        hint_label: Some("Open"),
    },
    ActionDescriptor {
        id: GdocsActionId::ToggleComments,
        keys: &["c"],
        leader: None,
        chord: None,
        label: "Toggle comments sidebar",
        group: "View",
        scopes: &[],
        priority: 4,
        hint_label: Some("Comments"),
    },
    ActionDescriptor {
        id: GdocsActionId::Quit,
        keys: &["q"],
        leader: None,
        chord: None,
        label: "Quit gdocs",
        group: "General",
        scopes: &[],
        priority: 5,
        hint_label: Some("Quit"),
    },
    // View & Workspace actions
    ActionDescriptor {
        id: GdocsActionId::ToggleZoom,
        keys: &["z"],
        leader: None,
        chord: None,
        label: "Toggle pane zoom (Esc unzoom)",
        group: "View",
        scopes: &[],
        priority: 10,
        hint_label: None,
    },
    ActionDescriptor {
        id: GdocsActionId::EditExternal,
        keys: &["e"],
        leader: None,
        chord: None,
        label: "Edit document in $EDITOR",
        group: "Actions",
        scopes: &[],
        priority: 11,
        hint_label: None,
    },
    ActionDescriptor {
        id: GdocsActionId::Refresh,
        keys: &["r"],
        leader: None,
        chord: None,
        label: "Refresh documents from Google Drive",
        group: "Actions",
        scopes: &[],
        priority: 12,
        hint_label: None,
    },
    ActionDescriptor {
        id: GdocsActionId::OpenThemePicker,
        keys: &["Ctrl+T"],
        leader: None,
        chord: None,
        label: "Switch color theme (16 presets)",
        group: "View",
        scopes: &[],
        priority: 13,
        hint_label: None,
    },
    ActionDescriptor {
        id: GdocsActionId::NextTab,
        keys: &["]"],
        leader: None,
        chord: None,
        label: "Switch to next document tab",
        group: "Navigation",
        scopes: &[],
        priority: 14,
        hint_label: None,
    },
    ActionDescriptor {
        id: GdocsActionId::PrevTab,
        keys: &["["],
        leader: None,
        chord: None,
        label: "Switch to previous document tab",
        group: "Navigation",
        scopes: &[],
        priority: 15,
        hint_label: None,
    },
    ActionDescriptor {
        id: GdocsActionId::CycleFocus,
        keys: &["Tab"],
        leader: None,
        chord: None,
        label: "Cycle focus between visible panes",
        group: "Navigation",
        scopes: &[],
        priority: 16,
        hint_label: None,
    },
    ActionDescriptor {
        id: GdocsActionId::PreviewScrollDown,
        keys: &["J"],
        leader: None,
        chord: None,
        label: "Scroll reader preview down (+3 lines)",
        group: "Navigation",
        scopes: LIST_SCOPES,
        priority: 17,
        hint_label: None,
    },
    ActionDescriptor {
        id: GdocsActionId::PreviewScrollUp,
        keys: &["K"],
        leader: None,
        chord: None,
        label: "Scroll reader preview up (-3 lines)",
        group: "Navigation",
        scopes: LIST_SCOPES,
        priority: 18,
        hint_label: None,
    },
    ActionDescriptor {
        id: GdocsActionId::HalfPageDown,
        keys: &["Ctrl+D"],
        leader: None,
        chord: None,
        label: "Scroll reader half-page down",
        group: "Navigation",
        scopes: &[],
        priority: 19,
        hint_label: None,
    },
    ActionDescriptor {
        id: GdocsActionId::HalfPageUp,
        keys: &["Ctrl+U"],
        leader: None,
        chord: None,
        label: "Scroll reader half-page up",
        group: "Navigation",
        scopes: &[],
        priority: 20,
        hint_label: None,
    },
    ActionDescriptor {
        id: GdocsActionId::JumpBottom,
        keys: &["G"],
        leader: None,
        chord: None,
        label: "Jump to bottom",
        group: "Navigation",
        scopes: &[],
        priority: 21,
        hint_label: None,
    },
    ActionDescriptor {
        id: GdocsActionId::ResetPaneWidths,
        keys: &["0"],
        leader: None,
        chord: None,
        label: "Reset pane divider widths",
        group: "View",
        scopes: &[],
        priority: 22,
        hint_label: None,
    },
    ActionDescriptor {
        id: GdocsActionId::ToggleMouseCapture,
        keys: &["Alt+M"],
        leader: None,
        chord: None,
        label: "Toggle terminal mouse capture",
        group: "General",
        scopes: &[],
        priority: 23,
        hint_label: None,
    },
    ActionDescriptor {
        id: GdocsActionId::OpenHelp,
        keys: &["?"],
        leader: None,
        chord: None,
        label: "Show keyboard & mouse help",
        group: "General",
        scopes: &[],
        priority: 24,
        hint_label: None,
    },
    // `g` Go leader chords
    ActionDescriptor {
        id: GdocsActionId::GoDocs,
        keys: &["g", "d"],
        leader: Some('g'),
        chord: Some('d'),
        label: "Go to Documents",
        group: "Go (g)",
        scopes: &[],
        priority: 30,
        hint_label: None,
    },
    ActionDescriptor {
        id: GdocsActionId::GoOutline,
        keys: &["g", "o"],
        leader: Some('g'),
        chord: Some('o'),
        label: "Go to Outline",
        group: "Go (g)",
        scopes: &[],
        priority: 31,
        hint_label: None,
    },
    ActionDescriptor {
        id: GdocsActionId::GoReader,
        keys: &["g", "r"],
        leader: Some('g'),
        chord: Some('r'),
        label: "Go to Reader",
        group: "Go (g)",
        scopes: &[],
        priority: 32,
        hint_label: None,
    },
    ActionDescriptor {
        id: GdocsActionId::GoComments,
        keys: &["g", "c"],
        leader: Some('g'),
        chord: Some('c'),
        label: "Go to Comments",
        group: "Go (g)",
        scopes: &[],
        priority: 33,
        hint_label: None,
    },
    ActionDescriptor {
        id: GdocsActionId::GoTop,
        keys: &["g", "g"],
        leader: Some('g'),
        chord: Some('g'),
        label: "Jump to top",
        group: "Go (g)",
        scopes: &[],
        priority: 34,
        hint_label: None,
    },
    // `y` Yank leader chords
    ActionDescriptor {
        id: GdocsActionId::YankUrl,
        keys: &["y", "l"],
        leader: Some('y'),
        chord: Some('l'),
        label: "Copy document URL",
        group: "Yank (y)",
        scopes: &[],
        priority: 40,
        hint_label: None,
    },
    ActionDescriptor {
        id: GdocsActionId::YankMarkdown,
        keys: &["y", "m"],
        leader: Some('y'),
        chord: Some('m'),
        label: "Copy document Markdown",
        group: "Yank (y)",
        scopes: &[],
        priority: 41,
        hint_label: None,
    },
    ActionDescriptor {
        id: GdocsActionId::YankDocId,
        keys: &["y", "i"],
        leader: Some('y'),
        chord: Some('i'),
        label: "Copy document ID",
        group: "Yank (y)",
        scopes: &[],
        priority: 42,
        hint_label: None,
    },
];

/// Single-source-of-truth action registry for `gdocs-tui`.
pub static GDOCS_ACTIONS: ActionRegistry<GdocsActionId, FocusPane> = ActionRegistry::new(ACTIONS);

/// Returns the human-readable popup title for a registered leader prefix.
#[must_use]
pub const fn leader_title(leader: char) -> &'static str {
    match leader {
        'g' => "g · Go",
        'y' => "y · Yank",
        _ => "Leader",
    }
}

/// Resolves the registry action behind a bottom-bar hint label (clickable footer hints).
#[must_use]
pub fn hint_action(label: &str) -> Option<GdocsActionId> {
    GDOCS_ACTIONS
        .all()
        .iter()
        .find(|a| a.hint_label == Some(label))
        .map(|a| a.id)
}

/// Derives widest-first responsive bottom hint tiers strictly from [`GDOCS_ACTIONS`].
#[must_use]
pub fn responsive_hint_tiers(scope: FocusPane) -> Vec<Vec<(String, &'static str)>> {
    let all = GDOCS_ACTIONS.hint_items(scope);
    if all.is_empty() {
        return Vec::new();
    }
    let last = all.last().cloned();
    let mut tiers = Vec::with_capacity(4);
    tiers.push(all.clone());

    // Medium tier: first 2 items + final Quit item (matches `[Search, Cmd, Quit]`)
    if all.len() > 3 {
        let mut med = all[..2].to_vec();
        if let Some(q) = last.clone() {
            med.push(q);
        }
        tiers.push(med);
    }
    // Compact tier: first item + final Quit item (matches `[Search, Quit]`)
    if all.len() > 2 {
        let mut compact = vec![all[0].clone()];
        if let Some(q) = last.clone() {
            compact.push(q);
        }
        tiers.push(compact);
    }
    // Minimal tier: Quit only
    if let Some(q) = last {
        tiers.push(vec![q]);
    }
    tiers
}
