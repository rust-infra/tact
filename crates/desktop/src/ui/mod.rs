//! Desktop shell surfaces.
//!
//! Rendering stays in `root`; these modules own the small, testable decisions
//! that must stay consistent across the shell: layout, transcript identity,
//! focus restoration, extension search, and command-surface metadata.
//!
//! `#![allow(dead_code)]` is scoped to this module on purpose: several of these
//! decisions are unit-tested here but not yet wired into `root`, and a warning
//! per function would drown the ones that matter. The modules that *were* pure
//! drift — `readers`, `subagent_model`, `system_prompt`, `title_bar`, plus a
//! second 11-variant `OverlayKind` — were deleted rather than kept: their
//! logic had already diverged from the shell's (the live `Overlay` enum lives in
//! `root.rs`), and a fake `include_str!("../root.rs")` test was the only thing
//! holding them.
#![allow(dead_code)]

pub mod ansi;
pub mod background;
pub mod balance;
pub mod command_center;
pub mod command_forms;
pub mod command_search;
pub mod composer;
pub mod diff_review;
pub mod diff_table;
pub mod extensions;
pub mod file_links;
pub mod filter_table;
pub mod inspector;
pub mod layout;
pub mod leaf;
pub mod mermaid;
pub mod plan_card;
pub mod process;
pub mod prompt_bar;
pub mod question_flow;
pub mod reader_components;
pub mod row_scroll;
pub mod selection_actions;
pub mod session_manager;
pub mod session_rail;
pub mod settings;
pub mod shell;
pub mod sidebar_nav;
pub mod slash_overlay;
pub mod status;
pub mod sticky;
pub mod surface;
pub mod task_dag;
pub mod trajectory;
pub(crate) mod trajectory_pane;
pub mod transcript;
pub mod transcript_cache;
pub mod transcript_components;
pub mod transcript_row;
pub mod web_search;
