//! Tests for the rail's pure list build.
//!
//! These live in their own file so the module's `tests` stays about copy and
//! these stay about structure. Everything here runs without a GPUI context:
//! that is the whole point of `sections` taking a `RailLists` view.

use chrono::{Duration, TimeZone as _, Utc};
use tact_catalog::CatalogLocale as L;
use tact_desktop_core::{ProjectId, ProjectView, SessionSummaryView};

use super::{CollapsedProjects, RailLists, SECTION_ROW_CAP, sections};

fn at_minutes_ago(minutes: i64) -> chrono::DateTime<Utc> {
    Utc.with_ymd_and_hms(2026, 10, 31, 12, 0, 0).unwrap() - Duration::minutes(minutes)
}

fn project(id: &str, name: &str) -> ProjectView {
    ProjectView {
        id: Some(ProjectId(id.into())),
        root: Some(format!("/tmp/{id}").into()),
        display_name: name.into(),
        branch: Some("main".into()),
        head: Some("1111111".into()),
        repository: None,
        available: true,
    }
}

fn session(id: &str, project_id: &str, minutes_ago: i64) -> SessionSummaryView {
    SessionSummaryView {
        id: id.into(),
        project_id: ProjectId(project_id.into()),
        root_dir: format!("/tmp/{project_id}").into(),
        title: id.into(),
        updated_at: at_minutes_ago(minutes_ago),
        archived_at: None,
        pinned_at: None,
        locked: false,
        message_count: 3,
        search_score: 0,
    }
}

fn build(sessions: &[SessionSummaryView], projects: &[ProjectView]) -> Vec<super::SidebarSection> {
    sections(&RailLists {
        sessions,
        projects,
        current_project: None,
        active_session: None,
        collapsed: &CollapsedProjects::default(),
        pinned_collapsed: false,
        language: L::En,
        today: Utc
            .with_ymd_and_hms(2026, 10, 31, 12, 0, 0)
            .unwrap()
            .date_naive(),
        now: Utc.with_ymd_and_hms(2026, 10, 31, 12, 0, 0).unwrap(),
    })
}

#[test]
fn sessions_group_by_project_in_recency_order() {
    let sessions = [
        session("old", "p1", 90),
        session("newest", "p1", 1),
        session("other", "p2", 30),
    ];
    let projects = [project("p1", "One"), project("p2", "Two")];

    let built = build(&sessions, &projects);

    assert_eq!(built.len(), 2, "one block per project");
    // Groups follow first-seen order in the recency-sorted stream: p1 has the
    // newest row, so its block leads.
    assert_eq!(built[0].id().as_ref(), "sessions-project-p1");
    assert_eq!(built[1].id().as_ref(), "sessions-project-p2");
    let p1_rows: Vec<&str> = built[0]
        .nav_items()
        .iter()
        .map(|item| item.id().as_ref())
        .collect();
    assert_eq!(p1_rows, ["newest", "old"], "newest activity first");
    assert_eq!(built[0].meta_text().map(|m| m.as_ref()), Some("2"));
}

#[test]
fn a_pinned_session_leaves_its_project_block() {
    let mut pinned = session("pinned", "p1", 5);
    pinned.pinned_at = Some(at_minutes_ago(5));
    let sessions = [session("normal", "p1", 10), pinned];
    let projects = [project("p1", "One")];

    let built = build(&sessions, &projects);

    assert_eq!(built.len(), 2, "the pinned block plus the project block");
    assert_eq!(built[0].id().as_ref(), "sessions-pinned");
    assert_eq!(built[0].item_count(), 1);
    assert_eq!(built[1].id().as_ref(), "sessions-project-p1");
    assert_eq!(
        built[1].item_count(),
        1,
        "the pinned row must not be drawn twice"
    );
    let pinned_id = built[0].nav_items()[0].id().clone();
    assert_eq!(pinned_id.as_ref(), "pinned");
    assert!(
        !built[0].has_project_actions(),
        "a pinned set spans projects, so it offers no project action"
    );
}

#[test]
fn a_locked_row_is_disabled_but_keeps_its_menu() {
    let mut locked = session("locked", "p1", 5);
    locked.locked = true;
    let sessions = [locked];
    let projects = [project("p1", "One")];

    let built = build(&sessions, &projects);
    let row = &built[0].nav_items()[0];

    assert!(row.is_disabled(), "it cannot be resumed in this process");
    let actions: Vec<_> = row
        .actions()
        .iter()
        .map(|(label, _)| label.as_ref())
        .collect();
    assert_eq!(
        actions,
        ["Rename", "Fork", "Pin", "Archive"],
        "every action that writes the store stays available"
    );
}

#[test]
fn a_long_project_is_capped_but_keeps_all_its_rows() {
    let sessions: Vec<SessionSummaryView> = (0..12)
        .map(|i| session(&format!("s{i}"), "p1", i))
        .collect();
    let projects = [project("p1", "One")];

    let built = build(&sessions, &projects);

    assert_eq!(built[0].item_count(), 12, "no row is dropped");
    assert_eq!(
        built[0].row_cap().map(|cap| cap.row_count()),
        Some(SECTION_ROW_CAP),
        "the block scrolls inside itself instead of pushing its neighbours off"
    );
}

#[test]
fn an_empty_store_still_offers_one_heading() {
    let built = build(&[], &[]);

    assert_eq!(built.len(), 1, "an empty rail keeps its Sessions heading");
    assert_eq!(built[0].id().as_ref(), "sessions");
    assert_eq!(built[0].item_count(), 0);
}

#[test]
fn a_collapsed_project_keeps_that_state_on_its_block() {
    let sessions = [session("a", "p1", 5), session("b", "p2", 6)];
    let projects = [project("p1", "One"), project("p2", "Two")];
    let mut collapsed = CollapsedProjects::default();
    collapsed.insert(ProjectId("p2".into()));

    let built = sections(&RailLists {
        sessions: &sessions,
        projects: &projects,
        current_project: None,
        active_session: None,
        collapsed: &collapsed,
        pinned_collapsed: false,
        language: L::En,
        today: Utc
            .with_ymd_and_hms(2026, 10, 31, 12, 0, 0)
            .unwrap()
            .date_naive(),
        now: Utc.with_ymd_and_hms(2026, 10, 31, 12, 0, 0).unwrap(),
    });

    assert!(!built[0].is_collapsed(), "p1 is untouched");
    assert!(built[1].is_collapsed(), "p2 is the one the reader folded");
}

#[test]
fn a_session_whose_project_is_not_registered_still_gets_a_block() {
    // The startup frame: the session list has arrived, the project list has
    // not. The block must still appear, named from the session's directory.
    let sessions = [session("orphan", "p9", 1)];

    let built = build(&sessions, &[]);

    assert_eq!(built.len(), 1);
    assert_eq!(
        built[0].label().as_ref(),
        "p9",
        "the block falls back to the session's directory name"
    );
}

#[test]
fn the_project_action_pair_is_present_on_project_blocks_only() {
    let sessions = [session("a", "p1", 1)];
    let projects = [project("p1", "One")];

    let built = build(&sessions, &projects);

    assert!(built[0].has_project_actions());
    assert_eq!(
        built[0].leading_text().map(|l| l.as_ref()),
        Some("O"),
        "the avatar takes its initials from the block's display label (`One`), \
         not from the project id"
    );
}

// ---- section ids ---------------------------------------------------------

/// The id the rail writes and the id the shell parses are one encoding.
///
/// They used to be two: the rail formatted `sessions-project-{id}` and the
/// shell stripped that prefix back off. A change to either half would have
/// silently stopped matching, and the failure mode is quiet — collapsing a
/// project would simply do nothing.
#[test]
fn section_ids_round_trip_through_the_parser() {
    for raw in ["p1", "project-a", "with-dash", "with space", "ünïcode"] {
        let project = ProjectId(raw.into());
        let id = super::project_section_id(&project);
        assert_eq!(id, format!("sessions-project-{raw}"));
        assert_eq!(
            super::project_of_section(&id),
            Some(project),
            "the parser must recover exactly the project the writer encoded"
        );
    }
}

/// The shell must not parse section ids itself.
///
/// This is the half of the contract that regresses quietly: the rail keeps
/// writing `sessions-project-{id}`, the shell keeps a stale `strip_prefix`
/// literal, and collapsing a project silently stops working. The parser lives
/// next to the writer for exactly that reason.
#[test]
fn the_shell_does_not_re_parse_project_section_ids() {
    let root = include_str!("../root.rs");
    for stale in [
        "strip_prefix(\"sessions-project-\")",
        "== \"sessions-pinned\"",
    ] {
        assert!(
            !root.contains(stale),
            "root.rs re-parses the rail's section id ({stale}); call \
             session_rail::project_of_section / PINNED_SECTION_ID instead"
        );
    }
    assert!(root.contains("session_rail::project_of_section("));
}

#[test]
fn the_pinned_block_is_not_a_project_section() {
    assert_eq!(
        super::project_of_section(super::PINNED_SECTION_ID),
        None,
        "the pinned block spans projects, so it belongs to none"
    );
    assert_eq!(super::project_of_section("sessions"), None);
    assert_eq!(super::project_of_section(""), None);
}

#[test]
fn the_section_prefix_has_no_double_separator() {
    // The writer appends the raw id, and ids are ours, not user text: a budget
    // guard so a future `sessions-project--{id}` typo fails here instead of
    // producing ids nothing can parse.
    assert_eq!(
        super::project_section_id(&ProjectId("x".into())),
        "sessions-project-x"
    );
    assert!(!super::PROJECT_SECTION_PREFIX.ends_with("--"));
}

// ---- short session ids ---------------------------------------------------

/// One derivation, three surfaces.
///
/// The title bar, the transcript run meta and the session manager each sliced
/// the id themselves. Two upper-cased the result and one did not, so the same
/// session read `session 8f2a` in one place and `8F2A` in another. Casing is a
/// deliberate difference (a sentence vs a mono badge); the segment is not.
#[test]
fn the_short_id_is_the_last_dash_segment() {
    assert_eq!(super::short_session_id("session-8f2a"), "8f2a");
    assert_eq!(super::short_session_id("8f2a"), "8f2a");
    // Longer tails are cut to four, which is what the badge has room for.
    assert_eq!(super::short_session_id("epoch-1234567"), "1234");
    // A session id with no dash is still itself, not empty.
    assert_eq!(super::short_session_id("abcdefgh"), "abcd");
}

#[test]
fn the_badge_is_the_same_segment_upper_cased() {
    assert_eq!(super::short_session_badge("session-8f2a"), "8F2A");
    assert_eq!(
        super::short_session_badge("session-8f2a"),
        super::short_session_id("session-8f2a").to_uppercase(),
        "the badge must differ from the sentence form only in case"
    );
}

/// A four-*byte* slice of a multibyte id panics; four characters does not.
///
/// The three original copies sliced `&short[..4]`, which is a byte slice. Any
/// non-ASCII segment of fewer than four characters would have taken the shell
/// down on the frame that drew it.
#[test]
fn a_multibyte_id_does_not_panic() {
    let id = "session-会话标识";
    assert_eq!(super::short_session_id(id).chars().count(), 4);
    assert_eq!(super::short_session_badge(id), "会话标识");
}

#[test]
fn the_shell_does_not_re_slice_session_ids() {
    let root = include_str!("../root.rs");
    assert!(
        !root.contains("rsplit('-').next()"),
        "root.rs slices session ids itself; call session_rail::short_session_id"
    );
}
