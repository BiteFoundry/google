//! RTT-style calm editorial Terminal UI for `@bitefoundry/gdocs`.
//!
//! Strict workspace DAG: `google-core <- gdocs-core <- gdocs-tui <- gdocs-cli`.
//!
//! Highlights:
//! - Calm 4-step editorial contrast ladder via `bitefoundry-theme v0.4` (`editorial-auto`,
//!   `editorial-light`, `editorial-dark`, and all 16 built-in presets via `Ctrl+T`) with
//!   pre-raw-mode OSC 11 terminal brightness auto-detection, native [`GDOCS_BRAND`] DNA,
//!   and zero `Modifier::DIM`.
//! - Shared `bitefoundry-tui-chrome` outer rounded hairline frame, panic-safe DEC 2026
//!   synchronized rendering, Korean 2-beolsik IME normalizer, and CJK-safe modal clearing.
//! - Full `bitefoundry-tui-mouse` integration: drag text selection + OSC 52 / clipboard copy,
//!   `Alt+M` mouse capture toggle, 450ms multi-click, draggable pane dividers with double-click
//!   width reset, scrollbar thumb dragging, frame-coalesced hover, inline `LinkHitMap`, and
//!   clickable Theme Picker.

#![forbid(unsafe_code)]
#![cfg_attr(not(test), deny(clippy::unwrap_used))]

pub mod action;
pub mod chrome;
pub mod doc_view;
pub mod hitmap;
pub mod ime;
pub mod overlays;
pub mod palette;
pub mod render;
pub mod runner;
pub mod sidebars;
pub mod state;

pub use action::{handle_key_event, handle_mouse_event, ActionOutcome};
pub use chrome::{clear_box_area, middle_truncate, truncate_width};
pub use hitmap::{ButtonId, DividerId, HitMap, HitTarget, ScrollId};
pub use ime::{is_actionable_key, normalize_ime_char, normalize_ime_key, printable_text_char};
pub use palette::{resolve_editorial_auto_id, EditorialPalette, GDOCS_BRAND};
pub use render::render;
pub use runner::{run_tui, TuiLaunchConfig};
pub use state::{FocusPane, OverlayState, TuiState};
