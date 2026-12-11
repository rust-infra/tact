use std::collections::{HashMap, HashSet};

use chrono::{DateTime, Utc};
use tact_catalog::CatalogLocale;
use tact_desktop_core::{ArchiveFilter, ProjectId, ProjectView, SessionId, SessionSummaryView};

use crate::i18n::{self, TextKey};
use crate::ui::session_rail::{
    self, MessageCountForm, message_count_label, project_identity_label, project_initials,
    session_title_label, short_session_id,
};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SessionManagerView {
    pub project_filter: Option<String>,
    pub filter: ArchiveFilter,
    pub query: String,
}

impl Default for SessionManagerView {
    fn default() -> Self {
        Self {
            project_filter: None,
            filter: ArchiveFilter::Active,
            query: String::new(),
        }
    }
}

/// The number of loaded sessions belonging to one project.
pub fn project_session_count(project: &ProjectId, sessions: &[SessionSummaryView]) -> usize {
    sessions
        .iter()
        .filter(|session| &session.project_id == project)
        .count()
}

pub fn filter_sessions<'a>(
    sessions: &'a [SessionSummaryView],
    view: &SessionManagerView,
) -> Vec<&'a SessionSummaryView> {
    let mut rows = sessions
        .iter()
        .filter(|session| match view.filter {
            ArchiveFilter::Active => session.archived_at.is_none(),
            ArchiveFilter::Archived => session.archived_at.is_some(),
            ArchiveFilter::All => true,
        })
        .filter(|session| {
            view.project_filter
                .as_ref()
                .is_none_or(|project| session.project_id.0 == *project)
        })
        .filter_map(|session| {
            if view.query.trim().is_empty() {
                return Some((0, session));
            }
            tact_catalog::fuzzy_score(&view.query, &session.title)
                .or_else(|| tact_catalog::fuzzy_score(&view.query, &session.id))
                .map(|score| (score, session))
        })
        .collect::<Vec<_>>();
    rows.sort_by(|(left_score, left), (right_score, right)| {
        right_score
            .cmp(left_score)
            .then_with(|| right.updated_at.cmp(&left.updated_at))
    });
    // The manager paints a project heading on every project change. Keep a
    // project's rows contiguous after the global score/recency sort so one
    // project never produces two headings.
    let mut grouped: Vec<(ProjectId, Vec<&SessionSummaryView>)> = Vec::new();
    for (_, session) in rows {
        if let Some((_, sessions)) = grouped
            .iter_mut()
            .find(|(project_id, _)| project_id == &session.project_id)
        {
            sessions.push(session);
        } else {
            grouped.push((session.project_id.clone(), vec![session]));
        }
    }
    grouped
        .into_iter()
        .flat_map(|(_, sessions)| sessions)
        .collect()
}

/// One row in the manager's project column.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ProjectFilterRow {
    All {
        label: String,
        detail: String,
        selected: bool,
    },
    Project {
        id: Option<ProjectId>,
        key: String,
        label: String,
        initials: String,
        detail: String,
        count: Option<usize>,
        selected: bool,
        removable: bool,
    },
    Add {
        label: String,
        detail: String,
    },
}

pub struct ProjectFilterListView<'a> {
    pub projects: &'a [ProjectView],
    pub filter: Option<&'a ProjectId>,
    pub sessions: &'a [SessionSummaryView],
    pub locale: CatalogLocale,
}

/// The project column: "all projects", every registered project, then add.
///
/// Session counts describe the loaded list, not the current filter, so a
/// project keeps its count while another filter narrows the list beside it.
pub fn project_filters(view: ProjectFilterListView<'_>) -> Vec<ProjectFilterRow> {
    let mut rows = vec![ProjectFilterRow::All {
        label: all_projects_label(view.locale).to_string(),
        detail: i18n::text(view.locale, TextKey::AllSessions).to_string(),
        selected: view.filter.is_none(),
    }];
    rows.extend(view.projects.iter().map(|project| {
        let label = project_identity_label(project);
        let count = project
            .id
            .as_ref()
            .filter(|_| project.available)
            .map(|id| project_session_count(id, view.sessions));
        ProjectFilterRow::Project {
            id: project.id.clone(),
            key: project
                .id
                .as_ref()
                .map(|id| id.0.clone())
                .unwrap_or_else(|| "none".into()),
            initials: project_initials(&label),
            label,
            detail: project_detail(view.locale, count),
            count,
            selected: project.id.as_ref() == view.filter,
            removable: project.id.is_some(),
        }
    }));
    rows.push(ProjectFilterRow::Add {
        label: i18n::text(view.locale, TextKey::AddProject).to_string(),
        detail: i18n::text(view.locale, TextKey::OpenAnotherWorkspace).to_string(),
    });
    rows
}

pub fn all_projects_label(locale: CatalogLocale) -> &'static str {
    match locale {
        CatalogLocale::En => "All projects",
        CatalogLocale::Zh => "全部项目",
    }
}

fn project_detail(locale: CatalogLocale, count: Option<usize>) -> String {
    match (locale, count) {
        (CatalogLocale::Zh, Some(count)) => format!("{count} 个会话"),
        (CatalogLocale::Zh, None) => "未加载会话".to_string(),
        (CatalogLocale::En, Some(count)) => format!("{count} sessions"),
        (CatalogLocale::En, None) => "No sessions loaded".to_string(),
    }
}

fn project_group_label(locale: CatalogLocale, name: &str, count: usize) -> String {
    match locale {
        CatalogLocale::En => format!("{name}, {count} sessions"),
        CatalogLocale::Zh => format!("{name}，{count} 个会话"),
    }
}

/// One session row as the manager paints it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ManagerSessionRow {
    pub id: String,
    pub project_id: ProjectId,
    pub title: String,
    pub subtitle: String,
    pub when: String,
    pub messages: String,
    pub archived: bool,
    /// Locked by another live session, so resuming this row is refused.
    pub locked: bool,
    pub current: bool,
    pub resumable: bool,
}

/// A heading followed by the sessions the manager shows beneath it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ManagerRow {
    Group {
        project_id: ProjectId,
        name: String,
        initials: String,
        count: usize,
        collapsed: bool,
    },
    Session(ManagerSessionRow),
}

pub struct ManagerListView<'a> {
    pub projects: &'a [ProjectView],
    pub current_project: &'a ProjectView,
    pub current_session: Option<&'a SessionId>,
    pub collapsed: &'a HashSet<ProjectId>,
    pub query_active: bool,
    pub switching: bool,
    pub locale: CatalogLocale,
    pub now: DateTime<Utc>,
}

/// Project headings and session rows for the manager's scroll area.
///
/// `sessions` is the already-filtered and sorted list (`filter_sessions` keeps
/// each project contiguous), so this owns only the row-level decisions: the
/// heading text, the collapse rule, and the fields a row displays.
pub fn session_rows(
    view: ManagerListView<'_>,
    sessions: &[&SessionSummaryView],
) -> Vec<ManagerRow> {
    let mut counts: HashMap<ProjectId, usize> = HashMap::new();
    for session in sessions {
        *counts.entry(session.project_id.clone()).or_default() += 1;
    }
    let mut rows = Vec::new();
    let mut previous: Option<ProjectId> = None;
    for session in sessions {
        let collapsed = !view.query_active && view.collapsed.contains(&session.project_id);
        if previous.as_ref() != Some(&session.project_id) {
            let name = project_name(&view, session);
            rows.push(ManagerRow::Group {
                project_id: session.project_id.clone(),
                initials: project_initials(&name),
                count: counts.get(&session.project_id).copied().unwrap_or_default(),
                collapsed,
                name,
            });
            previous = Some(session.project_id.clone());
        }
        if collapsed {
            continue;
        }
        rows.push(ManagerRow::Session(session_row(&view, session)));
    }
    rows
}

fn session_row(view: &ManagerListView<'_>, session: &SessionSummaryView) -> ManagerSessionRow {
    let current = view
        .current_session
        .is_some_and(|current| current.0 == session.id);
    let locked = session.locked && !current;
    let branch = view
        .projects
        .iter()
        .find(|project| project.id.as_ref() == Some(&session.project_id))
        .and_then(|project| project.branch.as_deref())
        .or_else(|| {
            (view.current_project.id.as_ref() == Some(&session.project_id))
                .then_some(view.current_project.branch.as_deref())
                .flatten()
        })
        .unwrap_or("—");
    let short_id = short_session_id(&session.id);
    ManagerSessionRow {
        id: session.id.clone(),
        project_id: session.project_id.clone(),
        title: session_title_label(view.locale, &session.title, session.message_count),
        subtitle: format!(
            "{branch} · {} {short_id}",
            i18n::text(view.locale, TextKey::SessionShort)
        ),
        when: session_rail::relative_time(session.updated_at, view.now, view.locale),
        messages: message_count_label(session.message_count, view.locale, MessageCountForm::Column),
        archived: session.archived_at.is_some(),
        locked,
        current,
        resumable: !locked && !view.switching,
    }
}

fn project_name(view: &ManagerListView<'_>, session: &SessionSummaryView) -> String {
    view.projects
        .iter()
        .find(|project| project.id.as_ref() == Some(&session.project_id))
        .map(project_identity_label)
        .or_else(|| {
            (view.current_project.id.as_ref() == Some(&session.project_id))
                .then(|| project_identity_label(view.current_project))
        })
        .or_else(|| {
            session
                .root_dir
                .file_name()
                .and_then(|name| name.to_str())
                .map(str::to_owned)
        })
        .unwrap_or_else(|| "—".into())
}

/// The heading's accessible label, e.g. `tact, 12 sessions`.
pub fn group_label(locale: CatalogLocale, name: &str, count: usize) -> String {
    project_group_label(locale, name, count)
}

#[cfg(test)]
mod tests {
    use chrono::{TimeZone as _, Utc};
    use gpui::TestAppContext;
    use tact_desktop_core::ProjectId;

    use super::*;

    fn session(id: &str, title: &str, archived: bool) -> SessionSummaryView {
        session_in("p", id, title, archived)
    }

    fn session_in(project: &str, id: &str, title: &str, archived: bool) -> SessionSummaryView {
        SessionSummaryView {
            id: id.into(),
            project_id: ProjectId(project.into()),
            root_dir: "/tmp/p".into(),
            title: title.into(),
            updated_at: Utc.with_ymd_and_hms(2026, 10, 30, 0, 0, 0).unwrap(),
            archived_at: archived.then(Utc::now),
            pinned_at: None,
            locked: false,
            message_count: 1,
            search_score: 0,
        }
    }

    fn session_at(project: &str, id: &str, title: &str, minutes_ago: i64) -> SessionSummaryView {
        let mut session = session_in(project, id, title, false);
        session.updated_at = Utc.with_ymd_and_hms(2026, 10, 30, 12, 0, 0).unwrap()
            - chrono::Duration::minutes(minutes_ago);
        session
    }

    #[gpui::test]
    fn session_manager_filters_active_and_archived(_cx: &mut TestAppContext) {
        let rows = vec![
            session("a", "Active", false),
            session("b", "Archived", true),
        ];
        let mut view = SessionManagerView::default();
        assert_eq!(filter_sessions(&rows, &view).len(), 1);
        view.filter = ArchiveFilter::Archived;
        assert_eq!(filter_sessions(&rows, &view)[0].id, "b");
        view.filter = ArchiveFilter::All;
        assert_eq!(filter_sessions(&rows, &view).len(), 2);
    }

    #[gpui::test]
    fn session_manager_fuzzy_search_finds_abbreviations(_cx: &mut TestAppContext) {
        let rows = vec![
            session("a", "Fix authentication retry", false),
            session("b", "Update dashboard", false),
        ];
        let view = SessionManagerView {
            query: "auth".into(),
            ..SessionManagerView::default()
        };
        assert_eq!(filter_sessions(&rows, &view)[0].id, "a");
    }

    #[gpui::test]
    fn project_counts_include_every_loaded_project(_cx: &mut TestAppContext) {
        let rows = vec![
            session_in("a", "a1", "Loaded one", false),
            session_in("a", "a2", "Loaded two", false),
            session_in("b", "b1", "Other project", false),
        ];
        assert_eq!(project_session_count(&ProjectId("a".into()), &rows), 2);
        assert_eq!(project_session_count(&ProjectId("b".into()), &rows), 1);
        assert_eq!(project_session_count(&ProjectId("c".into()), &rows), 0);
    }

    #[gpui::test]
    fn filtered_rows_keep_each_projects_group_contiguous(_cx: &mut TestAppContext) {
        let rows = vec![
            session_at("a", "a-new", "A new", 1),
            session_at("b", "b-new", "B new", 2),
            session_at("a", "a-old", "A old", 3),
            session_at("b", "b-old", "B old", 4),
        ];
        let filtered = filter_sessions(&rows, &SessionManagerView::default());
        let projects: Vec<&str> = filtered
            .iter()
            .map(|session| session.project_id.0.as_str())
            .collect();
        let ids: Vec<&str> = filtered.iter().map(|session| session.id.as_str()).collect();
        assert_eq!(projects, ["a", "a", "b", "b"]);
        assert_eq!(ids, ["a-new", "a-old", "b-new", "b-old"]);
    }

    fn project(id: &str, name: &str, available: bool, branch: Option<&str>) -> ProjectView {
        ProjectView {
            id: Some(ProjectId(id.into())),
            root: Some(format!("/tmp/{id}").into()),
            display_name: name.into(),
            branch: branch.map(std::sync::Arc::from),
            head: None,
            repository: None,
            available,
        }
    }

    fn manager_view<'a>(
        projects: &'a [ProjectView],
        collapsed: &'a std::collections::HashSet<ProjectId>,
    ) -> ManagerListView<'a> {
        ManagerListView {
            projects,
            current_project: &projects[0],
            current_session: None,
            collapsed,
            query_active: false,
            switching: false,
            locale: tact_catalog::CatalogLocale::En,
            now: Utc.with_ymd_and_hms(2026, 10, 30, 12, 0, 0).unwrap(),
        }
    }

    #[test]
    fn manager_rows_group_sessions_and_honor_collapse() {
        let projects = vec![
            project("a", "Project A", true, Some("main")),
            project("b", "Project B", true, None),
        ];
        let sessions = [
            session_in("a", "a1", "A one", false),
            session_in("a", "a2", "A two", false),
            session_in("b", "b1", "B one", false),
        ];
        let collapsed = std::collections::HashSet::from([ProjectId("a".into())]);
        let filtered: Vec<&SessionSummaryView> = sessions.iter().collect();

        let rows = session_rows(manager_view(&projects, &collapsed), &filtered);

        assert!(matches!(
            &rows[0],
            ManagerRow::Group { project_id, name, count: 2, collapsed: true, .. }
                if project_id.0 == "a" && name == "Project A"
        ));
        assert!(matches!(
            &rows[1],
            ManagerRow::Group { project_id, count: 1, collapsed: false, .. }
                if project_id.0 == "b"
        ));
        assert!(matches!(
            &rows[2],
            ManagerRow::Session(ManagerSessionRow { id, subtitle, .. })
                if id == "b1" && subtitle.starts_with("— · session ")
        ));
        assert_eq!(
            rows.len(),
            3,
            "collapsed project contributes no session rows"
        );
    }

    #[test]
    fn manager_rows_keep_lock_and_current_state_apart() {
        let projects = vec![project("a", "Project A", true, None)];
        let mut locked = session_in("a", "a1", "Locked", false);
        locked.locked = true;
        let sessions = [locked];
        let collapsed = std::collections::HashSet::new();
        let filtered: Vec<&SessionSummaryView> = sessions.iter().collect();

        let rows = session_rows(manager_view(&projects, &collapsed), &filtered);
        let ManagerRow::Session(row) = &rows[1] else {
            panic!("expected a session row");
        };
        assert!(row.locked);
        assert!(!row.resumable);

        let current = SessionId("a1".into());
        let mut view = manager_view(&projects, &collapsed);
        view.current_session = Some(&current);
        let rows = session_rows(view, &filtered);
        let ManagerRow::Session(row) = &rows[1] else {
            panic!("expected a session row");
        };
        assert!(row.current);
        assert!(!row.locked, "the live session's own lock is not a lockout");
        assert!(row.resumable);
    }

    #[test]
    fn project_filters_count_loaded_sessions_and_mark_the_choice() {
        let projects = vec![
            project("a", "Project A", true, None),
            project("b", "Project B", true, None),
        ];
        let sessions = [
            session_in("a", "a1", "A one", false),
            session_in("a", "a2", "A two", false),
            session_in("b", "b1", "B one", false),
        ];
        let selected = ProjectId("b".into());

        let rows = project_filters(ProjectFilterListView {
            projects: &projects,
            filter: Some(&selected),
            sessions: &sessions,
            locale: tact_catalog::CatalogLocale::En,
        });

        assert!(matches!(
            &rows[0],
            ProjectFilterRow::All {
                selected: false,
                ..
            }
        ));
        assert!(matches!(
            &rows[1],
            ProjectFilterRow::Project {
                key,
                count: Some(2),
                selected: false,
                removable: true,
                ..
            } if key == "a"
        ));
        assert!(matches!(
            &rows[2],
            ProjectFilterRow::Project {
                key,
                count: Some(1),
                selected: true,
                ..
            } if key == "b"
        ));
        assert!(matches!(&rows[3], ProjectFilterRow::Add { .. }));
    }
}
