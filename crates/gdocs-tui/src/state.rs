//! Core TUI state machine (`TuiState`, `FocusPane`, `OverlayState`, `PendingConfirm`).

use std::time::Instant;

use bitefoundry_theme::{
    detect_terminal_tier, TerminalBrightness, TerminalColorTier, ThemeCatalog, ThemePickerLayout,
    ThemePickerState,
};
use bitefoundry_tui_chrome::{
    ConfirmModalLayout, ConfirmSpec, IconSet, LeaderState, WHICH_KEY_TIMEOUT,
};
use bitefoundry_tui_mouse::{
    ClickTracker, DragSelectionState, HoverState, LinkHitMap, PaneDividerDrag, ScrollbarDrag,
};
use gdocs_core::{
    compute_unified_diff, DemoWorkspace, DocComment, DocDetail, DocSearchHit, DocSummary,
    ParseOptions,
};
use ratatui::layout::Rect;

use crate::doc_view::{CompiledDoc, DocRenderKey};
use crate::hitmap::{DividerId, HitMap, ScrollId};
use crate::palette::{EditorialPalette, THEME_EDITORIAL_AUTO};

/// Focused pane for keyboard navigation.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum FocusPane {
    Docs,
    Outline,
    Reader,
    Comments,
}

impl FocusPane {
    /// Cycles focus forward across visible panes.
    #[must_use]
    pub fn next(self, show_comments: bool, narrow: bool) -> Self {
        if narrow {
            return if show_comments {
                match self {
                    Self::Reader => Self::Comments,
                    _ => Self::Reader,
                }
            } else {
                Self::Reader
            };
        }
        match self {
            Self::Docs => Self::Outline,
            Self::Outline => Self::Reader,
            Self::Reader => {
                if show_comments {
                    Self::Comments
                } else {
                    Self::Docs
                }
            }
            Self::Comments => Self::Docs,
        }
    }

    /// Cycles focus backward across visible panes.
    #[must_use]
    pub fn prev(self, show_comments: bool, narrow: bool) -> Self {
        if narrow {
            return if show_comments {
                match self {
                    Self::Comments => Self::Reader,
                    _ => Self::Comments,
                }
            } else {
                Self::Reader
            };
        }
        match self {
            Self::Docs => {
                if show_comments {
                    Self::Comments
                } else {
                    Self::Reader
                }
            }
            Self::Outline => Self::Docs,
            Self::Reader => Self::Outline,
            Self::Comments => Self::Reader,
        }
    }
}

/// Pending external-editor Markdown push awaiting confirmation or execution.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PendingDocEdit {
    pub doc_id: String,
    pub tab_id: Option<String>,
    pub doc_title: String,
    pub prev_revision_id: String,
    pub original_markdown: String,
    pub updated_markdown: String,
    pub added_lines: usize,
    pub removed_lines: usize,
}

/// Active intentional-friction confirmation modal and its deferred edit payload.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PendingConfirm {
    pub spec: ConfirmSpec,
    pub edit: PendingDocEdit,
}

/// Builds a destructive `Shift+Y` confirmation modal with structured blast-radius metadata
/// for pushing an external `$EDITOR` Markdown edit to Google Docs.
#[must_use]
pub fn build_edit_confirm(doc: &DocDetail, updated_markdown: String) -> PendingConfirm {
    PendingDocEdit {
        doc_id: doc.doc_id.clone(),
        tab_id: (!doc.tab_id.trim().is_empty()).then(|| doc.tab_id.clone()),
        doc_title: doc.title.clone(),
        prev_revision_id: doc.revision_id.clone(),
        original_markdown: doc.markdown.clone(),
        updated_markdown,
        added_lines: 0,
        removed_lines: 0,
    }
    .into_confirm()
}

impl PendingDocEdit {
    pub(crate) fn into_confirm(mut self) -> PendingConfirm {
        let diff = compute_unified_diff(&self.original_markdown, &self.updated_markdown);
        let changes = diff.lines().skip(2);
        self.added_lines = changes.clone().filter(|l| l.starts_with('+')).count();
        self.removed_lines = changes.filter(|l| l.starts_with('-')).count();
        let summary = if diff.starts_with("@@ large document diff omitted") {
            format!(
                "diff omitted ({} -> {} lines)",
                self.original_markdown.lines().count(),
                self.updated_markdown.lines().count()
            )
        } else {
            format!("+{} / -{} lines", self.added_lines, self.removed_lines)
        };
        let rev_display = if self.prev_revision_id.trim().is_empty() {
            "(latest)"
        } else {
            self.prev_revision_id.as_str()
        };
        let spec = ConfirmSpec::destructive(
            "Push Markdown Edit to Google Docs",
            "Apply external editor changes to the remote Google Doc? This overwrites the current tab body.",
        )
        .with_blast_radius("Document", &self.doc_title)
        .with_blast_radius("Doc ID", &self.doc_id)
        .with_blast_radius("Revision", rev_display)
        .with_blast_radius("Diff", summary);
        PendingConfirm { spec, edit: self }
    }
}

/// Active modal overlay, if any.
#[derive(Debug, Clone, Default)]
pub enum OverlayState {
    #[default]
    None,
    ThemePicker(ThemePickerState),
    Search {
        query: String,
        hits: Vec<DocSearchHit>,
        selected: usize,
    },
    Help {
        scroll: usize,
    },
    CommandPalette {
        query: String,
        selected: usize,
    },
}

impl OverlayState {
    /// Returns `true` when an overlay modal is open.
    #[must_use]
    pub const fn is_open(&self) -> bool {
        !matches!(self, Self::None)
    }

    /// Returns `true` when the active overlay is accepting free-form text typing
    /// (so Korean 2-beolsik IME normalization must NOT fold input into ASCII shortcuts).
    #[must_use]
    pub fn is_text_input_active(&self) -> bool {
        match self {
            Self::Search { .. } | Self::CommandPalette { .. } => true,
            Self::ThemePicker(picker) => picker.filter_active,
            Self::None | Self::Help { .. } => false,
        }
    }
}

/// Frame geometry metrics captured during rendering for accurate mouse/scroll interaction.
#[derive(Debug, Clone, Default)]
pub struct LayoutMetrics {
    pub viewport_width: u16,
    pub viewport_height: u16,
    pub narrow_mode: bool,
    pub left_width: u16,
    pub right_width: u16,
    pub left_area: Rect,
    pub outline_area: Rect,
    pub reader_area: Rect,
    pub comments_area: Rect,
    pub docs_viewport_rows: usize,
    pub reader_viewport_rows: usize,
    pub comments_viewport_rows: usize,
    pub docs_content_len: usize,
    pub reader_content_len: usize,
    pub comments_content_len: usize,
    /// Maps `(section_index, rendered_line_offset)` inside the editorial Markdown reader.
    pub section_line_map: Vec<(usize, usize)>,
}

/// Complete interactive TUI state for `@bitefoundry/gdocs`.
#[derive(Debug, Clone)]
pub struct TuiState {
    pub docs: Vec<DocSummary>,
    pub active_doc_idx: usize,
    pub active_doc: Option<DocDetail>,
    /// Bumped whenever `active_doc` is replaced; keys the reader render cache.
    pub doc_gen: u64,
    pub(crate) doc_render_cache: Option<(DocRenderKey, CompiledDoc)>,
    pub active_tab_idx: usize,
    pub comments: Vec<DocComment>,
    pub active_section_idx: usize,
    pub active_comment_idx: usize,
    pub focus: FocusPane,
    /// When `Some(pane)`, that pane occupies the full inner frame area (`z` / `Esc`).
    pub zoomed_pane: Option<FocusPane>,
    /// Active pending leader-key chord (`g` Go / `y` Yank) for the `which-key` popup.
    pub leader: Option<LeaderState>,
    /// Active destructive confirmation modal (requires `Shift+Y` to confirm).
    pub pending_confirm: Option<PendingConfirm>,
    /// Most recent rendered hit-test geometry for `pending_confirm` footer buttons.
    pub confirm_layout: ConfirmModalLayout,
    pub show_comments: bool,
    pub left_width_override: Option<u16>,
    pub right_width_override: Option<u16>,
    pub reader_scroll: usize,
    pub docs_scroll: usize,
    pub outline_scroll: usize,
    pub comments_scroll: usize,
    pub overlay: OverlayState,
    pub onboarding: bool,
    pub demo_mode: bool,
    /// When `true`, blocks remote write actions such as `$EDITOR` push.
    pub read_only: bool,
    pub account_label: String,
    /// Resolved Unicode or 7-bit ASCII icon table (`--no-nerd-fonts` / `BITEFOUNDRY_ASCII=1`).
    pub icons: IconSet,
    pub theme_id: String,
    pub palette: EditorialPalette,
    pub theme_catalog: ThemeCatalog,
    pub theme_picker_layout: ThemePickerLayout,
    pub theme_picker_hover: Option<usize>,
    pub clicks: ClickTracker,
    pub drag_selection: DragSelectionState,
    pub divider_drag: PaneDividerDrag<DividerId>,
    pub scrollbar_drag: ScrollbarDrag<ScrollId>,
    pub hover: HoverState,
    pub link_hits: LinkHitMap,
    pub hitmap: HitMap,
    pub metrics: LayoutMetrics,
    pub toast: Option<String>,
    pub should_quit: bool,
    /// Pending OSC 52 escape sequence to flush to terminal stdout after drag/yank copy.
    pub pending_osc52: Option<String>,
    /// Pending URL to open via system browser (`open::that`).
    pub pending_open_url: Option<String>,
    /// Pending live document load `(doc_id, optional_tab_id)` handled by `runner.rs`.
    pub pending_doc_load: Option<(String, Option<String>)>,
    /// Pending full refresh from Google Drive (or demo reload) handled by `runner.rs`.
    pub pending_refresh: bool,
    /// Pending live search query handled by `runner.rs`.
    pub pending_search_query: Option<String>,
    /// Pending confirmed theme ID to persist to `config.toml`.
    pub pending_theme_save: Option<String>,
    /// Pending external `$VISUAL`/`$EDITOR` launch handled by `runner.rs`.
    pub pending_external_edit: bool,
    /// Confirmed external-editor Markdown push queued for `runner.rs`.
    pub pending_push_edit: Option<PendingDocEdit>,
    /// Offline demo backing workspace when `demo_mode == true`.
    pub demo_workspace: Option<DemoWorkspace>,
}

impl TuiState {
    /// Creates a deterministic offline `--demo` TUI state with the requested theme.
    ///
    /// When `requested_theme` is `"editorial-auto"` and `probed_brightness` is `None`,
    /// deterministically resolves to `"editorial-light"`.
    #[must_use]
    pub fn new_demo(requested_theme: &str, probed_brightness: Option<TerminalBrightness>) -> Self {
        let catalog = EditorialPalette::builtin_catalog();
        let palette = EditorialPalette::resolve(requested_theme, &catalog, true, probed_brightness);
        let theme_id = palette.resolved_id.clone();
        let mut state = Self::base_state(theme_id, palette, catalog, true, false, "demo".into());
        state.load_demo_workspace();
        state
    }

    /// Creates a frameless onboarding TUI state (shown when unauthenticated without `--demo`).
    #[must_use]
    pub fn new_onboarding(
        requested_theme: &str,
        probed_brightness: Option<TerminalBrightness>,
    ) -> Self {
        let catalog = EditorialPalette::builtin_catalog();
        let palette = EditorialPalette::resolve(requested_theme, &catalog, true, probed_brightness);
        let theme_id = palette.resolved_id.clone();
        Self::base_state(
            theme_id,
            palette,
            catalog,
            false,
            true,
            "not signed in".into(),
        )
    }

    /// Creates a live-account TUI state preloaded with documents and the initial document.
    #[must_use]
    pub fn new_live(
        account_label: String,
        docs: Vec<DocSummary>,
        active_doc: Option<DocDetail>,
        comments: Vec<DocComment>,
        requested_theme: &str,
        catalog: ThemeCatalog,
        probed_brightness: Option<TerminalBrightness>,
    ) -> Self {
        let palette =
            EditorialPalette::resolve(requested_theme, &catalog, false, probed_brightness);
        let theme_id = palette.resolved_id.clone();
        let mut state = Self::base_state(theme_id, palette, catalog, false, false, account_label);
        state.docs = docs;
        state.active_doc = active_doc;
        state.comments = comments;
        state
    }

    fn base_state(
        theme_id: String,
        palette: EditorialPalette,
        theme_catalog: ThemeCatalog,
        demo_mode: bool,
        onboarding: bool,
        account_label: String,
    ) -> Self {
        Self {
            docs: Vec::new(),
            active_doc_idx: 0,
            active_doc: None,
            doc_gen: 0,
            doc_render_cache: None,
            active_tab_idx: 0,
            comments: Vec::new(),
            active_section_idx: 0,
            active_comment_idx: 0,
            focus: FocusPane::Reader,
            zoomed_pane: None,
            leader: None,
            pending_confirm: None,
            confirm_layout: ConfirmModalLayout::default(),
            show_comments: false,
            left_width_override: None,
            right_width_override: None,
            reader_scroll: 0,
            docs_scroll: 0,
            outline_scroll: 0,
            comments_scroll: 0,
            overlay: OverlayState::None,
            onboarding,
            demo_mode,
            read_only: demo_mode || onboarding || account_label.eq_ignore_ascii_case("public"),
            account_label,
            icons: IconSet::unicode(),
            theme_id,
            palette,
            theme_catalog,
            theme_picker_layout: ThemePickerLayout::default(),
            theme_picker_hover: None,
            clicks: ClickTracker::new(),
            drag_selection: DragSelectionState::default(),
            divider_drag: PaneDividerDrag::new(),
            scrollbar_drag: ScrollbarDrag::new(),
            hover: HoverState::new(),
            link_hits: LinkHitMap::new(),
            hitmap: HitMap::new(),
            metrics: LayoutMetrics::default(),
            toast: None,
            should_quit: false,
            pending_osc52: None,
            pending_open_url: None,
            pending_doc_load: None,
            pending_refresh: false,
            pending_search_query: None,
            pending_theme_save: None,
            pending_external_edit: false,
            pending_push_edit: None,
            demo_workspace: None,
        }
    }

    /// Populates `self` from the built-in [`DemoWorkspace`] (also used by onboarding `[d]`).
    pub fn load_demo_workspace(&mut self) {
        let ws = DemoWorkspace::default_workspace();
        let docs = ws.list_docs(None, 50);
        self.docs = docs;
        self.active_doc_idx = 0;
        self.active_tab_idx = 0;
        self.active_section_idx = 0;
        self.active_comment_idx = 0;
        self.reader_scroll = 0;
        self.docs_scroll = 0;
        self.comments_scroll = 0;
        self.onboarding = false;
        self.demo_mode = true;
        self.account_label = "demo".to_string();
        self.demo_workspace = Some(ws);
        self.load_active_demo_doc(None);
    }

    /// Loads the currently selected demo document (and optional tab ID) synchronously.
    pub fn load_active_demo_doc(&mut self, tab_id: Option<&str>) {
        let Some(ws) = self.demo_workspace.as_ref() else {
            return;
        };
        let Some(summary) = self.docs.get(self.active_doc_idx) else {
            return;
        };
        let doc_id = summary.doc_id.clone();
        let opts = ParseOptions {
            tab: tab_id.map(ToOwned::to_owned),
            full: true,
            ..ParseOptions::default()
        };
        if let Ok(detail) = ws.get_doc(&doc_id, &opts) {
            self.active_tab_idx = detail
                .tabs
                .iter()
                .position(|t| t.tab_id == detail.tab_id)
                .unwrap_or(0);
            self.active_doc = Some(detail);
            self.doc_gen += 1;
            self.reader_scroll = 0;
            self.outline_scroll = 0;
            self.active_section_idx = 0;
        }
        self.comments = ws.list_comments(&doc_id, false).unwrap_or_default();
        self.active_comment_idx = 0;
        self.comments_scroll = 0;
    }

    /// Selects document at `idx` (synchronously in demo mode, or queued in live mode).
    pub fn select_doc(&mut self, idx: usize) {
        if idx >= self.docs.len() {
            return;
        }
        self.active_doc_idx = idx;
        self.active_tab_idx = 0;
        self.active_section_idx = 0;
        self.reader_scroll = 0;
        self.comments_scroll = 0;
        self.drag_selection.clear();
        if self.demo_mode {
            self.load_active_demo_doc(None);
        } else if let Some(doc) = self.docs.get(idx) {
            self.pending_doc_load = Some((doc.doc_id.clone(), None));
            self.toast = Some(format!("Loading {}…", doc.title));
        }
    }

    /// Switches to `tab_idx` inside the active multi-tab document.
    pub fn select_tab(&mut self, tab_idx: usize) {
        let Some(doc) = self.active_doc.as_ref() else {
            return;
        };
        let Some(tab) = doc.tabs.get(tab_idx) else {
            return;
        };
        let doc_id = doc.doc_id.clone();
        let tab_id = tab.tab_id.clone();
        self.active_tab_idx = tab_idx;
        self.active_section_idx = 0;
        self.reader_scroll = 0;
        self.drag_selection.clear();
        if self.demo_mode {
            let arg = (!tab_id.is_empty()).then_some(tab_id.as_str());
            self.load_active_demo_doc(arg);
        } else {
            let arg = (!tab_id.is_empty()).then_some(tab_id);
            self.pending_doc_load = Some((doc_id, arg));
        }
    }

    /// Jumps `reader_scroll` directly to the rendered line offset of heading section `section_idx`.
    pub fn jump_to_section(&mut self, section_idx: usize) {
        let section_count = self.active_doc.as_ref().map_or(0, |d| d.sections.len());
        if section_idx >= section_count {
            return;
        }
        self.active_section_idx = section_idx;
        if let Some((_, line)) = self
            .metrics
            .section_line_map
            .iter()
            .find(|(idx, _)| *idx == section_idx)
        {
            self.reader_scroll = *line;
        } else if let Some(doc) = self.active_doc.as_ref() {
            if let Some(sec) = doc.sections.get(section_idx) {
                if let Some(pos) = doc
                    .markdown
                    .lines()
                    .position(|l| l.trim_start_matches('#').trim() == sec.heading)
                {
                    self.reader_scroll = pos;
                }
            }
        }
        self.clamp_scrolls();
    }

    /// Applies a theme preview immediately from the catalog without saving yet.
    pub fn apply_theme_preview(&mut self, theme_id: &str) {
        let tier = if self.demo_mode {
            TerminalColorTier::TrueColor
        } else {
            detect_terminal_tier()
        };
        if let Some(entry) = self.theme_catalog.get(theme_id) {
            self.theme_id = entry.id.clone();
            self.palette = EditorialPalette::from_tokens_for_tier(
                entry.id.clone(),
                entry.tokens.clone(),
                tier,
            );
        } else {
            let pal =
                EditorialPalette::resolve(theme_id, &self.theme_catalog, self.demo_mode, None);
            self.theme_id = pal.resolved_id.clone();
            self.palette = pal;
        }
    }

    /// Opens the live-preview Theme Picker modal pre-selected to the active theme.
    pub fn open_theme_picker(&mut self) {
        let current = if self.theme_id == THEME_EDITORIAL_AUTO {
            self.palette.resolved_id.as_str()
        } else {
            self.theme_id.as_str()
        };
        let picker = ThemePickerState::new(self.theme_catalog.clone(), current);
        self.theme_picker_hover = None;
        self.drag_selection.clear();
        self.overlay = OverlayState::ThemePicker(picker);
    }

    /// Opens the local Search modal (populated immediately in demo mode).
    pub fn open_search(&mut self) {
        let hits = self.run_local_search("");
        self.drag_selection.clear();
        self.overlay = OverlayState::Search {
            query: String::new(),
            hits,
            selected: 0,
        };
    }

    /// Opens the `Ctrl+K` Command Palette modal.
    pub fn open_command_palette(&mut self) {
        self.drag_selection.clear();
        self.overlay = OverlayState::CommandPalette {
            query: String::new(),
            selected: 0,
        };
    }

    /// Returns `true` when external editing is blocked (read-only, demo, onboarding, or public).
    #[must_use]
    pub fn is_edit_read_only(&self) -> bool {
        self.read_only
            || self.demo_mode
            || self.onboarding
            || self.account_label.eq_ignore_ascii_case("public")
    }

    /// Expires `self.leader` if [`WHICH_KEY_TIMEOUT`] has elapsed, returning `true` if cleared.
    pub fn expire_leader(&mut self, now: Instant) -> bool {
        if let Some(leader) = self.leader {
            if leader.is_expired(now, WHICH_KEY_TIMEOUT) {
                self.leader = None;
                return true;
            }
        }
        false
    }

    /// Opens the `?` Help modal.
    pub fn open_help(&mut self) {
        self.drag_selection.clear();
        self.overlay = OverlayState::Help { scroll: 0 };
    }

    /// Runs an in-memory search across demo docs or loaded summaries.
    #[must_use]
    pub fn run_local_search(&self, query: &str) -> Vec<DocSearchHit> {
        let trimmed = query.trim();
        if trimmed.is_empty() {
            return self
                .docs
                .iter()
                .map(|d| DocSearchHit {
                    doc_id: d.doc_id.clone(),
                    tab_id: None,
                    title: d.title.clone(),
                    snippet: d
                        .modified_time
                        .clone()
                        .unwrap_or_else(|| "Google Doc".to_string()),
                    source: if self.demo_mode {
                        "demo".to_string()
                    } else {
                        "cached".to_string()
                    },
                    web_view_link: d.web_view_link.clone(),
                })
                .collect();
        }
        if let Some(ws) = self.demo_workspace.as_ref() {
            return ws.search(trimmed, 20);
        }
        let q = trimmed.to_lowercase();
        self.docs
            .iter()
            .filter(|d| d.title.to_lowercase().contains(&q))
            .map(|d| DocSearchHit {
                doc_id: d.doc_id.clone(),
                tab_id: None,
                title: d.title.clone(),
                snippet: d.modified_time.clone().unwrap_or_default(),
                source: "cached".to_string(),
                web_view_link: d.web_view_link.clone(),
            })
            .collect()
    }

    pub(crate) fn clamp_outline_scroll(&mut self) {
        let viewport = usize::from(self.metrics.outline_area.height.saturating_sub(1));
        if viewport > 0 {
            let sections = self.active_doc.as_ref().map_or(0, |doc| doc.sections.len());
            self.outline_scroll = self.outline_scroll.min(sections.saturating_sub(viewport));
        }
    }

    /// Clamps all pane scroll offsets against the most recent rendered layout metrics.
    pub fn clamp_scrolls(&mut self) {
        self.clamp_outline_scroll();
        let docs_max = self
            .metrics
            .docs_content_len
            .saturating_sub(self.metrics.docs_viewport_rows);
        if self.metrics.docs_viewport_rows > 0 {
            self.docs_scroll = self.docs_scroll.min(docs_max);
        }
        let reader_max = self
            .metrics
            .reader_content_len
            .saturating_sub(self.metrics.reader_viewport_rows);
        if self.metrics.reader_viewport_rows > 0 {
            self.reader_scroll = self.reader_scroll.min(reader_max);
        }
        let comments_max = self
            .metrics
            .comments_content_len
            .saturating_sub(self.metrics.comments_viewport_rows);
        if self.metrics.comments_viewport_rows > 0 {
            self.comments_scroll = self.comments_scroll.min(comments_max);
        }
    }

    /// Returns the number of unresolved comments on the active document.
    #[must_use]
    pub fn unresolved_comment_count(&self) -> usize {
        self.comments.iter().filter(|c| !c.resolved).count()
    }
}
