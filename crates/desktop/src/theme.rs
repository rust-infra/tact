use gpui::{App, BoxShadow, Hsla, hsla, px, rgba};
use gpui_component::{ActiveTheme as _, Theme, ThemeMode};
use tact_desktop_core::{Appearance, DesktopTheme};

use std::sync::OnceLock;

static REDUCED_TRANSPARENCY: OnceLock<bool> = OnceLock::new();
static HIGH_CONTRAST: OnceLock<bool> = OnceLock::new();

/// One complete desktop palette. The shell, the transcript, and every embedded
/// `gpui-component` surface read the same values, so a theme family changes the
/// whole window rather than repainting the chrome around fixed Apple colours.
#[derive(Clone, Copy)]
pub struct Palette {
    pub background: Hsla,
    pub foreground: Hsla,
    pub border: Hsla,
    pub input: Hsla,
    pub muted: Hsla,
    pub muted_foreground: Hsla,
    pub popover: Hsla,
    pub popover_foreground: Hsla,
    pub accent: Hsla,
    pub accent_foreground: Hsla,
    pub primary: Hsla,
    pub primary_hover: Hsla,
    pub primary_active: Hsla,
    pub primary_foreground: Hsla,
    pub secondary: Hsla,
    pub secondary_hover: Hsla,
    pub secondary_active: Hsla,
    pub secondary_foreground: Hsla,
    pub selection: Hsla,
    pub ring: Hsla,
    pub sidebar: Hsla,
    pub sidebar_foreground: Hsla,
    pub sidebar_border: Hsla,
    pub sidebar_accent: Hsla,
    pub sidebar_accent_foreground: Hsla,
    pub sidebar_primary: Hsla,
    pub sidebar_primary_foreground: Hsla,
    pub title_bar: Hsla,
    pub title_bar_border: Hsla,
    pub link: Hsla,
    pub link_hover: Hsla,
    pub link_active: Hsla,
    pub success: Hsla,
    pub success_foreground: Hsla,
    pub warning: Hsla,
    pub warning_foreground: Hsla,
    pub danger: Hsla,
    pub danger_foreground: Hsla,
    pub caret: Hsla,
    pub group_box: Hsla,
    pub group_box_foreground: Hsla,
    /// Lowest-contrast text: hints, zero values, decorative metadata.
    pub faint: Hsla,
    /// Background for code blocks and inline snippets.
    pub code_bg: Hsla,
    /// Raised tile background inside a card.
    pub tile: Hsla,
}

/// The palette installed by the last [`apply`], so components can read the
/// tokens `gpui-component`'s `Theme` does not carry (`faint`, `code_bg`,
/// `tile`) without duplicating the family decision.
static ACTIVE_PALETTE: OnceLock<std::sync::Mutex<Option<Palette>>> = OnceLock::new();

fn active_slot() -> &'static std::sync::Mutex<Option<Palette>> {
    ACTIVE_PALETTE.get_or_init(|| std::sync::Mutex::new(None))
}

/// The palette the running window is painted with.
///
/// Falls back to the Tact family matching the current `Theme` mode when no
/// window has applied a palette yet (component tests render standalone).
pub fn current(cx: &App) -> Palette {
    if let Some(palette) = active_slot().lock().ok().and_then(|slot| *slot) {
        return palette;
    }
    let appearance = match cx.theme().mode {
        ThemeMode::Light => Appearance::Light,
        ThemeMode::Dark => Appearance::Dark,
    };
    palette(DesktopTheme::Tact, appearance)
}

pub fn palette(theme: DesktopTheme, appearance: Appearance) -> Palette {
    match (theme, appearance) {
        (DesktopTheme::Tact, Appearance::Light) => tact_light(),
        (DesktopTheme::Tact, Appearance::Dark) => tact_dark(),
        (DesktopTheme::Claude, Appearance::Light) => claude_light(),
        (DesktopTheme::Claude, Appearance::Dark) => claude_dark(),
        (DesktopTheme::Cursor, Appearance::Light) => cursor_light(),
        (DesktopTheme::Cursor, Appearance::Dark) => cursor_dark(),
    }
}

pub fn apply(
    theme_family: DesktopTheme,
    appearance: Appearance,
    window: Option<&mut gpui::Window>,
    cx: &mut gpui::App,
) {
    Theme::change(
        match appearance {
            Appearance::Light => ThemeMode::Light,
            Appearance::Dark => ThemeMode::Dark,
        },
        window,
        cx,
    );
    let theme = Theme::global_mut(cx);
    theme.font_family = "PingFang SC".into();
    theme.mono_font_family = MONO_FONT_FAMILY.into();
    theme.font_size = px(14.);
    theme.mono_font_size = px(12.5);
    theme.radius = px(10.);
    theme.radius_lg = px(14.);
    theme.shadow = true;
    let palette = palette(theme_family, appearance);
    if let Ok(mut slot) = active_slot().lock() {
        *slot = Some(palette);
    }
    apply_palette(theme, &palette);
    Theme::sync_base(cx);
}

/// The lift under a card that floats on the canvas rather than sitting flush
/// in it.
///
/// Two layers, the way paper floats: a tight contact shadow that seats the
/// card, and a wide, low-alpha ambient one that separates it from the surface
/// behind. Dark surfaces take deeper ink — a black shadow over a near-black
/// canvas needs the extra weight to read at all.
pub fn floating_shadow(cx: &App) -> Vec<BoxShadow> {
    let appearance = match cx.theme().mode {
        ThemeMode::Light => Appearance::Light,
        ThemeMode::Dark => Appearance::Dark,
    };
    floating_shadow_for(appearance)
}

/// [`floating_shadow`] for callers that carry the appearance instead of the
/// app — the transcript's gate cards render from a snapshot.
pub fn floating_shadow_for(appearance: Appearance) -> Vec<BoxShadow> {
    let ink = match appearance {
        Appearance::Light => 0.07,
        Appearance::Dark => 0.38,
    };
    vec![
        BoxShadow::new(px(0.), px(1.), hsla(0., 0., 0., ink)).blur_radius(px(2.)),
        BoxShadow::new(px(0.), px(6.), hsla(0., 0., 0., ink))
            .blur_radius(px(14.))
            .spread_radius(px(-4.)),
    ]
}

fn apply_palette(theme: &mut Theme, palette: &Palette) {
    theme.background = palette.background;
    theme.foreground = palette.foreground;
    theme.border = palette.border;
    theme.input = palette.input;
    theme.muted = palette.muted;
    theme.muted_foreground = palette.muted_foreground;
    theme.popover = palette.popover;
    theme.popover_foreground = palette.popover_foreground;
    theme.accent = palette.accent;
    theme.accent_foreground = palette.accent_foreground;
    theme.primary = palette.primary;
    theme.primary_hover = palette.primary_hover;
    theme.primary_active = palette.primary_active;
    theme.primary_foreground = palette.primary_foreground;
    theme.secondary = palette.secondary;
    theme.secondary_hover = palette.secondary_hover;
    theme.secondary_active = palette.secondary_active;
    theme.secondary_foreground = palette.secondary_foreground;
    theme.selection = palette.selection;
    theme.ring = palette.ring;
    theme.sidebar = palette.sidebar;
    theme.sidebar_foreground = palette.sidebar_foreground;
    theme.sidebar_border = palette.sidebar_border;
    theme.sidebar_accent = palette.sidebar_accent;
    theme.sidebar_accent_foreground = palette.sidebar_accent_foreground;
    theme.sidebar_primary = palette.sidebar_primary;
    theme.sidebar_primary_foreground = palette.sidebar_primary_foreground;
    theme.title_bar = palette.title_bar;
    theme.title_bar_border = palette.title_bar_border;
    theme.link = palette.link;
    theme.link_hover = palette.link_hover;
    theme.link_active = palette.link_active;
    theme.success = palette.success;
    theme.success_foreground = palette.success_foreground;
    theme.warning = palette.warning;
    theme.warning_foreground = palette.warning_foreground;
    theme.danger = palette.danger;
    theme.danger_foreground = palette.danger_foreground;
    theme.caret = palette.caret;
    theme.group_box = palette.group_box;
    theme.group_box_foreground = palette.group_box_foreground;
    // The brand accent owns "running/active" too; gpui-component's default
    // info blue would clash with the teal primary.
    theme.info = palette.primary;
    theme.info_hover = palette.primary_hover;
    theme.info_active = palette.primary_active;
    theme.info_foreground = palette.primary_foreground;
}

fn tact_light() -> Palette {
    // WorkBuddy design language: neutral canvas, white cards, #ebebeb
    // hairlines, brand teal accent.
    Palette {
        background: color(0xf2f2f2),
        foreground: color(0x1d1d1f),
        border: color(0xebebeb),
        input: color(0xdedede),
        muted: color(0xebebeb),
        muted_foreground: color(0x777777),
        popover: color(0xffffff),
        popover_foreground: color(0x1d1d1f),
        accent: alpha(0x00c29a, 0.10),
        accent_foreground: color(0x1d1d1f),
        primary: color(0x00c29a),
        primary_hover: color(0x17cfaa),
        primary_active: color(0x009e7e),
        primary_foreground: color(0xffffff),
        secondary: color(0xf2f2f2),
        secondary_hover: color(0xebebeb),
        secondary_active: color(0xe2e2e2),
        secondary_foreground: color(0x1d1d1f),
        selection: alpha(0x00c29a, 0.18),
        ring: alpha(0x00c29a, 0.45),
        sidebar: color(0xf2f2f2),
        sidebar_foreground: color(0x1d1d1f),
        sidebar_border: color(0xebebeb),
        sidebar_accent: alpha(0x00c29a, 0.10),
        sidebar_accent_foreground: color(0x1d1d1f),
        sidebar_primary: color(0x00c29a),
        sidebar_primary_foreground: color(0xffffff),
        title_bar: color(0xf2f2f2),
        title_bar_border: color(0xebebeb),
        link: color(0x00c29a),
        link_hover: color(0x17cfaa),
        link_active: color(0x009e7e),
        success: color(0x0cbf5b),
        success_foreground: color(0xffffff),
        warning: color(0xff7800),
        warning_foreground: color(0xffffff),
        danger: color(0xf64041),
        danger_foreground: color(0xffffff),
        caret: color(0x00c29a),
        group_box: color(0xffffff),
        group_box_foreground: color(0x1d1d1f),
        faint: color(0x8a9099),
        code_bg: color(0xf7f7f7),
        tile: color(0xfafafa),
    }
}

fn tact_dark() -> Palette {
    Palette {
        background: color(0x1a1a1a),
        foreground: color(0xf5f5f5),
        border: color(0x333333),
        input: color(0x3d3d3d),
        muted: color(0x333333),
        muted_foreground: color(0xa6a6a6),
        popover: color(0x262626),
        popover_foreground: color(0xf5f5f5),
        accent: alpha(0x40d1b3, 0.16),
        accent_foreground: color(0xf5f5f5),
        primary: color(0x40d1b3),
        primary_hover: color(0x5adbbf),
        primary_active: color(0x2fb99d),
        primary_foreground: color(0x1a1a1a),
        secondary: color(0x2e2e2e),
        secondary_hover: color(0x383838),
        secondary_active: color(0x333333),
        secondary_foreground: color(0xf5f5f5),
        selection: alpha(0x40d1b3, 0.28),
        ring: alpha(0x40d1b3, 0.55),
        sidebar: color(0x1a1a1a),
        sidebar_foreground: color(0xf5f5f5),
        sidebar_border: color(0x333333),
        sidebar_accent: alpha(0x40d1b3, 0.16),
        sidebar_accent_foreground: color(0xf5f5f5),
        sidebar_primary: color(0x40d1b3),
        sidebar_primary_foreground: color(0x1a1a1a),
        title_bar: color(0x1a1a1a),
        title_bar_border: color(0x333333),
        link: color(0x40d1b3),
        link_hover: color(0x5adbbf),
        link_active: color(0x2fb99d),
        success: color(0x47cf84),
        success_foreground: color(0x1a1a1a),
        warning: color(0xff9540),
        warning_foreground: color(0x1a1a1a),
        danger: color(0xec7474),
        danger_foreground: color(0x1a1a1a),
        caret: color(0x40d1b3),
        group_box: color(0x262626),
        group_box_foreground: color(0xf5f5f5),
        faint: color(0x727882),
        code_bg: color(0x1f1f1f),
        tile: color(0x2a2a2a),
    }
}

fn claude_light() -> Palette {
    Palette {
        background: color(0xfaf9f5),
        foreground: color(0x1f1e1d),
        border: color(0xd9d6cc),
        input: alpha(0x8a8579, 0.25),
        muted: color(0xf0eee6),
        muted_foreground: color(0x6e6a60),
        popover: color(0xffffff),
        popover_foreground: color(0x1f1e1d),
        accent: alpha(0xb85535, 0.12),
        accent_foreground: color(0x1f1e1d),
        primary: color(0xb85535),
        primary_hover: color(0xc96442),
        primary_active: color(0x9e4529),
        primary_foreground: color(0xffffff),
        secondary: color(0xf0eee6),
        secondary_hover: color(0xe8e4da),
        secondary_active: color(0xddd8cc),
        secondary_foreground: color(0x1f1e1d),
        selection: alpha(0xb85535, 0.16),
        ring: alpha(0xb85535, 0.45),
        sidebar: color(0xf0eee6),
        sidebar_foreground: color(0x1f1e1d),
        sidebar_border: color(0xe2ded3),
        sidebar_accent: alpha(0xb85535, 0.12),
        sidebar_accent_foreground: color(0x1f1e1d),
        sidebar_primary: color(0xb85535),
        sidebar_primary_foreground: color(0xffffff),
        title_bar: color(0xfaf9f5),
        title_bar_border: color(0xd9d6cc),
        link: color(0xb85535),
        link_hover: color(0xc96442),
        link_active: color(0x9e4529),
        success: color(0x3d7a55),
        success_foreground: color(0xffffff),
        warning: color(0xbe7814),
        warning_foreground: color(0x1f1e1d),
        danger: color(0xbf4d43),
        danger_foreground: color(0xffffff),
        caret: color(0xb85535),
        group_box: color(0xffffff),
        group_box_foreground: color(0x1f1e1d),
        faint: color(0x8a8579),
        code_bg: color(0xf5f3ec),
        tile: color(0xf7f5ef),
    }
}

fn claude_dark() -> Palette {
    Palette {
        background: color(0x262624),
        foreground: color(0xf0eee6),
        border: color(0x444340),
        input: alpha(0xf0eee6, 0.16),
        muted: color(0x3a3937),
        muted_foreground: color(0xb7b5ac),
        popover: color(0x30302e),
        popover_foreground: color(0xf0eee6),
        accent: alpha(0xd97757, 0.18),
        accent_foreground: color(0xf0eee6),
        primary: color(0xd97757),
        primary_hover: color(0xe08a6a),
        primary_active: color(0xc15f3c),
        primary_foreground: color(0x1f1e1d),
        secondary: color(0x3a3937),
        secondary_hover: color(0x444340),
        secondary_active: color(0x30302e),
        secondary_foreground: color(0xf0eee6),
        selection: alpha(0xd97757, 0.28),
        ring: alpha(0xd97757, 0.55),
        sidebar: color(0x1f1e1d),
        sidebar_foreground: color(0xf0eee6),
        sidebar_border: color(0x3a3937),
        sidebar_accent: alpha(0xd97757, 0.18),
        sidebar_accent_foreground: color(0xf0eee6),
        sidebar_primary: color(0xd97757),
        sidebar_primary_foreground: color(0x1f1e1d),
        title_bar: color(0x262624),
        title_bar_border: color(0x444340),
        link: color(0xe08a6a),
        link_hover: color(0xe8a184),
        link_active: color(0xd97757),
        success: color(0x7faf8b),
        success_foreground: color(0x1f1e1d),
        warning: color(0xe0a458),
        warning_foreground: color(0x1f1e1d),
        danger: color(0xe57368),
        danger_foreground: color(0x1f1e1d),
        caret: color(0xd97757),
        group_box: color(0x30302e),
        group_box_foreground: color(0xf0eee6),
        faint: color(0x8f8d84),
        code_bg: color(0x1f1e1d),
        tile: color(0x2c2c2a),
    }
}

fn cursor_light() -> Palette {
    Palette {
        background: color(0xffffff),
        foreground: color(0x1f1f1f),
        border: color(0xe5e5e5),
        input: alpha(0x1f1f1f, 0.08),
        muted: color(0xf3f3f3),
        muted_foreground: color(0x6b6b6b),
        popover: color(0xffffff),
        popover_foreground: color(0x1f1f1f),
        accent: alpha(0x005fb8, 0.10),
        accent_foreground: color(0x1f1f1f),
        primary: color(0x005fb8),
        primary_hover: color(0x0070d8),
        primary_active: color(0x004e96),
        primary_foreground: color(0xffffff),
        secondary: color(0xf3f3f3),
        secondary_hover: color(0xebebeb),
        secondary_active: color(0xe0e0e0),
        secondary_foreground: color(0x1f1f1f),
        selection: alpha(0x005fb8, 0.14),
        ring: alpha(0x005fb8, 0.45),
        sidebar: color(0xf8f8f8),
        sidebar_foreground: color(0x1f1f1f),
        sidebar_border: color(0xe5e5e5),
        sidebar_accent: alpha(0x005fb8, 0.10),
        sidebar_accent_foreground: color(0x1f1f1f),
        sidebar_primary: color(0x005fb8),
        sidebar_primary_foreground: color(0xffffff),
        title_bar: color(0xffffff),
        title_bar_border: color(0xe5e5e5),
        link: color(0x005fb8),
        link_hover: color(0x0070d8),
        link_active: color(0x004e96),
        success: color(0x2e7d32),
        success_foreground: color(0xffffff),
        warning: color(0xbf8803),
        warning_foreground: color(0x1f1f1f),
        danger: color(0xe51400),
        danger_foreground: color(0xffffff),
        caret: color(0x005fb8),
        group_box: color(0xffffff),
        group_box_foreground: color(0x1f1f1f),
        faint: color(0x8a8a8a),
        code_bg: color(0xf7f7f7),
        tile: color(0xfafafa),
    }
}

fn cursor_dark() -> Palette {
    Palette {
        background: color(0x181818),
        foreground: color(0xd4d4d4),
        border: color(0x2b2b2b),
        input: alpha(0xd4d4d4, 0.12),
        muted: color(0x222222),
        muted_foreground: color(0x9d9d9d),
        popover: color(0x1f1f1f),
        popover_foreground: color(0xd4d4d4),
        accent: alpha(0x3794ff, 0.16),
        accent_foreground: color(0xd4d4d4),
        primary: color(0x0078d4),
        primary_hover: color(0x1a8ad4),
        primary_active: color(0x0062b1),
        primary_foreground: color(0xffffff),
        secondary: color(0x222222),
        secondary_hover: color(0x2b2b2b),
        secondary_active: color(0x303030),
        secondary_foreground: color(0xd4d4d4),
        selection: alpha(0x0078d4, 0.28),
        ring: alpha(0x3794ff, 0.55),
        sidebar: color(0x141414),
        sidebar_foreground: color(0xd4d4d4),
        sidebar_border: color(0x2b2b2b),
        sidebar_accent: alpha(0x3794ff, 0.16),
        sidebar_accent_foreground: color(0xffffff),
        sidebar_primary: color(0x0078d4),
        sidebar_primary_foreground: color(0xffffff),
        title_bar: color(0x181818),
        title_bar_border: color(0x2b2b2b),
        link: color(0x3794ff),
        link_hover: color(0x58a6ff),
        link_active: color(0x4daafc),
        success: color(0x89d185),
        success_foreground: color(0x181818),
        warning: color(0xcca700),
        warning_foreground: color(0x181818),
        danger: color(0xf14c4c),
        danger_foreground: color(0x181818),
        caret: color(0x3794ff),
        group_box: color(0x1f1f1f),
        group_box_foreground: color(0xd4d4d4),
        faint: color(0x7d7d7d),
        code_bg: color(0x141414),
        tile: color(0x1a1a1a),
    }
}

fn color(hex: u32) -> Hsla {
    rgba(hex << 8 | 0xff).into()
}

fn alpha(hex: u32, opacity: f32) -> Hsla {
    rgba(hex << 8 | ((opacity * 255.0) as u32)).into()
}

/// The size of body text that is not an input: tool output, transcript bodies,
/// the trajectory detail panel.
///
/// Matches what an input renders at. `gpui-component`'s input defaults to
/// `Size::Medium`, and `input_text_size(Medium)` is `text_sm`, which is
/// `0.875rem`. Markdown with no explicit size inherits `rem` instead, which is
/// 1rem and therefore a full step larger, so anything showing the same bytes an
/// input would show has to say this out loud.
///
/// In `rem`, not pixels: `rem_size` scales with the reader's text scale, and a
/// hard-coded `px` would ignore it.
///
/// Deliberately not asserted in a test: comparing a constant to a literal
/// cannot fail, so the check would be theatre. The doc comment above is where
/// the value's provenance lives, and `0.875 < 1` is the whole invariant.
pub const BODY_TEXT_SIZE_REM: f32 = 0.875;

/// The mono family the shell uses for ids, counters, and key hints.
///
/// One owner for the literal. It used to be spelled `"Lilex"` inline in 56
/// places across `root.rs` while every `ui/` module used
/// `cx.theme().mono_font_family` — the same value, two ways of saying it. A
/// user-configurable font would have changed 21 sites and silently left 56
/// behind, which is exactly the drift this constant prevents.
pub const MONO_FONT_FAMILY: &str = "Lilex";

/// The display family for run titles and section headlines.
///
/// Separate from `Theme::font_family` (`PingFang SC`, the body face) and from
/// [`MONO_FONT_FAMILY`]: a headline at 18–23px wants a display cut. Same reason
/// as the mono constant — one owner, so a font change is one edit rather than
/// a grep with survivors.
pub const DISPLAY_FONT_FAMILY: &str = "SF Pro Display";

pub const fn native_font_family() -> &'static str {
    #[cfg(target_os = "macos")]
    {
        "PingFang SC"
    }
    #[cfg(target_os = "windows")]
    {
        "Segoe UI"
    }
    #[cfg(all(unix, not(target_os = "macos")))]
    {
        "Noto Sans"
    }
}

pub fn reduced_transparency() -> bool {
    *REDUCED_TRANSPARENCY.get_or_init(|| {
        std::env::var_os("TACT_DESKTOP_REDUCED_TRANSPARENCY").is_some()
            || crate::platform::system_reduced_transparency()
    })
}

pub fn high_contrast() -> bool {
    *HIGH_CONTRAST.get_or_init(|| {
        std::env::var_os("TACT_DESKTOP_HIGH_CONTRAST").is_some()
            || crate::platform::system_high_contrast()
    })
}

pub fn scrim_color() -> Hsla {
    alpha(0x000000, scrim_opacity())
}

pub fn scrim_opacity() -> f32 {
    if reduced_transparency() { 0.62 } else { 0.35 }
}

pub fn border_width() -> f32 {
    if high_contrast() { 2.0 } else { 1.0 }
}

#[cfg(test)]
mod tests {
    use super::{Appearance, DesktopTheme, color, palette};

    /// A face literal spelled at a render site cannot follow a token change.
    ///
    /// `root.rs` used to carry 56 `"Lilex"` and 6 `"SF Pro Display"` literals
    /// while the `ui/` modules used the theme token. Both now resolve through
    /// [`super::MONO_FONT_FAMILY`] / [`super::DISPLAY_FONT_FAMILY`], so a font
    /// change is one edit instead of a grep with stragglers.
    #[test]
    fn font_literals_live_only_in_this_module() {
        for (file, source) in [
            ("root.rs", include_str!("root.rs")),
            ("ui/ansi.rs", include_str!("ui/ansi.rs")),
            ("ui/mermaid.rs", include_str!("ui/mermaid.rs")),
            (
                "ui/trajectory_pane.rs",
                include_str!("ui/trajectory_pane.rs"),
            ),
        ] {
            for literal in ["\"Lilex\"", "\"SF Pro Display\""] {
                assert!(
                    !source.contains(literal),
                    "{file} spells the font family inline ({literal}); \
                     use theme::MONO_FONT_FAMILY / DISPLAY_FONT_FAMILY"
                );
            }
        }
    }

    /// The tokens are the values `apply` installs, so they cannot drift apart.
    ///
    /// The literal moved out of `apply` and into [`super::MONO_FONT_FAMILY`];
    /// this pins the value so a "cleanup" that retypes the string in `apply`
    /// fails here rather than silently forking the face.
    #[test]
    fn the_font_tokens_hold_the_faces_the_shell_was_built_for() {
        assert_eq!(super::MONO_FONT_FAMILY, "Lilex");
        assert_eq!(super::DISPLAY_FONT_FAMILY, "SF Pro Display");
    }

    #[test]
    fn contrast_and_transparency_helpers_have_solid_fallbacks() {
        assert!(super::scrim_opacity() >= 0.35);
        assert!(super::border_width() >= 1.0);
    }

    #[test]
    fn tact_palette_uses_the_workbuddy_teal_and_neutral_canvas() {
        let light = palette(DesktopTheme::Tact, Appearance::Light);
        assert_eq!(light.primary, color(0x00c29a));
        assert_eq!(light.background, color(0xf2f2f2));
        assert_eq!(light.popover, color(0xffffff));
        assert_eq!(light.border, color(0xebebeb));

        let dark = palette(DesktopTheme::Tact, Appearance::Dark);
        assert_eq!(dark.primary, color(0x40d1b3));
        assert_eq!(dark.background, color(0x1a1a1a));
        assert_eq!(dark.popover, color(0x262626));
        assert_eq!(dark.border, color(0x333333));
    }

    #[test]
    fn claude_palette_uses_the_warm_cream_and_orange_pair() {
        let light = palette(DesktopTheme::Claude, Appearance::Light);
        assert_eq!(light.background, color(0xfaf9f5));
        assert_eq!(light.primary, color(0xb85535));

        let dark = palette(DesktopTheme::Claude, Appearance::Dark);
        assert_eq!(dark.background, color(0x262624));
        assert_eq!(dark.primary, color(0xd97757));
    }

    #[test]
    fn cursor_palette_uses_the_editor_chrome_and_blue_accent() {
        let light = palette(DesktopTheme::Cursor, Appearance::Light);
        assert_eq!(light.background, color(0xffffff));
        assert_eq!(light.sidebar, color(0xf8f8f8));
        assert_eq!(light.primary, color(0x005fb8));

        let dark = palette(DesktopTheme::Cursor, Appearance::Dark);
        assert_eq!(dark.background, color(0x181818));
        assert_eq!(dark.sidebar, color(0x141414));
        assert_eq!(dark.primary, color(0x0078d4));
    }

    #[test]
    fn title_bar_shares_the_chat_background() {
        for theme in [
            DesktopTheme::Tact,
            DesktopTheme::Claude,
            DesktopTheme::Cursor,
        ] {
            for appearance in [Appearance::Light, Appearance::Dark] {
                let palette = palette(theme, appearance);
                assert_eq!(
                    palette.title_bar, palette.background,
                    "{theme:?} {appearance:?} title bar must match the chat background"
                );
                assert_eq!(
                    palette.title_bar_border, palette.border,
                    "{theme:?} {appearance:?} title bar border must match the shell border"
                );
            }
        }
    }
}
