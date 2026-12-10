use tact_catalog::CatalogLocale;
use tact_desktop_core::{
    ExtensionsTab, ExtensionsView, HookItemSnapshot, HookSnapshot, McpPromptSnapshot,
    McpServerSnapshot, McpServerStatusSnapshot, SurfaceSnapshot,
};
use tact_host::{ExtensionSnapshot, MarketplaceSnapshot, PluginSnapshot, SkillSnapshot};

use super::filter_table::{FilterCell, FilterRow};
use super::status::mcp_status_label;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExtensionDialogState {
    pub tab: ExtensionsTab,
    pub query: String,
}

pub fn manage(view: &ExtensionsView) -> ExtensionDialogState {
    ExtensionDialogState {
        tab: view.tab,
        query: view.query.clone(),
    }
}

pub fn score_extension(query: &str, values: &[&str]) -> i32 {
    if query.trim().is_empty() {
        return 0;
    }
    values
        .iter()
        .filter_map(|value| tact_catalog::fuzzy_score(query, value))
        .max()
        .unwrap_or(-1)
}

pub fn matches_extension(query: &str, value: &str) -> bool {
    score_extension(query, &[value]) >= 0
}

/// Whether a skill row belongs in the filtered list.
///
/// The popover renders this row and `Enter` inserts its first match, so both
/// must ask the same question: a skill the list hides is a skill `Enter` must
/// not insert. The description is part of the answer because it is visible on
/// the row.
pub fn matches_skill(query: &str, name: &str, description: &str) -> bool {
    score_extension(query, &[name, description]) >= 0
}

fn ranked<'a, T>(
    query: &str,
    items: impl IntoIterator<Item = &'a T>,
    values: impl Fn(&T) -> Vec<&str>,
) -> Vec<&'a T>
where
    T: 'a,
{
    ranked_with_tie(query, items, values, |_| String::new())
}

fn ranked_with_tie<'a, T>(
    query: &str,
    items: impl IntoIterator<Item = &'a T>,
    values: impl Fn(&T) -> Vec<&str>,
    tie: impl Fn(&T) -> String,
) -> Vec<&'a T>
where
    T: 'a,
{
    let query = query.trim();
    let mut ranked = items
        .into_iter()
        .filter_map(|item| {
            let values = values(item);
            let score = if query.is_empty() {
                0
            } else {
                values
                    .into_iter()
                    .filter_map(|value| tact_catalog::fuzzy_score(query, value))
                    .max()?
            };
            Some((score, item))
        })
        .collect::<Vec<_>>();
    ranked.sort_by_key(|(score, item)| (std::cmp::Reverse(*score), tie(item)));
    ranked.into_iter().map(|(_, item)| item).collect()
}

pub fn ranked_mcp_servers<'a>(
    query: &str,
    servers: &'a [McpServerSnapshot],
) -> Vec<&'a McpServerSnapshot> {
    ranked(query, servers, |server| {
        vec![server.name.as_str(), server.transport.as_str()]
    })
}

pub fn ranked_mcp_prompts<'a>(
    query: &str,
    prompts: &'a [McpPromptSnapshot],
) -> Vec<&'a McpPromptSnapshot> {
    ranked(query, prompts, |prompt| {
        let mut values = vec![prompt.name.as_str(), prompt.server.as_str()];
        if let Some(description) = prompt.description.as_deref() {
            values.push(description);
        }
        values
    })
}

pub fn ranked_skills<'a>(query: &str, skills: &'a [SkillSnapshot]) -> Vec<&'a SkillSnapshot> {
    ranked_with_tie(
        query,
        skills,
        |skill| vec![skill.name.as_str(), skill.description.as_str()],
        |skill| skill.name.to_lowercase(),
    )
}

pub fn ranked_plugins<'a>(query: &str, plugins: &'a [PluginSnapshot]) -> Vec<&'a PluginSnapshot> {
    ranked(query, plugins, |plugin| {
        vec![plugin.name.as_str(), plugin.marketplace.as_str()]
    })
}

pub fn ranked_marketplaces<'a>(
    query: &str,
    marketplaces: &'a [MarketplaceSnapshot],
) -> Vec<&'a MarketplaceSnapshot> {
    ranked(query, marketplaces, |marketplace| {
        vec![marketplace.name.as_str(), marketplace.source.as_str()]
    })
}

pub fn ranked_hooks<'a>(query: &str, hooks: &'a HookSnapshot) -> Vec<(&'a HookItemSnapshot, bool)> {
    let hooks = hooks
        .trusted
        .iter()
        .map(|hook| (hook, false))
        .chain(hooks.pending.iter().map(|hook| (hook, true)));
    let query = query.trim();
    let mut ranked = hooks
        .filter_map(|hook| {
            let score = if query.is_empty() {
                0
            } else {
                score_extension(query, &[hook.0.source.as_str(), hook.0.command.as_str()])
            };
            (score >= 0).then_some((score, hook))
        })
        .collect::<Vec<_>>();
    ranked.sort_by_key(|(score, _)| std::cmp::Reverse(*score));
    ranked.into_iter().map(|(_, hook)| hook).collect()
}

pub struct ExtensionTableRows {
    mcp: Vec<FilterRow>,
    skills: Vec<FilterRow>,
    plugins: Vec<FilterRow>,
    hooks: Vec<FilterRow>,
}

impl ExtensionTableRows {
    pub fn new(
        surface: Option<&SurfaceSnapshot>,
        extensions: &ExtensionSnapshot,
        query: &str,
        locale: CatalogLocale,
    ) -> Self {
        let mcp = match surface {
            Some(SurfaceSnapshot::McpServers(servers)) => servers
                .iter()
                .map(|server| {
                    let action =
                        if matches!(server.status, McpServerStatusSnapshot::NeedsAuthorization) {
                            "auth"
                        } else {
                            "noop"
                        };
                    FilterRow::new(format!("mcp|{action}|{}", server.name), server.name.clone())
                        .cells([
                            FilterCell::new("name", truncate_table_text(&server.name, 32)),
                            FilterCell::new("detail", truncate_table_text(&server.transport, 84)),
                            FilterCell::new("status", mcp_status_label(&server.status, locale)),
                        ])
                })
                .collect(),
            _ => Vec::new(),
        };
        let skills = extensions
            .skills
            .iter()
            .map(|skill| {
                let status = match (locale, skill.enabled) {
                    (CatalogLocale::En, true) => "Enabled",
                    (CatalogLocale::En, false) => "Disabled",
                    (CatalogLocale::Zh, true) => "已启用",
                    (CatalogLocale::Zh, false) => "已禁用",
                };
                FilterRow::new(format!("skill|toggle|{}", skill.name), skill.name.clone()).cells([
                    FilterCell::new("name", truncate_table_text(&skill.name, 32)),
                    FilterCell::new("detail", truncate_table_text(&skill.description, 84)),
                    FilterCell::new("status", status),
                ])
            })
            .collect();
        let plugins = extensions
            .plugins
            .iter()
            .map(|plugin| {
                FilterRow::new(
                    format!("plugin|update|{}", plugin.name),
                    plugin.name.clone(),
                )
                .cells([
                    FilterCell::new("name", truncate_table_text(&plugin.name, 32)),
                    FilterCell::new("detail", truncate_table_text(&plugin.marketplace, 84)),
                    FilterCell::new(
                        "status",
                        plugin.version.clone().unwrap_or_else(|| "—".into()),
                    ),
                ])
            })
            .collect();
        let hooks = match surface {
            Some(SurfaceSnapshot::Hooks(snapshot)) => snapshot
                .trusted
                .iter()
                .chain(snapshot.pending.iter())
                .map(|hook| {
                    FilterRow::new(format!("hook|trust|{}", hook.source), hook.source.clone())
                        .cells([
                            FilterCell::new("name", hook.source.clone()),
                            FilterCell::new("detail", hook.command.clone()),
                            FilterCell::new("status", hook.event.clone()),
                        ])
                })
                .collect(),
            _ => Vec::new(),
        };
        Self {
            mcp: rank_table_rows(query, mcp),
            skills: rank_table_rows(query, skills),
            plugins: rank_table_rows(query, plugins),
            hooks: rank_table_rows(query, hooks),
        }
    }

    pub fn counts(&self) -> [usize; 4] {
        [
            self.mcp.len(),
            self.skills.len(),
            self.plugins.len(),
            self.hooks.len(),
        ]
    }

    pub fn into_rows(self, tab: ExtensionsTab) -> Vec<FilterRow> {
        match tab {
            ExtensionsTab::Mcp => self.mcp,
            ExtensionsTab::Skills => self.skills,
            ExtensionsTab::Plugins => self.plugins,
            ExtensionsTab::Hooks => self.hooks,
        }
    }
}

fn rank_table_rows(query: &str, rows: Vec<FilterRow>) -> Vec<FilterRow> {
    let query = query.trim();
    let mut ranked = rows
        .into_iter()
        .filter_map(|row| {
            let values = std::iter::once(row.label().as_ref())
                .chain(row.all_cells().iter().map(|cell| cell.value().as_ref()));
            let score = if query.is_empty() {
                0
            } else {
                values
                    .filter_map(|value| tact_catalog::fuzzy_score(query, value))
                    .max()?
            };
            Some((score, row))
        })
        .collect::<Vec<_>>();
    ranked.sort_by_key(|(score, row)| (std::cmp::Reverse(*score), row.label().to_lowercase()));
    ranked.into_iter().map(|(_, row)| row).collect()
}

fn truncate_table_text(text: &str, max_chars: usize) -> String {
    let mut chars = text.chars();
    let truncated = chars.by_ref().take(max_chars).collect::<String>();
    if chars.next().is_some() {
        format!("{truncated}…")
    } else {
        truncated
    }
}

#[cfg(test)]
mod tests {
    use gpui::TestAppContext;

    use super::*;

    #[gpui::test]
    fn extensions_manager_carries_query_into_full_dialog(_cx: &mut TestAppContext) {
        let view = ExtensionsView {
            tab: ExtensionsTab::Plugins,
            query: "git".into(),
            ..ExtensionsView::default()
        };
        assert_eq!(
            manage(&view),
            ExtensionDialogState {
                tab: ExtensionsTab::Plugins,
                query: "git".into()
            }
        );
    }

    #[test]
    fn extension_search_uses_the_shared_fuzzy_matcher() {
        assert!(matches_extension("gthb", "GitHub Marketplace"));
        assert!(!matches_extension("zzzz", "GitHub Marketplace"));
    }

    #[test]
    fn extension_scores_rank_prefixes_above_subsequences() {
        let prefix = score_extension("git", &["GitHub Marketplace", "git"]);
        let subsequence = score_extension("gthb", &["GitHub Marketplace"]);
        assert!(prefix > subsequence);
    }

    #[test]
    fn skill_ranking_matches_the_popover_and_manager_fields() {
        let skills = vec![
            SkillSnapshot {
                name: "deploy".into(),
                description: "Publish the release".into(),
                enabled: true,
                path: String::new(),
            },
            SkillSnapshot {
                name: "git-review".into(),
                description: "Review a commit".into(),
                enabled: true,
                path: String::new(),
            },
        ];

        let ranked = ranked_skills("commit", &skills);

        assert_eq!(ranked.len(), 1);
        assert_eq!(ranked[0].name, "git-review");
    }

    #[test]
    fn the_manager_projects_actions_and_filters_every_visible_cell() {
        let surface = SurfaceSnapshot::McpServers(vec![McpServerSnapshot {
            name: "github".into(),
            transport: "streamable_http".into(),
            source: "project".into(),
            status: McpServerStatusSnapshot::NeedsAuthorization,
        }]);
        let extensions = ExtensionSnapshot {
            skills: vec![SkillSnapshot {
                name: "release".into(),
                description: "api deploy".into(),
                enabled: true,
                path: String::new(),
            }],
            plugins: Vec::new(),
            marketplaces: Vec::new(),
        };

        let rows = ExtensionTableRows::new(Some(&surface), &extensions, "api", CatalogLocale::En);

        assert_eq!(rows.counts(), [0, 1, 0, 0]);
        assert_eq!(
            rows.into_rows(ExtensionsTab::Skills)[0].id().as_ref(),
            "skill|toggle|release"
        );

        let rows = ExtensionTableRows::new(
            Some(&surface),
            &ExtensionSnapshot {
                skills: Vec::new(),
                plugins: Vec::new(),
                marketplaces: Vec::new(),
            },
            "github",
            CatalogLocale::En,
        );
        assert_eq!(
            rows.into_rows(ExtensionsTab::Mcp)[0].id().as_ref(),
            "mcp|auth|github"
        );
    }
}
