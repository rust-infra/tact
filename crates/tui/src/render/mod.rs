//! Render module — split by panel type.

mod bar;
pub(crate) mod cells;
mod input;
mod layout;
mod log;
mod log_style;
pub(crate) mod overlays;
pub(crate) mod popups;
pub(crate) mod render_md {
    pub(crate) use agent_tui_kit::render::render_md::*;
}
pub(crate) mod renderable {
    pub(crate) use agent_tui_kit::render::renderable::*;
}
pub(crate) mod slash_style;
pub(crate) mod task_panel;
pub(crate) mod util {
    pub(crate) use agent_tui_kit::render::util::*;
}

pub(super) use agent_tui_kit::render::input::wrap_line;
pub(super) use bar::{render_bottom_bar, render_status_bar};
pub(super) use input::render_input_box;
pub(super) use layout::render_main_area;
pub(super) use popups::{
    command_palette::render_command_palette, file_picker::render_file_picker,
    select::render_select_popup, slash_command::render_slash_command_popup,
};

#[cfg(test)]
mod log_render_tests;
#[cfg(test)]
mod narration_buffer_tests;
#[cfg(test)]
mod narration_region_tests;
#[cfg(test)]
mod popup_scene_tests;
#[cfg(test)]
mod render_gap_tests;
#[cfg(test)]
mod scene_tests;
#[cfg(test)]
mod tool_fold_tests;
#[cfg(test)]
mod trajectory_page_tests;

#[cfg(any(test, feature = "test-support"))]
pub mod test_harness;
