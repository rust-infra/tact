use ratatui::layout::Rect;

use crate::state::StickyTab;

/// A clickable target inside the shared log.
///
/// The log prepare phase publishes one range per target; the pointer path
/// dispatches on this value instead of scanning each card collection.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LogTarget {
    Thinking {
        block_id: String,
        phys_idx: usize,
    },
    Tool {
        index: usize,
        phys_idx: usize,
        logical_start: usize,
    },
    Code {
        index: usize,
        block_id: String,
    },
    Mermaid {
        index: usize,
        block_id: String,
    },
}

/// Logical-row ranges for every clickable log card.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct LogHitMap {
    ranges: Vec<(std::ops::Range<usize>, LogTarget)>,
}

impl LogHitMap {
    pub fn clear(&mut self) {
        self.ranges.clear();
    }

    pub fn push(&mut self, range: std::ops::Range<usize>, target: LogTarget) {
        if range.start < range.end {
            self.ranges.push((range, target));
        }
    }

    /// First target whose range contains `line`.
    ///
    /// Insertion order is the hit order: a thinking card owns its rows before a
    /// tool card, then a code card, then a Mermaid block.
    pub fn lookup(&self, line: usize) -> Option<&LogTarget> {
        self.ranges
            .iter()
            .find(|(range, _)| range.contains(&line))
            .map(|(_, target)| target)
    }
}

/// One frame's log-card targets: logical-row ranges plus screen-space controls.
///
/// The renderer replaces this as a unit each frame, so clicks cannot combine a
/// fresh row map with stale open/cancel rectangles from an older layout.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct FrameHitRegistry {
    rows: LogHitMap,
    open_actions: Vec<crate::render::log::OpenAction>,
    cancel_buttons: Vec<crate::render::log::SubagentCancelButton>,
}

impl FrameHitRegistry {
    pub fn replace_frame(
        &mut self,
        rows: LogHitMap,
        open_actions: Vec<crate::render::log::OpenAction>,
        cancel_buttons: Vec<crate::render::log::SubagentCancelButton>,
    ) {
        *self = Self {
            rows,
            open_actions,
            cancel_buttons,
        };
    }

    pub fn row_target(&self, logical_row: usize) -> Option<&LogTarget> {
        self.rows.lookup(logical_row)
    }

    pub fn open_actions(&self) -> &[crate::render::log::OpenAction] {
        &self.open_actions
    }

    pub fn cancel_buttons(&self) -> &[crate::render::log::SubagentCancelButton] {
        &self.cancel_buttons
    }

    pub fn open_action_at(&self, column: u16, row: u16) -> Option<&crate::render::log::OpenAction> {
        self.open_actions
            .iter()
            .find(|action| action.hit_test(column, row))
    }

    pub fn cancel_button_at(
        &self,
        column: u16,
        row: u16,
    ) -> Option<&crate::render::log::SubagentCancelButton> {
        self.cancel_buttons.iter().find(|button| {
            column >= button.rect.x
                && column < button.rect.x.saturating_add(button.rect.width)
                && row >= button.rect.y
                && row < button.rect.y.saturating_add(button.rect.height)
        })
    }
}

/// Source byte range represented by one popup screen cell.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PopupTextHit {
    pub start: usize,
    pub end: usize,
}

impl PopupTextHit {
    pub fn new(start: usize, end: usize) -> Self {
        Self { start, end }
    }

    pub fn empty(offset: usize) -> Self {
        Self::new(offset, offset)
    }
}

/// Hit-test data for one visible row in the tool popup body.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PopupHitRow {
    pub screen_y: u16,
    pub text_x: u16,
    pub line_start: usize,
    pub line_end: usize,
    pub cells: Vec<PopupTextHit>,
}

impl PopupHitRow {
    pub fn hit(&self, screen_x: u16) -> PopupTextHit {
        if screen_x < self.text_x {
            return PopupTextHit::empty(self.line_start);
        }
        self.cells
            .get(usize::from(screen_x - self.text_x))
            .copied()
            .unwrap_or_else(|| PopupTextHit::empty(self.line_end))
    }
}

/// A position within a specific physical log message.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TextPosition {
    pub phys_idx: usize,
    pub byte_offset: usize,
}

impl TextPosition {
    pub fn new(phys_idx: usize, byte_offset: usize) -> Self {
        Self {
            phys_idx,
            byte_offset,
        }
    }
}

/// A character-level selection in the Log panel.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LogSelection {
    pub start: TextPosition,
    pub end: TextPosition,
}

impl LogSelection {
    pub fn new(start: TextPosition, end: TextPosition) -> Self {
        Self { start, end }
    }

    /// Select an entire physical message (`[0, len)`).
    pub fn full_message(phys_idx: usize, len: usize) -> Self {
        Self::new(
            TextPosition::new(phys_idx, 0),
            TextPosition::new(phys_idx, len),
        )
    }

    /// Select a byte span within a single physical message.
    pub fn span(phys_idx: usize, start: usize, end: usize) -> Self {
        Self::new(
            TextPosition::new(phys_idx, start),
            TextPosition::new(phys_idx, end),
        )
    }

    /// Normalize so that start <= end (by physical index, then byte offset).
    pub fn normalized(&self) -> (TextPosition, TextPosition) {
        if self.start.phys_idx < self.end.phys_idx
            || (self.start.phys_idx == self.end.phys_idx
                && self.start.byte_offset <= self.end.byte_offset)
        {
            (self.start, self.end)
        } else {
            (self.end, self.start)
        }
    }

    /// Byte range of this selection within one physical message, if any.
    pub fn byte_range_for(&self, phys: usize, msg_len: usize) -> Option<(usize, usize)> {
        let (start, end) = self.normalized();
        if phys < start.phys_idx || phys > end.phys_idx {
            return None;
        }
        if start.phys_idx == end.phys_idx {
            Some((start.byte_offset, end.byte_offset))
        } else if phys == start.phys_idx {
            Some((start.byte_offset, msg_len))
        } else if phys == end.phys_idx {
            Some((0, end.byte_offset))
        } else {
            Some((0, msg_len))
        }
    }
}

/// Text selected from a virtual log card (thinking/tool/Markdown).
///
/// Card contents are rendered from placeholder rows, so they cannot use the
/// physical-row byte mapping used by ordinary log text. Keep their semantic
/// copy buffer beside the selection instead.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CardSelection {
    /// Physical row anchoring the drag gesture.
    pub phys_idx: usize,
    /// Last card reached by the drag gesture.
    pub end_phys_idx: usize,
    /// Physical rows selected by the drag, in transcript order. Thinking and
    /// tool placeholder rows are represented once by their card's anchor row.
    pub selected_phys_indices: Vec<usize>,
    /// Semantic text of the anchor card (used for a single-card selection).
    pub text: String,
    pub start: usize,
    pub end: usize,
}

impl CardSelection {
    pub fn full(phys_idx: usize, text: String) -> Self {
        let end = text.len();
        Self {
            phys_idx,
            end_phys_idx: phys_idx,
            selected_phys_indices: vec![phys_idx],
            text,
            start: 0,
            end,
        }
    }

    /// Anchor a drag without selecting anything yet.
    ///
    /// A click that never moves must leave no selection behind — the gesture
    /// that selects is the *double* click or a real drag, not the press that
    /// starts either one. The range stays empty until `extend_card_selection`
    /// materialises it, which also keeps the press invisible: an empty
    /// `selected_phys_indices` paints nothing.
    pub fn anchor(phys_idx: usize, text: String) -> Self {
        Self {
            phys_idx,
            end_phys_idx: phys_idx,
            selected_phys_indices: Vec::new(),
            text,
            start: 0,
            end: 0,
        }
    }

    pub fn normalized_phys_range(&self) -> (usize, usize) {
        if self.phys_idx <= self.end_phys_idx {
            (self.phys_idx, self.end_phys_idx)
        } else {
            (self.end_phys_idx, self.phys_idx)
        }
    }

    pub fn contains_phys(&self, phys_idx: usize) -> bool {
        self.selected_phys_indices.contains(&phys_idx)
    }

    pub fn selected_text(&self) -> &str {
        let start = self
            .text
            .floor_char_boundary(self.start.min(self.text.len()));
        let end = self.text.floor_char_boundary(self.end.min(self.text.len()));
        if start >= end {
            ""
        } else {
            &self.text[start..end]
        }
    }
}

///
/// One key per hit-testable area, replacing a bag of independent `*_area`
/// fields. Adding a surface used to cost four edits — a field, a renderer
/// write, a hit-ladder arm and a scroll arm — and forgetting one was silent:
/// the palette and the file picker scrolled the log behind them for as long as
/// they existed. It is now one variant, and the array [`MouseState::areas`]
/// makes the table exhaustive by construction.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[repr(usize)]
pub enum SurfaceId {
    /// The Log panel (and the sticky strip's parent split).
    Log,
    /// The sticky task/subagent/background strip under the Log.
    TaskPanel,
    CodePopup,
    MermaidPopup,
    ThinkingPopup,
    SubagentPopup,
    /// The trajectory page's body: a record ledger with a selection.
    TrajectoryPage,
    DiffPopup,
    TaskDagPopup,
    /// A read-out popup's own rect (`/stats`, `/background`, `/view-system-prompt`,
    /// `/goal show` …).
    ///
    /// Not a text-selection surface: it is here so a press inside it is not
    /// routed to the Log *underneath* it, which used to select log text the
    /// reader never pointed at.
    SystemPromptPopup,
    SlashPopup,
    SelectPopup,
    PalettePopup,
    FilePickerPopup,
}

impl SurfaceId {
    /// Number of surfaces; also the length of [`MouseState::areas`].
    ///
    /// Derived from the hit-order table rather than counted by hand: a literal
    /// here drifted the moment a surface was added, and the failure is an
    /// index panic on the first click instead of a compile error.
    pub const COUNT: usize = Self::HIT_ORDER.len();

    /// Every surface, in hit-test priority order: the most modal overlay first,
    /// so a popup drawn over the log wins the point test.
    ///
    /// Kept in sync with the enum by `surface_ids_are_exhaustive` — a variant
    /// missing here would be a surface no click could ever reach.
    pub const HIT_ORDER: &'static [SurfaceId] = &[
        SurfaceId::SelectPopup,
        SurfaceId::SlashPopup,
        SurfaceId::PalettePopup,
        SurfaceId::FilePickerPopup,
        SurfaceId::DiffPopup,
        SurfaceId::ThinkingPopup,
        SurfaceId::SubagentPopup,
        SurfaceId::TrajectoryPage,
        SurfaceId::CodePopup,
        SurfaceId::MermaidPopup,
        SurfaceId::TaskDagPopup,
        SurfaceId::SystemPromptPopup,
        SurfaceId::TaskPanel,
        SurfaceId::Log,
    ];

    /// The list surfaces a wheel scroll moves a cursor on, in hit order.
    ///
    /// A subset of [`SurfaceId::HIT_ORDER`]: a new list popup joins both tables
    /// by adding its variant (plus `scroll_surface`'s exhaustive match), not by
    /// remembering this one too.
    pub const LIST_POPUPS: &'static [SurfaceId] = &[
        SurfaceId::SelectPopup,
        SurfaceId::SlashPopup,
        SurfaceId::PalettePopup,
        SurfaceId::FilePickerPopup,
    ];
}

/// Mouse interaction state: manages panel areas, selection ranges, and drag flags.
#[derive(Default)]
pub struct MouseState {
    /// Hit rectangles of every routable surface, indexed by [`SurfaceId`].
    ///
    /// A plain array, not a map: `SurfaceId` is a closed enum, so lookup is an
    /// index and a whole-table reset is a `fill`.
    areas: [Rect; SurfaceId::COUNT],
    /// Whether the cursor is hovering over the task panel (used for keyboard scrolling).
    pub in_task_panel: bool,
    /// Which sticky domain (Tasks / Subagent) is currently active when the
    /// shared host strip is visible. Drives which body renders when expanded
    /// and which panel's `scroll` the wheel / jk keys move.
    pub active_sticky_tab: StickyTab,
    /// Hit rectangles for visible sticky tabs, refreshed every frame by the
    /// host renderer alongside the frame hit registry.
    pub sticky_tab_areas: Vec<(StickyTab, Rect)>,
    pub log_selection: Option<LogSelection>,
    /// Selection inside a virtual card whose visible text is not backed by
    /// one physical log row (thinking/tool/Markdown render cells).
    pub card_selection: Option<CardSelection>,
    pub dragging_log: bool,
    /// One atomically replaced registry for the current log frame.
    frame_hits: FrameHitRegistry,
    /// Selectable body area inside the active text popup border.
    ///
    /// Deliberately *not* a [`SurfaceId`]: thinking / diff / subagent share one
    /// text-selection surface because only one of them is ever open, so a
    /// single slot is the honest shape.
    pub popup_text_body_area: Rect,
    /// The subagent view's breadcrumb row, which is its back affordance.
    ///
    /// A separate rect from the view's whole [`SurfaceId::SubagentPopup`] area
    /// because the body below it means something else (a drag selects text):
    /// only this row returns to the log. Refreshed by the view renderer while
    /// the view is drawn, cleared when it closes — a zero-size rect hits
    /// nothing.
    pub subagent_back_area: Rect,
    /// Hit area of the subagent view's back-to-bottom pill, refreshed each
    /// frame and cleared on close. Empty while the view follows its tail.
    pub subagent_scroll_back_area: Rect,
    /// The subagent view's block-toggle rows: `(child step id, screen rect)`.
    ///
    /// One per tool block whose output is capped (`⋯ N more lines`) or raised
    /// (`▴ collapse`). A click on one expands *that* block; the rects are
    /// refreshed by the view renderer and cleared when the view closes.
    pub subagent_block_toggles: Vec<(String, Rect)>,
    /// Hit maps for rows currently visible in the active text popup body.
    pub popup_text_hit_rows: Vec<PopupHitRow>,
    /// Source grapheme where the active text-popup drag began.
    pub popup_text_drag_origin: Option<PopupTextHit>,
    /// Double/triple click detection: time and position of the last left click.
    pub last_click_time: Option<std::time::Instant>,
    pub last_click_pos: Option<(u16, u16)>,
    /// Consecutive click count (1=single, 2=double, 3=triple).
    pub click_count: u8,
    /// Legacy physical index used only to recognize a compatible double-click.
    pub last_click_card: Option<usize>,
    /// Legacy physical index used only to recognize a compatible double-click.
    pub last_click_tool: Option<usize>,
    /// Legacy physical index used only to recognize a compatible double-click.
    pub last_click_code: Option<usize>,
    /// Legacy physical index used only to recognize a compatible double-click.
    pub last_click_mermaid: Option<usize>,
}

impl MouseState {
    pub fn new() -> Self {
        Self::default()
    }

    /// Clear both physical-row and virtual-card selections.
    pub fn clear_log_selection(&mut self) {
        self.log_selection = None;
        self.card_selection = None;
    }

    /// The rect recorded for `id` this frame (`Rect::default()` when the
    /// surface is hidden — a zero-size rect no point can fall inside).
    pub fn area(&self, id: SurfaceId) -> Rect {
        self.areas[id as usize]
    }

    /// Record `id`'s rect for this frame.
    pub fn set_area(&mut self, id: SurfaceId, rect: Rect) {
        self.areas[id as usize] = rect;
    }

    /// Hide `id` for this frame.
    ///
    /// The renderers own this contract: each one records its rect while it is
    /// drawn and clears it when it is not, so a surface's area is meaningful
    /// even when a renderer is exercised on its own (the render tests do
    /// exactly that). There is deliberately no frame-start wipe of the whole
    /// table — a second mechanism would let the two disagree.
    pub fn clear_area(&mut self, id: SurfaceId) {
        self.areas[id as usize] = Rect::default();
    }

    pub fn replace_log_frame_hits(
        &mut self,
        rows: LogHitMap,
        open_actions: Vec<crate::render::log::OpenAction>,
        cancel_buttons: Vec<crate::render::log::SubagentCancelButton>,
    ) {
        self.frame_hits
            .replace_frame(rows, open_actions, cancel_buttons);
    }

    pub fn row_target_at(&self, logical_row: usize) -> Option<&LogTarget> {
        self.frame_hits.row_target(logical_row)
    }

    pub fn open_actions(&self) -> &[crate::render::log::OpenAction] {
        self.frame_hits.open_actions()
    }

    pub fn cancel_buttons(&self) -> &[crate::render::log::SubagentCancelButton] {
        self.frame_hits.cancel_buttons()
    }

    pub fn cancel_button_at(
        &self,
        column: u16,
        row: u16,
    ) -> Option<&crate::render::log::SubagentCancelButton> {
        self.frame_hits.cancel_button_at(column, row)
    }

    pub fn open_action_at(&self, column: u16, row: u16) -> Option<&crate::render::log::OpenAction> {
        self.frame_hits.open_action_at(column, row)
    }

    ///
    /// A hidden surface has a zero-size rect, so this is also the "is it
    /// active" test every hit ladder needs — no separate `input_mode` check.
    pub fn hits(&self, id: SurfaceId, column: u16, row: u16) -> bool {
        let area = self.area(id);
        column >= area.x
            && column < area.x + area.width
            && row >= area.y
            && row < area.y + area.height
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The enum's discriminants must stay a dense `0..COUNT` range: the
    /// registry indexes by `id as usize`, so a gap or an off-by-one would
    /// silently alias two surfaces onto one slot.
    #[test]
    fn surface_ids_are_dense_and_counted() {
        let mut seen = [false; SurfaceId::COUNT];
        for id in SurfaceId::HIT_ORDER {
            let idx = *id as usize;
            assert!(idx < SurfaceId::COUNT, "{id:?} is outside the table");
            assert!(!seen[idx], "{id:?} is listed twice");
            seen[idx] = true;
        }
        assert!(
            seen.iter().all(|s| *s),
            "HIT_ORDER must list every surface or a click can never reach it"
        );
    }

    /// The list-popup table drives the wheel; an entry outside `HIT_ORDER`
    /// would be a surface that never wins the point test anyway.
    #[test]
    fn list_popups_are_a_subset_of_the_hit_order() {
        for id in SurfaceId::LIST_POPUPS {
            assert!(SurfaceId::HIT_ORDER.contains(id), "{id:?} is not hittable");
        }
    }

    /// A surface nobody recorded this frame must not swallow the pointer —
    /// this is what lets the hit ladders drop their `input_mode` checks.
    #[test]
    fn a_cleared_surface_never_hits() {
        let mut mouse = MouseState::new();
        mouse.set_area(SurfaceId::PalettePopup, Rect::new(10, 10, 20, 8));
        assert!(mouse.hits(SurfaceId::PalettePopup, 15, 12));

        mouse.clear_area(SurfaceId::PalettePopup);
        assert!(!mouse.hits(SurfaceId::PalettePopup, 15, 12));
        assert!(
            !mouse.hits(SurfaceId::PalettePopup, 15, 12),
            "a cleared surface is invisible to the hit test"
        );
    }

    #[test]
    fn open_action_at_returns_only_matching_action() {
        let mut mouse = MouseState::new();
        mouse.replace_log_frame_hits(
            LogHitMap::default(),
            vec![crate::render::log::OpenAction::new(
                crate::render::log::OpenTarget::tool("tool-1"),
                Rect::new(4, 3, 3, 2),
            )],
            Vec::new(),
        );
        assert!(mouse.open_action_at(4, 3).is_some());
        assert!(mouse.open_action_at(6, 4).is_some());
        assert!(mouse.open_action_at(7, 4).is_none());
        assert!(mouse.open_action_at(6, 5).is_none());
    }

    /// so column 30 belongs to the surface behind it.
    #[test]
    fn hit_testing_uses_half_open_bounds() {
        let mut mouse = MouseState::new();
        mouse.set_area(SurfaceId::Log, Rect::new(10, 5, 20, 4));
        assert!(mouse.hits(SurfaceId::Log, 10, 5), "top-left is inside");
        assert!(mouse.hits(SurfaceId::Log, 29, 8), "last cell is inside");
        assert!(!mouse.hits(SurfaceId::Log, 30, 8), "right edge is outside");
        assert!(!mouse.hits(SurfaceId::Log, 29, 9), "bottom edge is outside");
        assert!(!mouse.hits(SurfaceId::Log, 9, 5), "left edge is outside");
    }
}
