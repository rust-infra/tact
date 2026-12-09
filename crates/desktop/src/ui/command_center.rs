//! The Command Center dialog: the palette plus the shell decisions around it.
//!
//! The shell used to sit inline in `root.rs`'s overlay `match` arm, where the
//! three decisions it makes — is the viewport compact, what does the caption
//! say, which key hints are shown — were interleaved with GPUI styling. Only
//! those three are conditional, and they are what the tests can pin; the styling
//! is fixed.
//!
//! `Root` keeps what it alone knows: which entity is the palette, the localized
//! strings, and the viewport size. Everything below the seam is presentation.

use gpui::{
    AnyElement, App, Entity, InteractiveElement as _, IntoElement, ParentElement as _, Role,
    SharedString, StatefulInteractiveElement as _, Styled as _, prelude::FluentBuilder as _, px,
};
use gpui_component::{ActiveTheme as _, h_flex, v_flex};

use crate::ui::command_search::CommandSearch;

/// Below this viewport height the dialog drops the caption and the hint row.
///
/// Both are one line each and neither is an action: on a short window they cost
/// the palette two of the rows it exists for.
pub const COMPACT_HEIGHT: f32 = 420.0;

/// Whether a viewport of this height gets the compact dialog.
pub fn is_compact(viewport_height: f32) -> bool {
    viewport_height < COMPACT_HEIGHT
}

/// The caption above the palette rows.
///
/// An empty query means the list is the recently used commands, not a search
/// result — saying "RESULTS · 0 OF 212" over an untouched palette reads as a
/// failed search.
pub fn caption(
    language: tact_catalog::CatalogLocale,
    query: &str,
    hit_count: usize,
    total: usize,
) -> String {
    let searching = !query.trim().is_empty();
    match language {
        tact_catalog::CatalogLocale::En => format!(
            "{} · {} OF {} · TYPE TO SEARCH",
            if searching {
                "RESULTS"
            } else {
                "RECENT COMMANDS"
            },
            hit_count,
            total
        ),
        tact_catalog::CatalogLocale::Zh => format!(
            "{} · {} / {} · 输入以搜索",
            if searching {
                "搜索结果"
            } else {
                "最近命令"
            },
            hit_count,
            total
        ),
    }
}

/// The key hints under the palette body.
pub fn hints(language: tact_catalog::CatalogLocale) -> [&'static str; 3] {
    match language {
        tact_catalog::CatalogLocale::En => ["↑↓ move", "↵ run", "Esc close"],
        tact_catalog::CatalogLocale::Zh => ["↑↓ 移动", "↵ 运行", "Esc 关闭"],
    }
}

/// The dialog's width for a viewport.
///
/// Narrower viewports lose margin, not padding: the palette keeps a 320px floor
/// so the search field and a command row stay legible, and stops growing at
/// 700px because a wider list only spreads the same rows further apart.
pub fn width(viewport_width: f32) -> f32 {
    (viewport_width - 32.0).clamp(320.0, 700.0)
}

/// Everything the shell resolves before the dialog is laid out.
pub struct CommandCenterScene {
    pub search: Entity<CommandSearch>,
    pub aria_label: SharedString,
    /// Spoken description of what the list currently shows.
    ///
    /// See [`summary`]: the caption is styled for sighted users (caps,
    /// separators, a `TYPE TO SEARCH` suffix), which a screen reader would read
    /// out as punctuation soup.
    pub aria_description: SharedString,
    pub viewport_width: f32,
    pub max_height: gpui::Pixels,
    /// The footer hints; `None` in the compact dialog.
    ///
    /// The caption is not here: it is the palette's own group label, so the
    /// shell hands it to `CommandSearch::set_caption` instead of painting a
    /// second copy above the list.
    pub hints: Option<[&'static str; 3]>,
}

/// Render the dialog around an already-resolved palette.
pub fn render(scene: CommandCenterScene, cx: &App) -> AnyElement {
    let theme = cx.theme();
    let hints = scene.hints;
    v_flex()
        .id("command-center-overlay")
        .debug_selector(|| "command-center-overlay".into())
        .role(Role::Dialog)
        .aria_label(scene.aria_label)
        .aria_description(scene.aria_description)
        .w(px(width(scene.viewport_width)))
        .max_h(scene.max_height)
        .gap(px(10.))
        .px(px(15.))
        .pt(px(14.))
        .pb(px(10.))
        .rounded(px(13.))
        .border_1()
        .border_color(theme.border)
        .bg(theme.popover)
        .shadow_lg()
        .overflow_y_scroll()
        .child(scene.search)
        .when_some(hints, |dialog, hints| {
            // The hint row is muted chrome, not a control: it says what the
            // keys already do and must not compete with the command rows.
            dialog.child(
                h_flex()
                    .flex_none()
                    .gap_3()
                    .text_xs()
                    .text_color(theme.muted_foreground)
                    .children(hints),
            )
        })
        .into_any_element()
}

/// A one-line description of what the dialog is showing, for assistive tech.
///
/// Screen readers get a sentence rather than the styled caption, which is laid
/// out in caps and separators.
pub fn summary(
    language: tact_catalog::CatalogLocale,
    query: &str,
    hit_count: usize,
    total: usize,
) -> String {
    let searching = !query.trim().is_empty();
    match (language, searching) {
        (tact_catalog::CatalogLocale::En, true) => format!("{hit_count} of {total} commands match"),
        (tact_catalog::CatalogLocale::En, false) => format!("{total} commands available"),
        (tact_catalog::CatalogLocale::Zh, true) => format!("{total} 条命令中匹配 {hit_count} 条"),
        (tact_catalog::CatalogLocale::Zh, false) => format!("共 {total} 条命令"),
    }
}

#[cfg(test)]
mod tests {
    use tact_catalog::CatalogLocale as L;

    use super::*;

    #[test]
    fn short_viewports_drop_the_caption_and_hints() {
        assert!(is_compact(COMPACT_HEIGHT - 1.0));
        assert!(!is_compact(COMPACT_HEIGHT));
        assert!(!is_compact(840.0));
    }

    #[test]
    fn an_untouched_palette_lists_recent_commands_not_results() {
        let recent = caption(L::En, "  ", 12, 212);
        assert!(recent.starts_with("RECENT COMMANDS"), "{recent}");
        assert!(recent.contains("12 OF 212"), "{recent}");

        let results = caption(L::En, "ses", 3, 212);
        assert!(results.starts_with("RESULTS"), "{results}");
    }

    #[test]
    fn the_chinese_caption_keeps_the_same_two_branches() {
        assert!(caption(L::Zh, "", 0, 212).starts_with("最近命令"));
        assert!(caption(L::Zh, "会话", 4, 212).starts_with("搜索结果"));
    }

    #[test]
    fn the_dialog_clamps_margin_padding_and_width() {
        assert_eq!(width(1280.0), 700.0, "no dialog wider than 700px");
        assert_eq!(width(600.0), 568.0, "margin is 16px a side");
        assert_eq!(width(300.0), 320.0, "320px floor keeps rows legible");
    }

    #[test]
    fn hints_are_localized_and_never_empty() {
        for language in [L::En, L::Zh] {
            let hints = hints(language);
            assert_eq!(hints.len(), 3);
            assert!(hints.iter().all(|hint| !hint.is_empty()));
        }
        assert_eq!(hints(L::En)[2], "Esc close");
    }

    #[test]
    fn the_aria_summary_is_a_sentence_not_the_styled_caption() {
        assert_eq!(summary(L::En, "", 0, 212), "212 commands available");
        assert_eq!(summary(L::En, "go", 2, 212), "2 of 212 commands match");
        assert_eq!(summary(L::Zh, "", 0, 212), "共 212 条命令");
        assert!(summary(L::Zh, "会话", 4, 212).contains('4'));
    }
}
