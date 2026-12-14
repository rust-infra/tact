//! `tact-ui resume`: choose a persisted session, then open it in the TUI.
//!
//! Resolution lives here so the picker, `--last`, and an explicit id all end
//! at one host path. `--headless PROMPT` runs a single non-interactive turn on
//! the chosen session instead of opening the TUI (used by the eval CLI runner).

use std::sync::Arc;

use tact::{
    config::CliArgs,
    consts::TactPath,
    store::{DynSessionStore, SessionSummary},
};
use tact_host::{SessionLockRegistry, SessionSelection, validate_session_id};

use crate::{headless::run_headless_selected, interactive::run_interactive_selected};

/// What the user asked to resume, after checking the store.
#[derive(Debug, Clone)]
pub(crate) enum ResumePlan {
    /// Open this concrete session id.
    Session(String),
    /// Ask the user to pick from these sessions.
    Pick(Vec<SessionSummary>),
}

/// Resolve the resume request against the current project's session store.
///
/// An explicit id must already exist: a typo should fail rather than silently
/// create an empty session. `--last` likewise requires history instead of
/// falling back to a new UUID, because the user asked to continue one.
pub(crate) async fn plan_resume(
    session_id: Option<String>,
    last: bool,
    root_dir: &str,
    session_store: &DynSessionStore,
) -> anyhow::Result<ResumePlan> {
    if let Some(id) = session_id {
        let id = validate_session_id(&id)?;
        if !session_store.session_exists(&id).await? {
            anyhow::bail!("session not found: {id}");
        }
        return Ok(ResumePlan::Session(id));
    }

    let sessions = tact_host::sessions::list_sessions(session_store, root_dir).await?;
    if sessions.is_empty() {
        anyhow::bail!("no sessions to resume in {root_dir}");
    }
    if last {
        return Ok(ResumePlan::Session(sessions[0].id.clone()));
    }
    Ok(ResumePlan::Pick(sessions))
}

pub async fn run_resume(
    args: CliArgs,
    session_id: Option<String>,
    last: bool,
    headless: Option<String>,
    tact_path: TactPath,
    session_store: DynSessionStore,
    lock_registry: Arc<SessionLockRegistry>,
) -> anyhow::Result<()> {
    let root_dir = tact_path.workdir().display().to_string();
    let plan = plan_resume(session_id, last, &root_dir, &session_store).await?;
    let selected_id = match plan {
        ResumePlan::Session(id) => id,
        ResumePlan::Pick(_) if headless.is_some() => {
            anyhow::bail!(
                "`resume --headless` needs an explicit SESSION_ID or --last; the picker is interactive"
            );
        }
        ResumePlan::Pick(sessions) => match tui::pick_session(sessions).await? {
            Some(id) => id,
            None => return Ok(()),
        },
    };
    let selection = SessionSelection::Resume(selected_id);
    if let Some(prompt) = headless {
        return run_headless_selected(
            args,
            selection,
            prompt,
            tact_path,
            session_store,
            lock_registry,
        )
        .await;
    }
    run_interactive_selected(args, selection, tact_path, session_store, lock_registry).await
}

#[cfg(test)]
mod tests {
    use tact::store::open_sqlite_session_store;

    use super::*;

    async fn test_store() -> (tempfile::TempDir, TactPath, DynSessionStore) {
        let tmp = tempfile::tempdir().expect("tempdir");
        let tact_path = TactPath::new(tmp.path());
        std::fs::create_dir_all(tact_path.tact_dir()).expect("tact dir");
        let store = open_sqlite_session_store(&tact_path.session_db_path())
            .await
            .expect("store");
        (tmp, tact_path, store)
    }

    fn root(tact_path: &TactPath) -> String {
        tact_path.workdir().display().to_string()
    }

    #[tokio::test]
    async fn explicit_id_must_exist() {
        let (_tmp, tact_path, store) = test_store().await;
        let root_dir = root(&tact_path);
        store
            .ensure_session_row("known-session", &root_dir, "")
            .await
            .unwrap();

        assert!(matches!(
            plan_resume(Some("known-session".into()), false, &root_dir, &store)
                .await
                .unwrap(),
            ResumePlan::Session(id) if id == "known-session"
        ));

        let missing = plan_resume(Some("missing".into()), false, &root_dir, &store)
            .await
            .unwrap_err();
        assert!(
            missing.to_string().contains("session not found"),
            "unexpected error: {missing:#}"
        );

        let invalid = plan_resume(Some("bad\nid".into()), false, &root_dir, &store)
            .await
            .unwrap_err();
        assert!(
            invalid.to_string().contains("invalid session id"),
            "unexpected error: {invalid:#}"
        );
    }

    #[tokio::test]
    async fn picker_lists_active_sessions_and_last_skips_archived() {
        let (_tmp, tact_path, store) = test_store().await;
        let root_dir = root(&tact_path);
        for id in ["old-archived", "older-active", "newer-active"] {
            store.ensure_session_row(id, &root_dir, "").await.unwrap();
        }
        store
            .set_session_archived("old-archived", true)
            .await
            .unwrap();

        let ResumePlan::Pick(sessions) = plan_resume(None, false, &root_dir, &store).await.unwrap()
        else {
            panic!("bare resume must open the picker");
        };
        let mut ids: Vec<&str> = sessions.iter().map(|session| session.id.as_str()).collect();
        ids.sort();
        assert_eq!(ids, vec!["newer-active", "older-active"]);

        let ResumePlan::Session(last) = plan_resume(None, true, &root_dir, &store).await.unwrap()
        else {
            panic!("--last must resolve a concrete session");
        };
        assert!(
            last == "newer-active" || last == "older-active",
            "unexpected active session: {last}"
        );
        assert_ne!(last, "old-archived");
    }

    #[tokio::test]
    async fn no_history_is_an_error_for_last_and_picker() {
        let (_tmp, tact_path, store) = test_store().await;
        let root_dir = root(&tact_path);
        store
            .ensure_session_row("archived-only", &root_dir, "")
            .await
            .unwrap();
        store
            .set_session_archived("archived-only", true)
            .await
            .unwrap();

        for last in [false, true] {
            let error = plan_resume(None, last, &root_dir, &store)
                .await
                .unwrap_err();
            assert!(
                error.to_string().contains("no sessions to resume"),
                "unexpected error: {error:#}"
            );
        }
    }
}
