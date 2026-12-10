use tact_catalog::{CatalogLocale, SettingId};
use tact_desktop_core::{
    Appearance, DesktopSnapshot, DesktopTheme, PermissionModeView, SettingMode, ThoughtTiers,
};

use crate::i18n::{self, TextKey};

/// The settings a search query keeps, in catalog order.
pub fn rows(query: &str) -> impl Iterator<Item = SettingId> + '_ {
    let query = query.to_ascii_lowercase();
    SettingId::ALL
        .iter()
        .copied()
        .filter(move |id| query.is_empty() || id.as_str().to_ascii_lowercase().contains(&query))
}

/// Whether a setting is applied live or only on the next launch.
pub fn mode_label(id: SettingId, locale: CatalogLocale) -> &'static str {
    match tact_desktop_core::setting_mode(id) {
        SettingMode::Live if id == SettingId::SubagentModel => {
            i18n::text(locale, TextKey::NextChild)
        }
        SettingMode::Live => i18n::text(locale, TextKey::Live),
        SettingMode::StartupGlobal => i18n::text(locale, TextKey::RequiresRestart),
    }
}

/// The value a settings row shows for `id`.
pub fn display_value(id: SettingId, snapshot: &DesktopSnapshot) -> String {
    match id {
        SettingId::Model => snapshot
            .runtime
            .model
            .as_deref()
            .filter(|model| !model.is_empty())
            .unwrap_or(&snapshot.composer.model)
            .to_string(),
        SettingId::SubagentModel => snapshot.composer.subagent_model.to_string(),
        SettingId::ReasoningEffort => snapshot
            .composer
            .effort
            .as_deref()
            .unwrap_or("—")
            .to_string(),
        SettingId::PermissionMode => match snapshot.composer.permission_mode {
            PermissionModeView::Default => "default".into(),
            PermissionModeView::Plan => "plan".into(),
            PermissionModeView::Auto => "auto".into(),
        },
        SettingId::Notifications => if snapshot.notifications { "on" } else { "off" }.into(),
        SettingId::HookOutput => if snapshot.show_hook_output {
            "on"
        } else {
            "off"
        }
        .into(),
        SettingId::Theme => match snapshot.appearance {
            Appearance::Light => "light".into(),
            Appearance::Dark => "dark".into(),
        },
        SettingId::ThemeFamily => snapshot.theme.label().into(),
        // Not the catalog's `TextKey::English` (`英文`): a language picker names
        // each language *in itself*, so the Chinese option reads `中文`, not
        // "Chinese"/"英文". The pair is deliberately asymmetric and stays
        // inline; `Self::Language` is the only setting that does this.
        SettingId::Language => match snapshot.language {
            CatalogLocale::En => "English".into(),
            CatalogLocale::Zh => "中文".into(),
        },
        SettingId::Provider => non_empty(&snapshot.settings.provider),
        SettingId::ApiKey => {
            if snapshot.settings.api_key_set {
                "••••••".into()
            } else {
                "—".into()
            }
        }
        SettingId::BaseUrl => non_empty(&snapshot.settings.base_url),
        SettingId::MaxTokens => optional_number(snapshot.settings.max_tokens.map(u64::from)),
        SettingId::ModelContextWindow => {
            optional_number(snapshot.settings.context_window.map(|value| value as u64))
        }
        SettingId::SnapshotMaxItems => optional_number(
            snapshot
                .settings
                .snapshot_max_items
                .map(|value| value as u64),
        ),
        SettingId::MicroCompact => if snapshot.settings.micro_compact {
            "on"
        } else {
            "off"
        }
        .into(),
        SettingId::TokioConsole => {
            if snapshot.settings.tokio_console {
                "on".into()
            } else {
                "off".into()
            }
        }
        SettingId::SkillBodyAutoInject => {
            if snapshot.settings.skill_body_auto_inject {
                "on".into()
            } else {
                "off".into()
            }
        }
        SettingId::ConfigPath => snapshot
            .settings
            .config_path
            .clone()
            .unwrap_or_else(|| "—".into()),
        SettingId::ThinkingBudget => snapshot
            .composer
            .thinking_budget
            .map(|budget| budget.to_string())
            .unwrap_or_else(|| "—".into()),
    }
}

/// The choices a setting's picker offers, as `(label, stable value)` pairs.
pub fn choices(id: SettingId, locale: CatalogLocale, model: Option<&str>) -> Vec<(String, String)> {
    match id {
        // The tiers belong to the model, not to the desktop: an effort model
        // takes a named tier and a budget model takes a token count. Listing
        // the five effort names for every model offered a control a budget
        // model ignores, and hid `minimal`/`none`, which the wire accepts.
        SettingId::ReasoningEffort => {
            let tiers = model.and_then(thought_tiers_for);
            let values: Vec<String> = match tiers {
                Some(tiers) => tiers.candidates,
                None => tact_desktop_core::DEFAULT_THINKING_BUDGETS
                    .iter()
                    .map(|budget| budget.to_string())
                    .collect(),
            };
            values
                .into_iter()
                .map(|value| (thought_tier_label(locale, &value), value))
                .collect()
        }
        SettingId::PermissionMode => vec![
            (
                i18n::text(locale, TextKey::PermissionDefault).into(),
                "default".into(),
            ),
            (
                i18n::text(locale, TextKey::PermissionPlan).into(),
                "plan".into(),
            ),
            (
                i18n::text(locale, TextKey::PermissionAuto).into(),
                "auto".into(),
            ),
        ],
        SettingId::Theme => vec![
            (i18n::text(locale, TextKey::Light).into(), "light".into()),
            (i18n::text(locale, TextKey::Dark).into(), "dark".into()),
        ],
        SettingId::ThemeFamily => DesktopTheme::ALL
            .iter()
            .map(|theme| (theme.label().to_string(), theme.value().to_string()))
            .collect(),
        SettingId::Language => vec![
            (i18n::text(locale, TextKey::English).into(), "en".into()),
            ("中文".into(), "zh".into()),
        ],
        SettingId::Notifications
        | SettingId::HookOutput
        | SettingId::MicroCompact
        | SettingId::TokioConsole
        | SettingId::SkillBodyAutoInject => {
            vec![
                (i18n::text(locale, TextKey::On).into(), "true".into()),
                (i18n::text(locale, TextKey::Off).into(), "false".into()),
            ]
        }
        _ => Vec::new(),
    }
}

/// The thought control's tiers for `model`, or `None` before config lands.
///
/// The ladder itself is `tact_host::thought`'s, so the desktop cannot offer a
/// tier the model rejects, and an effort model and a budget model each get the
/// control that actually applies to them.
fn thought_tiers_for(model: &str) -> Option<ThoughtTiers> {
    tact_desktop_core::thought_tiers(model)
}

/// Localized label for one thought tier.
fn thought_tier_label(locale: CatalogLocale, value: &str) -> String {
    match value {
        "none" => i18n::text(locale, TextKey::ReasoningNone).into(),
        "minimal" => i18n::text(locale, TextKey::ReasoningMinimal).into(),
        "low" => i18n::text(locale, TextKey::ReasoningLow).into(),
        "medium" => i18n::text(locale, TextKey::ReasoningMedium).into(),
        "high" => i18n::text(locale, TextKey::ReasoningHigh).into(),
        "xhigh" => i18n::text(locale, TextKey::ReasoningExtraHigh).into(),
        "max" => i18n::text(locale, TextKey::ReasoningMax).into(),
        // A budget tier is a token count; `0` is "thinking off", which the
        // number alone would not say.
        "0" => i18n::text(locale, TextKey::ReasoningNone).into(),
        other => other.to_string(),
    }
}

fn non_empty(value: &str) -> String {
    if value.is_empty() {
        "—".into()
    } else {
        value.to_string()
    }
}

fn optional_number(value: Option<u64>) -> String {
    value
        .map(|value| value.to_string())
        .unwrap_or_else(|| "—".into())
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use tact_desktop_core::{DesktopConfig, DesktopSnapshot};

    use super::*;

    fn probe_dir(label: &str) -> PathBuf {
        let path = std::env::temp_dir().join(format!(
            "tact-desktop-settings-{label}-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir_all(&path).unwrap();
        path
    }

    fn empty_snapshot(label: &str) -> (DesktopSnapshot, PathBuf) {
        let data_dir = probe_dir(label);
        let config = DesktopConfig::load(data_dir.clone()).unwrap();
        (DesktopSnapshot::empty(&config), data_dir)
    }

    #[test]
    fn chinese_permission_choices_keep_stable_values() {
        assert_eq!(
            choices(SettingId::PermissionMode, CatalogLocale::Zh, None),
            vec![
                (
                    i18n::text(CatalogLocale::Zh, TextKey::PermissionDefault).into(),
                    "default".into()
                ),
                (
                    i18n::text(CatalogLocale::Zh, TextKey::PermissionPlan).into(),
                    "plan".into()
                ),
                (
                    i18n::text(CatalogLocale::Zh, TextKey::PermissionAuto).into(),
                    "auto".into()
                ),
            ]
        );
    }

    #[test]
    fn effort_choices_come_from_the_shared_ladder() {
        // The desktop must not keep its own copy of the tier ladder: whatever
        // `tact_host::thought` offers for this model is what the control shows.
        // A fixed five-name list here is exactly the bug this replaced — it
        // dropped `minimal`/`none` and offered effort names to budget models.
        let values: Vec<String> = choices(
            SettingId::ReasoningEffort,
            CatalogLocale::En,
            Some("some-model"),
        )
        .into_iter()
        .map(|(_, value)| value)
        .collect();
        let expected = match tact_desktop_core::thought_tiers("some-model") {
            Some(tiers) => tiers.candidates,
            // No installed config: the documented fallback ladder.
            None => tact_desktop_core::DEFAULT_THINKING_BUDGETS
                .iter()
                .map(|budget| budget.to_string())
                .collect(),
        };
        assert_eq!(
            values, expected,
            "the desktop control must mirror the shared ladder exactly"
        );
    }

    #[test]
    fn theme_family_setting_offers_every_desktop_family() {
        assert_eq!(
            choices(SettingId::ThemeFamily, CatalogLocale::En, None),
            vec![
                ("Tact".to_string(), "tact".to_string()),
                ("Claude".to_string(), "claude".to_string()),
                ("Cursor".to_string(), "cursor".to_string()),
            ]
        );

        let (mut snapshot, data_dir) = empty_snapshot("theme-family-value");
        snapshot.theme = DesktopTheme::Cursor;
        assert_eq!(display_value(SettingId::ThemeFamily, &snapshot), "Cursor");
        let _ = std::fs::remove_dir_all(data_dir);
    }

    #[test]
    fn startup_global_settings_display_their_values() {
        let (mut snapshot, data_dir) = empty_snapshot("values");
        snapshot.settings.provider = "deepseek".into();
        snapshot.settings.base_url = "https://api.example.com".into();
        snapshot.settings.api_key_set = true;
        snapshot.settings.max_tokens = Some(8192);
        snapshot.settings.context_window = Some(128_000);
        snapshot.settings.config_path = Some("/tmp/tact.toml".into());
        snapshot.composer.thinking_budget = Some(4_096);
        assert_eq!(display_value(SettingId::Provider, &snapshot), "deepseek");
        assert_eq!(
            display_value(SettingId::BaseUrl, &snapshot),
            "https://api.example.com"
        );
        assert_eq!(display_value(SettingId::ApiKey, &snapshot), "••••••");
        assert_eq!(display_value(SettingId::MaxTokens, &snapshot), "8192");
        assert_eq!(
            display_value(SettingId::ModelContextWindow, &snapshot),
            "128000"
        );
        assert_eq!(
            display_value(SettingId::ConfigPath, &snapshot),
            "/tmp/tact.toml"
        );
        assert_eq!(display_value(SettingId::ThinkingBudget, &snapshot), "4096");
        let _ = std::fs::remove_dir_all(data_dir);
    }
}
