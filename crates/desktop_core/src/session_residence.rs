//! Where a Session lives when it is not the one in the window.
//!
//! A Session owns two kinds of state that have different lifetimes:
//!
//! - [`LiveSession`] is the run's connection to the Host: the backend, the
//!   event that woke the actor, whether the event channel has closed, the
//!   prompts queued for the next turn, and the failure that prevented a
//!   restore.
//! - [`SessionUiState`] is everything the shell projects: transcript,
//!   composer, inspector, tasks, goals, and the per-session failure banner.
//!
//! A switch used to move those five [`LiveSession`] fields one at a time,
//! first out of the visible Session and then into the parked one. When the
//! parked Session's events were drained, the same five fields were swapped
//! through the visible fields and back, so "which Session is this field for?"
//! was answered by position in the function rather than by a value.
//!
//! [`ResidentSession`] makes that pairing explicit and movable. The actor
//! keeps one visible `ResidentSession`; the residence keeps every parked one.
//! Draining a parked Session is a single exchange of residents, and the
//! `parked_drain` flag still suppresses commits while the window belongs to
//! the visible Session.

use std::{collections::HashMap, time::Instant};

use tact_host::HostEvent;

use crate::{
    FailureView, ProjectId, SessionPhase, Submission, runtime::HostBackend, state::SessionUiState,
};

/// Sessions kept warm behind the visible one.
///
/// This is a policy constant, not a cache size: a parked Session keeps its
/// Host, lock, and transcript alive, so the cap bounds processes and memory
/// rather than a data structure.
pub(crate) const SESSION_WARM_MAX: usize = 6;

/// The Host and run-side state one Session owns.
#[derive(Default)]
pub(crate) struct LiveSession {
    /// The Host adapter for this Session. It is `None` only while a resident
    /// is being moved, or after the Host has been closed.
    pub(crate) host: Option<Box<dyn HostBackend>>,
    /// The event that woke the actor's select, consumed by the next drain.
    pub(crate) pending_host_event: Option<HostEvent>,
    /// Set once the Host event channel has closed, so the select stops polling
    /// a receiver that can never yield again.
    pub(crate) host_events_closed: bool,
    /// Prompts accepted for this Session that have not reached the Host yet.
    pub(crate) queue: std::collections::VecDeque<Submission>,
    /// A failure that happened while restoring this Session's transcript.
    pub(crate) restore_failure: Option<FailureView>,
}

/// Both halves of one Session, kept together while it is parked or swapped.
#[derive(Default)]
pub(crate) struct ResidentSession {
    pub(crate) live: LiveSession,
    pub(crate) ui: SessionUiState,
}

impl ResidentSession {
    /// Take the visible Session out of the actor's fields.
    ///
    /// After this call the actor's visible slots are empty; the caller either
    /// installs another resident or drops this one into the residence.
    pub(crate) fn take(live: &mut LiveSession, ui: &mut crate::DesktopState) -> Self {
        Self {
            live: std::mem::take(live),
            ui: ui.take_session_ui(),
        }
    }

    /// Put this Session back into the actor's visible slots.
    pub(crate) fn install(self, live: &mut LiveSession, ui: &mut crate::DesktopState) {
        *live = self.live;
        ui.put_session_ui(self.ui);
    }
}

pub(crate) type ParkedKey = (ProjectId, String);

/// A Session whose Host keeps running behind the visible one.
pub(crate) struct ParkedSession {
    pub(crate) project_id: ProjectId,
    pub(crate) resident: ResidentSession,
    pub(crate) parked_at: Instant,
}

impl ParkedSession {
    /// Whether the warm pool may evict this Session.
    ///
    /// A queued prompt, a pending gate, an undrained event, a live run, or a
    /// Session still moving between phases all mean the Host has work that
    /// cannot be reconstructed from the store. Closing it would lose that
    /// work, so only a fully settled Session is idle.
    pub(crate) fn is_idle(&self) -> bool {
        self.resident.live.queue.is_empty()
            && self.resident.ui.reducer.pending_gates().is_empty()
            && self.resident.live.pending_host_event.is_none()
            && !self.resident.ui.runtime.current_phase.is_live()
            && !matches!(
                self.resident.ui.session.phase,
                SessionPhase::Running
                    | SessionPhase::Starting
                    | SessionPhase::Opening
                    | SessionPhase::Switching
            )
    }
}

pub(crate) struct ClosingHost {
    pub(crate) project_id: ProjectId,
    pub(crate) task: tokio::task::JoinHandle<()>,
}

/// The warm pool and the detached closes it has started.
#[derive(Default)]
pub(crate) struct SessionResidence {
    parked: HashMap<ParkedKey, ParkedSession>,
    closing: Vec<ClosingHost>,
}

impl SessionResidence {
    pub(crate) fn is_empty(&self) -> bool {
        self.parked.is_empty()
    }

    pub(crate) fn contains(&self, key: &ParkedKey) -> bool {
        self.parked.contains_key(key)
    }

    pub(crate) fn take(&mut self, key: &ParkedKey) -> Option<ParkedSession> {
        self.parked.remove(key)
    }

    pub(crate) fn park(&mut self, key: ParkedKey, session: ParkedSession) {
        self.parked.insert(key, session);
    }

    /// Every parked Session, in map order.
    ///
    /// The caller needs owned keys because draining removes each entry for the
    /// duration of the exchange; a borrowed iterator would hold the map.
    pub(crate) fn keys(&self) -> Vec<ParkedKey> {
        self.parked.keys().cloned().collect()
    }

    /// The ids of the parked Sessions, for the prefetch candidate filter.
    pub(crate) fn session_ids(&self) -> std::collections::HashSet<String> {
        self.parked
            .keys()
            .map(|(_, session_id)| session_id.clone())
            .collect()
    }

    /// The oldest idle Session once the pool is over its cap.
    ///
    /// Eviction is deliberately lazy: a parked run can finish while the window
    /// is elsewhere, so the caller asks again after a drain. Returning one
    /// victim per call keeps the close detached and the pool bounded.
    pub(crate) fn idle_overflow(&self) -> Option<ParkedKey> {
        let idle_count = self
            .parked
            .values()
            .filter(|parked| parked.is_idle())
            .count();
        if idle_count <= SESSION_WARM_MAX {
            return None;
        }
        self.parked
            .iter()
            .filter(|(_, parked)| parked.is_idle())
            .min_by_key(|(_, parked)| parked.parked_at)
            .map(|(key, _)| key.clone())
    }

    pub(crate) fn push_closing(&mut self, closing: ClosingHost) {
        self.closing.push(closing);
    }

    pub(crate) fn take_all(&mut self) -> Vec<ParkedSession> {
        std::mem::take(&mut self.parked).into_values().collect()
    }

    pub(crate) fn take_closing(&mut self) -> Vec<ClosingHost> {
        std::mem::take(&mut self.closing)
    }

    pub(crate) fn set_closing(&mut self, closing: Vec<ClosingHost>) {
        self.closing = closing;
    }

    pub(crate) fn keys_in_project(&self, project_id: &ProjectId) -> Vec<ParkedKey> {
        self.parked
            .keys()
            .filter(|(parked_project, _)| parked_project == project_id)
            .cloned()
            .collect()
    }

    pub(crate) fn reap_closing(&mut self) {
        self.closing.retain(|closing| !closing.task.is_finished());
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{DesktopState, RunPhase, SessionView};

    fn ui() -> SessionUiState {
        SessionUiState {
            session: SessionView::default(),
            ..SessionUiState::default()
        }
    }

    fn parked_at(seconds_ago: u64) -> ParkedSession {
        ParkedSession {
            project_id: ProjectId("p".into()),
            resident: ResidentSession {
                live: LiveSession::default(),
                ui: ui(),
            },
            parked_at: Instant::now() - std::time::Duration::from_secs(seconds_ago),
        }
    }

    #[test]
    fn a_queued_prompt_keeps_a_parked_session_out_of_eviction() {
        let mut session = parked_at(10);
        assert!(session.is_idle());
        session.resident.live.queue.push_back(Submission {
            text: "still waiting".into(),
            attachments: Vec::new(),
            model: None,
            permission_mode: None,
        });
        assert!(!session.is_idle(), "a queued prompt must keep the Host");
    }

    #[test]
    fn an_undrained_event_keeps_a_parked_session_out_of_eviction() {
        let mut session = parked_at(10);
        session.resident.live.pending_host_event = Some(HostEvent::Ready);
        assert!(
            !session.is_idle(),
            "an event that has not reached the transcript must keep the Host"
        );
    }

    #[test]
    fn a_live_run_keeps_a_parked_session_out_of_eviction() {
        let mut session = parked_at(10);
        session.resident.ui.runtime.current_phase = RunPhase::Thinking;
        assert!(!session.is_idle(), "a running turn must keep the Host");
        session.resident.ui.runtime.current_phase = RunPhase::Idle;
        session.resident.ui.session.phase = SessionPhase::Running;
        assert!(
            !session.is_idle(),
            "a Session phase that can still produce work must keep the Host"
        );
    }

    #[test]
    fn eviction_returns_one_idle_victim_only_after_the_pool_overflows() {
        let mut residence = SessionResidence::default();
        for (index, age) in (0..SESSION_WARM_MAX).enumerate() {
            residence.park(
                (ProjectId(format!("p{index}")), format!("s{index}")),
                parked_at(age as u64),
            );
        }
        assert_eq!(residence.idle_overflow(), None, "at the cap nothing closes");

        residence.park((ProjectId("p-old".into()), "old".into()), parked_at(1_000));
        assert_eq!(
            residence.idle_overflow(),
            Some((ProjectId("p-old".into()), "old".into())),
            "the oldest idle Session is evicted first"
        );

        let mut running = parked_at(2_000);
        running.resident.ui.runtime.current_phase = RunPhase::RunningTools;
        residence.park((ProjectId("p-run".into()), "run".into()), running);
        assert_eq!(
            residence.idle_overflow(),
            Some((ProjectId("p-old".into()), "old".into())),
            "a live Session is never the victim, even when it is older"
        );
    }

    #[test]
    fn a_resident_round_trips_the_live_and_ui_halves() {
        let mut live = LiveSession {
            queue: std::collections::VecDeque::from([Submission {
                text: "queued".into(),
                attachments: Vec::new(),
                model: None,
                permission_mode: None,
            }]),
            restore_failure: Some(FailureView {
                kind: crate::FailureKind::Store,
                message: "restore failed".into(),
                retryable: true,
                retry_label: None,
            }),
            ..LiveSession::default()
        };
        let mut state = DesktopState::new(
            &crate::DesktopConfig::load(tempfile::tempdir().unwrap().path().join("app-data"))
                .unwrap(),
        );
        state.session.phase = SessionPhase::Running;
        state.runtime.current_phase = RunPhase::Thinking;
        let resident = ResidentSession::take(&mut live, &mut state);

        assert!(live.host.is_none());
        assert!(live.queue.is_empty());
        assert!(live.restore_failure.is_none());
        assert_eq!(state.session.phase, SessionPhase::Empty);
        assert_eq!(state.runtime.current_phase, RunPhase::Idle);

        resident.install(&mut live, &mut state);
        assert_eq!(live.queue.len(), 1);
        assert!(live.restore_failure.is_some());
        assert_eq!(state.session.phase, SessionPhase::Running);
        assert_eq!(state.runtime.current_phase, RunPhase::Thinking);
    }
}
