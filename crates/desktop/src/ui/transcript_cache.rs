//! Per-Session caches behind the Transcript Surface.
//!
//! A transcript row is an entity, and its identity has to survive a session
//! switch: returning to a Session must reuse the row views and assistant
//! selection surfaces instead of rebuilding them, or the reader loses scroll
//! position, selection, and hover. The reverse is also true — a row that is no
//! longer in the transcript must leave the cache, or a stale entity keeps
//! repainting from an obsolete snapshot.
//!
//! Those rules used to be five fields on `DesktopRoot`, each retained by its
//! own ad-hoc loop in the shell. The data itself is independent of GPUI: which
//! rows are live, which Session is most recent, which rows are dirty, and
//! which thinking cards the reader expanded are plain values. This module owns
//! that data and its invariants; the shell keeps the GPUI entity creation and
//! notification that require a `Context<DesktopRoot>`.
//!
//! The cache is bounded per Session and across Sessions:
//!
//! - rows, selections, and expanded thinking are dropped once their row
//!   leaves the transcript;
//! - the three maps are dropped together when a Session falls out of the
//!   [`TRANSCRIPT_SESSION_CACHE`] most recently seen;
//! - a dirty row is re-read on the next frame even when its `Arc` is unchanged.

use std::collections::{HashMap, HashSet, VecDeque};

use gpui::Entity;
use tact_catalog::CatalogLocale;
use tact_desktop_core::{Appearance, RowId, SessionId, TranscriptView};

use crate::root::{AssistantSelection, TranscriptRowView};

/// Sessions whose row entities stay cached.
///
/// A Session switch is a repaint, not a reload: the rows come back with their
/// scroll position and selection. Six covers the recent sessions a reader
/// alternates between without pinning every Session ever opened.
pub(crate) const TRANSCRIPT_SESSION_CACHE: usize = 6;

/// The transcript's per-Session caches.
#[derive(Default)]
pub(crate) struct TranscriptCache {
    rows: HashMap<(SessionId, RowId), Entity<TranscriptRowView>>,
    selections: HashMap<(String, SessionId, RowId), AssistantSelection>,
    pending_updates: HashSet<RowId>,
    expanded_thinking: HashSet<(SessionId, RowId)>,
    /// Most recently seen first. Its length drives eviction.
    session_order: VecDeque<SessionId>,
}

impl TranscriptCache {
    /// Record that `session_id` is being shown and evict the oldest Sessions.
    ///
    /// Returns the evicted ids so a caller that keys extra per-Session state
    /// outside this cache can drop it in the same step.
    pub(crate) fn touch_session(&mut self, session_id: &SessionId) -> Vec<SessionId> {
        self.session_order.retain(|cached| cached != session_id);
        self.session_order.push_front(session_id.clone());
        let mut evicted = Vec::new();
        while self.session_order.len() > TRANSCRIPT_SESSION_CACHE {
            let Some(oldest) = self.session_order.pop_back() else {
                break;
            };
            self.drop_session(&oldest);
            evicted.push(oldest);
        }
        evicted
    }

    fn drop_session(&mut self, session_id: &SessionId) {
        self.rows
            .retain(|(cached_session, _), _| cached_session != session_id);
        self.selections
            .retain(|(_, cached_session, _), _| cached_session != session_id);
        self.expanded_thinking
            .retain(|(cached_session, _)| cached_session != session_id);
    }

    /// Drop the cached rows of one Session that are no longer in its transcript.
    pub(crate) fn retain_live_rows(&mut self, session_id: &SessionId, live: &HashSet<RowId>) {
        self.rows.retain(|(cached_session, row_id), _| {
            cached_session != session_id || live.contains(row_id)
        });
    }

    /// Drop the cached assistant selections of one Session that are no longer
    /// in its transcript.
    ///
    /// Selections are keyed by scope as well as Session: `main` is the only
    /// scope today, but the key already carries the distinction.
    pub(crate) fn retain_live_selections(
        &mut self,
        scope: &str,
        session_id: &SessionId,
        live: &HashSet<RowId>,
    ) {
        self.selections
            .retain(|(cached_scope, cached_session, row_id), _| {
                cached_session != session_id || cached_scope != scope || live.contains(row_id)
            });
    }

    pub(crate) fn row(
        &self,
        session_id: &SessionId,
        row_id: RowId,
    ) -> Option<&Entity<TranscriptRowView>> {
        self.rows.get(&(session_id.clone(), row_id))
    }

    pub(crate) fn insert_row(
        &mut self,
        session_id: &SessionId,
        row_id: RowId,
        view: Entity<TranscriptRowView>,
    ) {
        self.rows.insert((session_id.clone(), row_id), view);
    }

    pub(crate) fn clear_rows(&mut self) {
        self.rows.clear();
    }

    pub(crate) fn selection(
        &self,
        scope: &str,
        session_id: &SessionId,
        row_id: RowId,
    ) -> Option<&AssistantSelection> {
        self.selections
            .get(&(scope.to_string(), session_id.clone(), row_id))
    }

    pub(crate) fn insert_selection(
        &mut self,
        scope: &str,
        session_id: &SessionId,
        row_id: RowId,
        selection: AssistantSelection,
    ) {
        self.selections
            .insert((scope.to_string(), session_id.clone(), row_id), selection);
    }

    /// Record that the cached surface was re-configured for this language and
    /// appearance.
    pub(crate) fn set_selection_style(
        &mut self,
        scope: &str,
        session_id: &SessionId,
        row_id: RowId,
        language: CatalogLocale,
        appearance: Appearance,
    ) {
        if let Some(entry) =
            self.selections
                .get_mut(&(scope.to_string(), session_id.clone(), row_id))
        {
            entry.language = language;
            entry.appearance = appearance;
        }
    }

    pub(crate) fn mark_dirty(&mut self, row_id: RowId) {
        self.pending_updates.insert(row_id);
    }

    pub(crate) fn mark_dirty_rows(&mut self, rows: impl IntoIterator<Item = RowId>) {
        self.pending_updates.extend(rows);
    }

    pub(crate) fn mark_all_dirty(&mut self, transcript: &TranscriptView) {
        self.mark_dirty_rows(transcript.iter().map(|row| row.id));
    }

    pub(crate) fn is_dirty(&self, row_id: RowId) -> bool {
        self.pending_updates.contains(&row_id)
    }

    pub(crate) fn clear_dirty(&mut self) {
        self.pending_updates.clear();
    }

    pub(crate) fn is_thinking_expanded(&self, session_id: &SessionId, row_id: RowId) -> bool {
        self.expanded_thinking
            .contains(&(session_id.clone(), row_id))
    }

    /// Set one thinking card's expansion; returns whether it changed.
    pub(crate) fn set_thinking_expanded(
        &mut self,
        session_id: &SessionId,
        row_id: RowId,
        expanded: bool,
    ) -> bool {
        let key = (session_id.clone(), row_id);
        if expanded {
            self.expanded_thinking.insert(key)
        } else {
            self.expanded_thinking.remove(&key)
        }
    }

    /// Drop every cached entity and Session, for a full snapshot replacement.
    pub(crate) fn clear(&mut self) {
        self.rows.clear();
        self.selections.clear();
        self.pending_updates.clear();
        self.expanded_thinking.clear();
        self.session_order.clear();
    }

    /// Test-only read handles. The shell itself never inspects these maps;
    /// the tests need them to assert that a Session switch reuses entities.
    #[cfg(test)]
    pub(crate) fn cached_sessions(&self) -> Vec<SessionId> {
        self.session_order.iter().cloned().collect()
    }

    #[cfg(test)]
    pub(crate) fn rows_ref(&self) -> &HashMap<(SessionId, RowId), Entity<TranscriptRowView>> {
        &self.rows
    }

    #[cfg(test)]
    pub(crate) fn selections_ref(
        &self,
    ) -> &HashMap<(String, SessionId, RowId), AssistantSelection> {
        &self.selections
    }

    #[cfg(test)]
    pub(crate) fn expanded_thinking_ref(&self) -> &HashSet<(SessionId, RowId)> {
        &self.expanded_thinking
    }

    #[cfg(test)]
    pub(crate) fn session_order_ref(&self) -> &VecDeque<SessionId> {
        &self.session_order
    }
}

/// The style of one assistant answer's selectable prose.
///
/// Kept beside the cache because it is part of what a cached selection holds:
/// a language or appearance change must re-configure the surface without
/// discarding it.
pub(crate) fn assistant_text_style(appearance: Appearance) -> gpui_component::text::TextViewStyle {
    gpui_component::text::TextViewStyle {
        paragraph_gap: gpui::rems(0.56),
        heading_font_size: Some(std::sync::Arc::new(|level, _base| match level {
            1 => gpui::px(21.),
            2 => gpui::px(18.),
            3 => gpui::px(16.),
            _ => gpui::px(13.),
        })),
        is_dark: appearance == Appearance::Dark,
        ..Default::default()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn session(id: &str) -> SessionId {
        SessionId(id.into())
    }

    #[test]
    fn touching_a_session_moves_it_to_the_front_without_duplicating_it() {
        let mut cache = TranscriptCache::default();
        cache.touch_session(&session("a"));
        cache.touch_session(&session("b"));
        cache.touch_session(&session("a"));

        assert_eq!(
            cache.cached_sessions(),
            vec![session("a"), session("b")],
            "a touched Session must not appear twice"
        );
    }

    #[test]
    fn the_oldest_session_is_evicted_once_the_cache_is_full() {
        let mut cache = TranscriptCache::default();
        for index in 0..TRANSCRIPT_SESSION_CACHE {
            cache.touch_session(&session(&format!("s{index}")));
        }
        let evicted = cache.touch_session(&session("newest"));

        assert_eq!(evicted, vec![session("s0")]);
        assert_eq!(
            cache.cached_sessions().len(),
            TRANSCRIPT_SESSION_CACHE,
            "the cache stays bounded"
        );
    }

    #[test]
    fn a_dirty_row_is_drained_once() {
        let mut cache = TranscriptCache::default();
        cache.mark_dirty(RowId::new(7));
        assert!(cache.is_dirty(RowId::new(7)));
        cache.clear_dirty();
        assert!(
            !cache.is_dirty(RowId::new(7)),
            "a second frame must not re-update the same row for one commit"
        );
    }

    #[test]
    fn thinking_expansion_toggles_per_session_and_row() {
        let mut cache = TranscriptCache::default();
        let a = session("a");
        let b = session("b");
        assert!(cache.set_thinking_expanded(&a, RowId::new(1), true));
        assert!(!cache.set_thinking_expanded(&a, RowId::new(1), true));
        assert!(cache.is_thinking_expanded(&a, RowId::new(1)));
        assert!(
            !cache.is_thinking_expanded(&b, RowId::new(1)),
            "the same row id in another Session is another card"
        );
        assert!(cache.set_thinking_expanded(&a, RowId::new(1), false));
        assert!(!cache.is_thinking_expanded(&a, RowId::new(1)));
    }

    #[test]
    fn clearing_forgets_every_session() {
        let mut cache = TranscriptCache::default();
        cache.touch_session(&session("a"));
        cache.mark_dirty(RowId::new(3));
        cache.set_thinking_expanded(&session("a"), RowId::new(3), true);
        cache.clear();

        assert!(cache.cached_sessions().is_empty());
        assert!(!cache.is_dirty(RowId::new(3)));
        assert!(!cache.is_thinking_expanded(&session("a"), RowId::new(3)));
    }
}
