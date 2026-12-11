use chrono::{DateTime, NaiveDate, Utc};
use gpui::SharedString;
use tact_catalog::CatalogLocale;
use tact_desktop_core::{ProjectId, ProjectView, SessionSummaryView};

use crate::i18n::{self, TextKey};
use crate::ui::sidebar_nav::{
    SidebarNavItem, SidebarNavItemAction, SidebarNavLabels, SidebarSection, SidebarSectionCap,
};

/// Sessions one project block shows before its list scrolls.
///
/// The rail is a single column of project blocks. A cap keeps every project's
/// heading on screen no matter how deep one project gets; the alternative,
/// scrolling the whole rail, hides the other projects behind a busy one.
pub const SECTION_ROW_CAP: usize = 8;

/// The id of the block holding one project's sessions.
///
/// The rail writes this format and the shell used to re-parse it with its own
/// `strip_prefix` — two halves of one encoding, in two files. Both directions
/// live here so the format cannot drift: change it and the parser changes with
/// it.
pub const PROJECT_SECTION_PREFIX: &str = "sessions-project-";

/// The id of the pinned block.
pub const PINNED_SECTION_ID: &str = "sessions-pinned";

pub fn project_section_id(project: &ProjectId) -> String {
    format!("{PROJECT_SECTION_PREFIX}{}", project.0)
}

/// The project a section id belongs to, or `None` for the pinned block and any
/// other section.
pub fn project_of_section(section_id: &str) -> Option<ProjectId> {
    section_id
        .strip_prefix(PROJECT_SECTION_PREFIX)
        .map(|project| ProjectId(project.to_string()))
}

/// Short relative timestamp for rail rows ("2m ago", "Yesterday", "Oct 28").
pub fn relative_time(updated: DateTime<Utc>, now: DateTime<Utc>, locale: CatalogLocale) -> String {
    let seconds = now.signed_duration_since(updated).num_seconds().max(0);
    match seconds {
        0..=59 => match locale {
            CatalogLocale::En => "just now".into(),
            CatalogLocale::Zh => "刚刚".into(),
        },
        60..=3_599 => {
            let minutes = seconds / 60;
            match locale {
                CatalogLocale::En => format!("{minutes}m ago"),
                CatalogLocale::Zh => format!("{minutes} 分钟前"),
            }
        }
        3_600..=86_399 => {
            let hours = seconds / 3_600;
            match locale {
                CatalogLocale::En => format!("{hours}h ago"),
                CatalogLocale::Zh => format!("{hours} 小时前"),
            }
        }
        86_400..=172_799 => match locale {
            CatalogLocale::En => "Yesterday".into(),
            CatalogLocale::Zh => "昨天".into(),
        },
        172_800..=604_799 => {
            let days = seconds / 86_400;
            match locale {
                CatalogLocale::En => format!("{days}d ago"),
                CatalogLocale::Zh => format!("{days} 天前"),
            }
        }
        _ => match locale {
            CatalogLocale::En => updated.format("%b %-d").to_string(),
            CatalogLocale::Zh => updated.format("%m-%d").to_string(),
        },
    }
}

/// How much room the caller has for the count.
///
/// Two real constraints, not a style preference: the rail writes the count into
/// a sentence under the title, while the manager keeps it in a fixed 56px
/// column beside the timestamp so the numbers line up down the list. The
/// *wording* is one decision; only its length varies, so it is a parameter
/// rather than a second string built somewhere else — which is how the rail
/// came to say `messages` while the manager said `msgs`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MessageCountForm {
    /// `12 messages` / `12 条` — the rail's detail line.
    Sentence,
    /// `12 msgs` / `12 条` — the manager's fixed-width column.
    Column,
}

/// The message count as a label, in the form its surface can hold.
pub fn message_count_label(count: i64, locale: CatalogLocale, form: MessageCountForm) -> String {
    match (locale, form) {
        (CatalogLocale::En, MessageCountForm::Sentence) => format!("{count} messages"),
        (CatalogLocale::En, MessageCountForm::Column) => format!("{count} msgs"),
        // Chinese has no abbreviation to fall back to: the unit is one glyph.
        (CatalogLocale::Zh, _) => format!("{count} 条"),
    }
}

/// Second line of a session row: when it last moved and how much is in it.
pub fn session_detail(
    session: &SessionSummaryView,
    now: DateTime<Utc>,
    locale: CatalogLocale,
) -> String {
    let time = relative_time(session.updated_at, now, locale);
    format!(
        "{time} · {}",
        message_count_label(session.message_count, locale, MessageCountForm::Sentence)
    )
}

/// The rail's own heading words.
///
/// Here rather than in `root.rs` because they are the rail's vocabulary; the
/// only thing the shell adds is the locale. These were literal pairs in the
/// shell's `sidebar_nav_labels`, not catalog keys — the accessible names are
/// short and fixed, and `SidebarNavLabels` is a struct of `SharedString`s, so
/// moving them here keeps one home without inventing catalog entries.
pub fn labels(locale: CatalogLocale) -> SidebarNavLabels {
    match locale {
        CatalogLocale::En => SidebarNavLabels {
            workspace: "Workspace navigation".into(),
            filter: "Search sessions by title or id".into(),
            tree: "Session navigation items".into(),
            new_task: "New run".into(),
            collapse: "Collapse sessions".into(),
            expand: "Expand sessions".into(),
            no_items: "No sessions".into(),
            no_matches: "No matching sessions".into(),
            badge_prefix: "Badge".into(),
            contains_selected: "Contains selected item".into(),
            unavailable: "Unavailable".into(),
        },
        CatalogLocale::Zh => SidebarNavLabels {
            workspace: "工作区导航".into(),
            filter: "按标题或 ID 搜索会话".into(),
            tree: "会话导航项".into(),
            new_task: "新建运行".into(),
            collapse: "收起会话栏".into(),
            expand: "展开会话栏".into(),
            no_items: "暂无会话".into(),
            no_matches: "没有匹配的会话".into(),
            badge_prefix: "标记".into(),
            contains_selected: "包含当前选中项".into(),
            unavailable: "不可用".into(),
        },
    }
}

/// Which project blocks the reader has folded away.
///
/// A `HashSet` in the shell; the rail only asks "is this one folded", so the
/// list build takes a predicate instead of the container and stays pure.
pub type CollapsedProjects = std::collections::HashSet<ProjectId>;

/// The short form of a session id: last dash-separated segment, first four
/// characters.
///
/// Three places derive this (`title bar`, `transcript run meta`, `session
/// manager`) and they disagreed on case: two upper-cased it, one did not, so the
/// same session read `session 8f2a` in the title bar and `8F2A` in the transcript
/// header. Casing belongs to the caller because the two contexts differ (a
/// sentence vs a mono badge) — the *segment* belongs here.
pub fn short_session_id(id: &str) -> String {
    let last = id.rsplit('-').next().unwrap_or(id);
    // `chars`, not bytes: a four-byte slice of multibyte id panics.
    last.chars().take(4).collect()
}

/// [`short_session_id`], upper-cased for a mono badge.
pub fn short_session_badge(id: &str) -> String {
    short_session_id(id).to_uppercase()
}

/// A session's title, or a placeholder when the store has none yet.
///
/// Shared with the title bar and the session manager: all three show the same
/// session, so an untitled one must not read as "Untitled" in one place and
/// "New session" in another.
pub fn session_title_label(locale: CatalogLocale, title: &str, message_count: i64) -> String {
    if !title.trim().is_empty() {
        return title.to_string();
    }
    let key = if message_count == 0 {
        TextKey::NewSession
    } else {
        TextKey::UntitledSession
    };
    i18n::text(locale, key).to_string()
}

/// [`session_title_label`] for a stored row.
pub fn session_title(session: &SessionSummaryView, locale: CatalogLocale) -> String {
    session_title_label(locale, &session.title, session.message_count)
}

/// The initials a project block shows in its avatar.
///
/// Derived from the *path* segments, not the display name: `~/code/tact` and
/// `tact` must read as `TA`, and a display name of "Tact" would give `TA` too
/// but a repository name of `rust-infra/tact` would not.
pub fn project_initials(project: &str) -> String {
    let segments = project
        .split(['/', '\\'])
        .filter(|segment| !segment.is_empty())
        .collect::<Vec<_>>();
    let letters = segments
        .iter()
        .rev()
        .take(2)
        .filter_map(|segment| segment.chars().find(|ch| ch.is_alphanumeric()))
        .collect::<String>();
    let letters = if letters.is_empty() {
        "T".to_string()
    } else {
        letters.chars().rev().collect()
    };
    letters.to_uppercase()
}

/// The label a project block shows: its repository when known, else its name.
pub fn project_identity_label(project: &ProjectView) -> String {
    project
        .repository
        .as_ref()
        .map(|repository| repository.to_string())
        .unwrap_or_else(|| project.display_name.to_string())
}

/// Everything the rail's list build reads from the shell's snapshot.
///
/// A borrowed view rather than the whole `DesktopSnapshot`: the build needs
/// sessions, projects, the active id and the language, and nothing else. Taking
/// the four fields is what keeps this function pure and unit-testable without a
/// GPUI context.
pub struct RailLists<'a> {
    pub sessions: &'a [SessionSummaryView],
    /// Registered projects, used for a group's display name.
    pub projects: &'a [ProjectView],
    /// The project the host is currently running, used when a session's project
    /// is not in `projects` yet (the startup frame).
    pub current_project: Option<&'a ProjectView>,
    /// The row the rail should mark selected: the click target when a switch is
    /// in flight, else the live session.
    pub active_session: Option<&'a str>,
    pub collapsed: &'a CollapsedProjects,
    pub pinned_collapsed: bool,
    pub language: CatalogLocale,
    pub today: NaiveDate,
    pub now: DateTime<Utc>,
}

/// Build the rail's sections: a pinned block, then one block per project.
///
/// Pure on purpose. This used to be a 195-line method on `DesktopRoot`, which
/// meant the only way to check "pinned sessions leave their project group" was
/// to render the whole shell.
pub fn sections(lists: &RailLists<'_>) -> Vec<SidebarSection> {
    let language = lists.language;
    let text = |key| i18n::text(language, key);
    // Newest activity first, everywhere. The store already returns rows in this
    // order, but the rail does not own that query — a future source (a cached
    // catalog, a merged list) must not silently hand the rail an order of its
    // own, so the sort happens here too. `updated_at` moves on every appended
    // message, so it *is* "most recent activity".
    let mut ordered: Vec<&SessionSummaryView> = lists.sessions.iter().collect();
    ordered.sort_by(|left, right| {
        right
            .updated_at
            .cmp(&left.updated_at)
            // Two sessions touched in the same instant still need a stable
            // order: falling back to the id keeps the rail from reshuffling
            // between frames.
            .then_with(|| left.id.cmp(&right.id))
    });
    let mut pinned_items: Vec<SidebarNavItem> = Vec::new();
    let mut groups: Vec<(ProjectId, String, String, Vec<SidebarNavItem>)> = Vec::new();
    for session in ordered {
        let title = session_title(session, language);
        let locked = session.locked && lists.active_session != Some(session.id.as_str());
        let detail = session_detail(session, lists.now, language);
        let updated = session.updated_at.with_timezone(&chrono::Local);
        let trailing = if updated.date_naive() >= lists.today {
            updated.format("%H:%M").to_string()
        } else {
            updated.format("%b %-d").to_string()
        };
        let project_name = lists
            .projects
            .iter()
            .find(|project| project.id.as_ref() == Some(&session.project_id))
            .map(project_identity_label)
            .or_else(|| {
                lists
                    .current_project
                    .filter(|project| project.id.as_ref() == Some(&session.project_id))
                    .map(project_identity_label)
            })
            .or_else(|| {
                session
                    .root_dir
                    .file_name()
                    .and_then(|name| name.to_str())
                    .map(str::to_owned)
            })
            .unwrap_or_else(|| text(TextKey::Projects).to_string());
        let item = SidebarNavItem::new(session.id.clone(), title)
            .detail(detail)
            .trailing(trailing);
        // A locked row keeps every action the session itself supports. Rename,
        // Fork and Archive all write the store, not the live host, so the lock
        // held by another process is no obstacle: renaming a session that is
        // open elsewhere is exactly the tidy-up a reader reaches for after the
        // fact, and Fork is the way *into* a session that is locked, since the
        // branch is a new one to open. The row stays disabled as a *navigation*
        // target — it cannot be resumed — which is a different thing from
        // having no menu.
        let archived = session.archived_at.is_some();
        let pinned = session.pinned_at.is_some();
        let item = item
            .item_action(text(TextKey::Rename), SidebarNavItemAction::Rename)
            // Fork branches the transcript at this moment, so it sits next to
            // Rename among the non-destructive operations.
            .item_action(text(TextKey::Fork), SidebarNavItemAction::Fork)
            // Pin sits above Archive: it is the non-destructive one of the
            // remaining pair, and the destructive entry stays closest to the
            // pointer's resting place.
            .item_action(
                text(if pinned { TextKey::Unpin } else { TextKey::Pin }),
                if pinned {
                    SidebarNavItemAction::Unpin
                } else {
                    SidebarNavItemAction::Pin
                },
            )
            .item_action(
                text(if archived {
                    TextKey::Restore
                } else {
                    TextKey::Archive
                }),
                if archived {
                    SidebarNavItemAction::Restore
                } else {
                    SidebarNavItemAction::Archive
                },
            );
        let item = if locked {
            item.disabled(true).badge(text(TextKey::Locked))
        } else {
            item
        };
        // A pinned session leaves its project group for the pinned block at the
        // top. Keeping it in both places would draw the same session twice, and
        // the second copy would be the one the pointer is least likely to reach.
        if pinned {
            pinned_items.push(item);
            continue;
        }
        let group_id = project_section_id(&session.project_id);
        if let Some((_, _, _, items)) = groups
            .iter_mut()
            .find(|(project_id, _, _, _)| project_id == &session.project_id)
        {
            items.push(item);
        } else {
            groups.push((
                session.project_id.clone(),
                group_id,
                project_name,
                vec![item],
            ));
        }
    }
    let mut sections: Vec<SidebarSection> = groups
        .into_iter()
        .map(|(project_id, id, label, items)| {
            let count = items.len();
            SidebarSection::new(SharedString::from(id), SharedString::from(label.clone()))
                .leading(project_initials(&label))
                .meta(count.to_string())
                .action(text(TextKey::RemoveProject))
                .new_session_action(text(TextKey::NewSession))
                .collapsed(lists.collapsed.contains(&project_id))
                .items(items)
                // Past this many sessions the project scrolls inside itself, so
                // a long project cannot push its neighbours past the bottom of
                // the rail.
                .cap(SidebarSectionCap::rows(SECTION_ROW_CAP))
        })
        .collect();
    // The pinned block leads the rail, above every project group. It is its own
    // section rather than a flag on the rows because the whole point of pinning
    // is that the row stops belonging to a project's recency order. Its heading
    // says Pinned, not Sessions: the rail already carries a SESSIONS heading
    // above the list, and two headings with the same word would read as a bug.
    //
    // The block has no project identity, so it carries no avatar, no
    // remove-project action and no New session action — each of those means
    // "this project", and a pinned set spans projects.
    if !pinned_items.is_empty() {
        let pinned_count = pinned_items.len();
        sections.insert(
            0,
            SidebarSection::new(PINNED_SECTION_ID, text(TextKey::Pinned))
                .meta(pinned_count.to_string())
                .collapsed(lists.pinned_collapsed)
                .items(pinned_items)
                .cap(SidebarSectionCap::rows(SECTION_ROW_CAP)),
        );
    }
    if sections.is_empty() {
        sections.push(SidebarSection::new("sessions", text(TextKey::Sessions)).items(Vec::new()));
    }
    sections
}

#[cfg(test)]
mod tests {
    use super::relative_time;
    use chrono::{TimeZone as _, Utc};
    use tact_catalog::CatalogLocale as L;
    use tact_desktop_core::SessionSummaryView;

    use super::{MessageCountForm, message_count_label, session_detail};

    fn at(seconds_ago: i64) -> String {
        let now = Utc.with_ymd_and_hms(2026, 10, 31, 12, 0, 0).unwrap();
        relative_time(now - chrono::Duration::seconds(seconds_ago), now, L::En)
    }

    #[test]
    fn relative_labels_cover_each_bucket() {
        assert_eq!(at(5), "just now");
        assert_eq!(at(120), "2m ago");
        assert_eq!(at(3_600), "1h ago");
        assert_eq!(at(90_000), "Yesterday");
        assert_eq!(at(200_000), "2d ago");
        assert_eq!(at(2_000_000), "Oct 8");
    }

    /// The rail and the session manager must not answer "when" differently.
    ///
    /// They did: `root.rs` carried a second copy of this formatter for the
    /// manager's right-hand column, and the two disagreed on the newest bucket
    /// (`now` vs `just now`). Both surfaces now call [`relative_time`], so this
    /// asserts the single implementation rather than re-testing both copies.
    #[test]
    fn the_manager_does_not_carry_a_second_relative_time_formatter() {
        let manager = include_str!("session_manager.rs");
        assert!(
            !manager.contains("fn relative_session_time"),
            "a second \"how long ago\" formatter drifts from the rail's copy; \
             call session_rail::relative_time instead"
        );
        assert!(
            manager.contains("session_rail::relative_time("),
            "the manager's timestamp column must go through the rail's formatter"
        );
    }

    /// The count's wording is one decision with one short form, not two strings.
    #[test]
    fn the_manager_column_uses_the_shared_count_form() {
        assert_eq!(
            message_count_label(112, L::En, MessageCountForm::Sentence),
            "112 messages"
        );
        assert_eq!(
            message_count_label(112, L::En, MessageCountForm::Column),
            "112 msgs",
            "the 56px column keeps the short form so the numbers still line up"
        );
        assert_eq!(
            message_count_label(112, L::Zh, MessageCountForm::Column),
            message_count_label(112, L::Zh, MessageCountForm::Sentence),
            "Chinese has no shorter form: the unit is one glyph"
        );
    }

    #[test]
    fn the_detail_line_uses_the_sentence_form() {
        let session = SessionSummaryView {
            id: "s".into(),
            project_id: tact_desktop_core::ProjectId("p".into()),
            root_dir: "/tmp/p".into(),
            title: "t".into(),
            updated_at: Utc.with_ymd_and_hms(2026, 10, 31, 11, 58, 0).unwrap(),
            archived_at: None,
            pinned_at: None,
            locked: false,
            message_count: 2,
            search_score: 0,
        };
        let now = Utc.with_ymd_and_hms(2026, 10, 31, 12, 0, 0).unwrap();
        assert_eq!(session_detail(&session, now, L::En), "2m ago · 2 messages");
        assert_eq!(session_detail(&session, now, L::Zh), "2 分钟前 · 2 条");
    }
}

#[cfg(test)]
#[path = "session_rail_lists_tests.rs"]
mod list_tests;
