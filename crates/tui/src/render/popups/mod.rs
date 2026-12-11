//! App-layer popups that own Tact-specific state.
//!
//! The generic overlays (thinking / diff / code / mermaid / read-out / task DAG)
//! and the main-area surfaces (history / help / trajectory) are dispatched from
//! [`super::overlays`], which is also where their hit areas are recorded. What
//! stays here is the surfaces with their *own* handlers and state:
//!
//! - `command_palette` — the `/` palette's filtering and rows,
//! - `file_picker` — the `@` file finder,
//! - `slash_command` — the inline slash autocomplete,
//! - `select` — the single/multi select popup,
//! - `subagent_popup` — a child's full-main-area transcript, which is a page
//!   rather than an overlay (it needs the whole area and its own keymap).

pub(crate) mod command_palette;
pub(crate) mod file_picker;
pub(crate) mod select;
pub(crate) mod slash_command;
pub(crate) mod subagent_popup;
