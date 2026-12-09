//! Rendering primitives shared by the kit's components and cells.
//!
//! The kit's render layer is pure: every renderer takes a [`ctx::RenderCtx`]
//! of disjoint borrows and returns what the host must record. The host owns the
//! mutable preparation phases (wrap caches, fold tables) and hands the results
//! in through the same ctx.

pub mod bar;
pub mod cells;
pub mod ctx;
pub mod input;
pub mod log;
pub mod log_column;
pub mod mermaid_sequence;
pub mod popups;
pub mod projection;
pub mod pulldown;
pub mod render_md;
pub mod renderable;
pub mod scroll_pill;
pub mod selectable_text;
pub mod slash_style;
pub mod stats_line;
pub mod sticky_host;
pub mod trajectory;
pub mod util;
