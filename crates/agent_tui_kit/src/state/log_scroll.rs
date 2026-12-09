use ratatui::{text::Line, widgets::ScrollbarState};

use crate::theme::ThemeName;

/// Physical-log generation shared by logical and visual layout caches.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LogGeneration {
    pub items: usize,
    pub fold_rev: u64,
}

/// Visual wrapping inputs: source generation, available width, and theme.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct VisualCacheKey {
    pub generation: LogGeneration,
    pub width: u16,
    pub theme: ThemeName,
}

/// Log panel scroll state: manages scroll offset, scrollbar, panel height,
/// visible-index caches, and visual line mapping.
pub struct LogScroll {
    /// Authoritative scroll position: the first visible *visual* line.
    ///
    /// Unlike the logical `offset`, this can point anywhere inside a cell
    /// taller than the viewport (e.g. a long Markdown table), so the middle
    /// of such cells stays reachable. `usize::MAX` is the pre-render
    /// "pin to bottom" sentinel; render clamps it to `total - height`.
    pub visual_top: usize,
    /// Following the tail: new rows keep the viewport pinned to the bottom.
    ///
    /// **Explicit, not derived.** `visual_top == usize::MAX` is only the
    /// pre-render spelling of this state — the render pass writes the clamped
    /// value back, so after the first frame the sentinel is gone and the flag
    /// is the only reliable record. Deriving it from the visual caches instead
    /// fails exactly when it matters: those caches are versioned on
    /// `items.len()`, so they are stale the moment a row is appended.
    ///
    /// Cleared by any scroll away from the bottom; set by
    /// [`App::scroll_log_to_bottom`](crate::widgets::state::App::scroll_log_to_bottom)
    /// and by scrolling down to the end.
    pub follow: bool,
    /// Rows arrived while `follow` was false — the "new activity" badge.
    ///
    /// Cleared whenever the viewport returns to the bottom.
    pub unseen: bool,
    /// Derived logical offset mirror (row containing `visual_top`), kept in
    /// sync by render and scroll handlers for read-only consumers such as
    /// mouse hit-testing, the code-card popup, and tests.
    pub offset: u16,
    /// Scrollbar state.
    pub state: ScrollbarState,
    /// Panel height.
    pub height: u16,
    /// Rows reserved above the first log row inside the panel's top border.
    ///
    /// Currently 0 or 1: the host pins the current turn's prompt there once it
    /// scrolls out of view. `height` is already net of this, so the scrollable
    /// viewport and the drawn rows agree; the pointer path adds it back when
    /// mapping a row back to the log.
    pub pinned_top_inset: u16,
    /// Last-known panel content width (set on render; used at table-build time
    /// so streamed tables are laid out to fit before the panel wraps them).
    pub width: u16,
    /// Cached visual lines (wrap_line results, excluding selection styles).
    visual_cache: Vec<Line<'static>>,
    /// Cached logical→visual mapping (visual_cache start indices).
    visual_start_cache: Vec<usize>,
    /// Generation key for the visual→logical row mapping.
    visible_indices_key: Option<LogGeneration>,
    /// Key for the wrapped visual cache.
    visual_cache_key: Option<VisualCacheKey>,
    /// Derived projection for the frame being rendered. It is captured once by
    /// the host and shared by cache preparation and the pure renderer.
    projection: crate::render::projection::LogProjection,
    /// Visible index cache: logical line → physical msg index.
    visible_indices: Vec<usize>,
    /// physical → logical reverse mapping cache (uses Option for invisible lines).
    phys_to_logical_cache: Vec<Option<usize>>,
}

impl LogScroll {
    pub fn projection(&self) -> &crate::render::projection::LogProjection {
        &self.projection
    }

    pub fn set_projection(&mut self, projection: crate::render::projection::LogProjection) {
        self.projection = projection;
    }

    pub fn visible_indices(&self) -> &[usize] {
        &self.visible_indices
    }

    pub fn visible_index(&self, logical: usize) -> Option<usize> {
        self.visible_indices.get(logical).copied()
    }

    pub fn visible_len(&self) -> usize {
        self.visible_indices.len()
    }

    pub fn logical_index_for_phys(&self, phys: usize) -> Option<usize> {
        self.phys_to_logical_cache.get(phys).copied().flatten()
    }

    pub fn rebuild_visible_indices(
        &mut self,
        generation: LogGeneration,
        physical_len: usize,
        mut hidden: impl FnMut(usize) -> bool,
    ) -> bool {
        if self.indices_cache_matches(generation) {
            return false;
        }
        self.visible_indices.clear();
        self.phys_to_logical_cache.clear();
        self.phys_to_logical_cache.resize(physical_len, None);
        for phys in 0..physical_len {
            if hidden(phys) {
                continue;
            }
            let logical = self.visible_indices.len();
            self.visible_indices.push(phys);
            self.phys_to_logical_cache[phys] = Some(logical);
        }
        self.mark_indices_cache(generation);
        true
    }

    pub fn visual_lines(&self) -> &[Line<'static>] {
        &self.visual_cache
    }

    pub fn visual_starts(&self) -> &[usize] {
        &self.visual_start_cache
    }

    pub fn visual_start_at(&self, logical: usize) -> Option<usize> {
        self.visual_start_cache.get(logical).copied()
    }

    pub fn set_visual_layout(
        &mut self,
        key: VisualCacheKey,
        lines: Vec<Line<'static>>,
        starts: Vec<usize>,
    ) {
        self.visual_cache = lines;
        self.visual_start_cache = starts;
        self.mark_visual_cache(key);
    }

    /// Seed or replace the visual prefix map. Used by host-side viewport
    /// restoration and geometry-focused tests.
    pub fn set_visual_starts(&mut self, starts: Vec<usize>) {
        self.visual_start_cache = starts;
    }

    pub fn indices_cache_matches(&self, generation: LogGeneration) -> bool {
        self.visible_indices_key == Some(generation)
    }

    pub fn mark_indices_cache(&mut self, generation: LogGeneration) {
        self.visible_indices_key = Some(generation);
    }

    pub fn visual_cache_matches(&self, key: VisualCacheKey) -> bool {
        self.visual_cache_key == Some(key)
    }

    pub fn mark_visual_cache(&mut self, key: VisualCacheKey) {
        self.visual_cache_key = Some(key);
    }

    pub fn invalidate_visual_cache(&mut self) {
        self.visual_cache_key = None;
    }

    pub fn visual_cache_key(&self) -> Option<VisualCacheKey> {
        self.visual_cache_key
    }

    pub fn new() -> Self {
        Self {
            visual_top: 0,
            pinned_top_inset: 0,
            follow: true,
            unseen: false,
            offset: 0,
            state: ScrollbarState::new(0),
            height: 10,
            width: 80,
            projection: crate::render::projection::LogProjection::default(),
            visible_indices: Vec::new(),
            visual_cache: Vec::new(),
            visual_start_cache: Vec::new(),
            visible_indices_key: None,
            visual_cache_key: None,
            phys_to_logical_cache: Vec::new(),
        }
    }
}

impl Default for LogScroll {
    fn default() -> Self {
        Self::new()
    }
}
