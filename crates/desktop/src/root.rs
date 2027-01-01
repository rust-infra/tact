use std::{
    cell::{Cell, RefCell},
    collections::{HashMap, HashSet},
    path::{Path, PathBuf},
    rc::Rc,
    sync::Arc,
    time::Duration,
};

use gpui::{
    Anchor, Animation, AnimationExt as _, AnyElement, AnyView, App, AppContext as _, ClickEvent,
    Context, Entity, FollowMode, InteractiveElement as _, IntoElement, KeyDownEvent, ListAlignment,
    ListOffset, ListState, MouseButton, MouseDownEvent, MouseMoveEvent, MouseUpEvent,
    ParentElement as _, PathBuilder, Render, Role, ScrollHandle, SharedString,
    StatefulInteractiveElement as _, Styled, Task, WeakEntity, Window, canvas, div, list, point,
    prelude::FluentBuilder as _, px,
};
use gpui_base::FocusTrapElement as _;
use gpui_component::popover::Popover;
use gpui_component::scroll::ScrollableElement as _;
use gpui_component::{
    ActiveTheme as _, Icon, IconName, IconNamed as _, Sizable as _, StyledExt as _, TitleBar,
    h_flex, input::Input, text::TextView, v_flex,
};
use tact_catalog::{
    ArgumentValue, BuiltinCommand, ChoiceSource, CommandArguments, CommandDescriptor, CommandId,
    SettingId,
};
use tact_desktop_core::{
    Appearance, ArchiveFilter, CommandAvailability, CommandForm, DesktopController, DesktopEffect,
    DesktopEvent, DesktopIntent, DesktopSnapshot, DesktopTheme, ExtensionsTab, GateCard, GateKind,
    GateResponse, GateSelection, GateState, InspectorTab, MessagePhase, PermissionModeView,
    ProjectId, ReaderRef, RowBody, RowId, RowStatus, SectionMask, SessionId, SessionPhase,
    SettingValue, Submission, SurfaceSnapshot, TRY_AGAIN_PROMPT, ToolGroupItem, ToolRow,
    TrajectoryRecordId, TrajectoryView, TranscriptRow, TranscriptView, is_enabled,
};
use unicode_width::{UnicodeWidthChar as _, UnicodeWidthStr as _};

use crate::ui::transcript_cache::{TranscriptCache, assistant_text_style};

use crate::i18n::{self, TextKey};
use crate::ui::command_center;
use crate::ui::command_search::{
    CommandSearch, CommandSearchEvent, CommandSearchItem, CommandSearchLabels,
};
use crate::ui::diff_table::{
    DiffCell, DiffChangeKind, DiffColumn, DiffProposalAction, DiffProposalState, DiffRow,
    DiffTable, DiffTableEvent, DiffTableLabels,
};
use crate::ui::extensions::{
    self, ExtensionTableRows, ranked_hooks, ranked_marketplaces, ranked_mcp_prompts,
    ranked_mcp_servers, ranked_plugins, ranked_skills,
};
use crate::ui::file_links;
use crate::ui::filter_table::{FilterColumn, FilterDefinition, FilterTable, FilterTableEvent};
use crate::ui::leaf::{
    AttachmentItem, AttachmentStrip, ContextCard, ContextCardEvent, ContextMeter, ContextUsage,
    LoadingState, Orbs, Suggestion, Suggestions, SuggestionsEvent, Toggle, ToggleEvent,
    ToggleShape, format_tokens, is_image_path,
};
use crate::ui::process::{
    ProcessGroup, ProcessLayout, ProcessRowRole, answers_only_visible, build_process_layout,
    is_process_row, process_summary_text, row_starts_at_message_column, yielded_plans_of,
};
use crate::ui::prompt_bar::{
    ProgressState, PromptBar, PromptBarEvent, PromptBarLabels, PromptCommand, PromptMention,
    PromptModel, PromptSubmit,
};
use crate::ui::question_flow::{ChoiceOption, Question, QuestionFlow, QuestionFlowEvent};
use crate::ui::reader_components::{
    Artifact, ArtifactKind, ArtifactPanel, ArtifactPanelEvent, ArtifactView, CodeBlock, CodeDiff,
    DiffFile, InsightCard, MessageQueue, MessageQueueLabels, QueueEvent, QueuedMessage,
    SearchResult, SearchResults, SearchResultsEvent,
};
use crate::ui::row_scroll::RowScroll;
use crate::ui::selection_actions::{SelectionAction, SelectionActions, SelectionActionsEvent};
use crate::ui::session_manager;
use crate::ui::settings;
use crate::ui::shell::{RunTab, TrajectoryDetailTab};
use crate::ui::sidebar_nav::{SidebarNav, SidebarNavEvent, SidebarNavItemAction};
use crate::ui::status::{
    background_status_label, goal_phase_label, goal_status_label, localized_wait_reason,
    mcp_status_label, run_phase_label, subagent_status_label,
};
use crate::ui::sticky::GroupStatus;
use crate::ui::surface;
use crate::ui::trajectory as trajectory_page;
use crate::ui::trajectory_pane::{
    LedgerPalette, TrajectoryPalette, TrajectoryPane, ledger_row_element,
};
use crate::ui::transcript_components::{
    StreamedContent, StreamingText, Thinking, ThinkingEvent, ThinkingLabels, ToolCall,
    ToolCallEvent, ToolCallLabels, ToolGroup, ToolGroupEvent,
};
use crate::ui::{ansi, diff_review, mermaid, web_search};
use crate::{keymap, theme};

/// A permission gate repeats the command it asks about. Past this many lines
/// the preview scrolls instead of growing, so the decision stays in view.
const GATE_COMMAND_PREVIEW_LINES: usize = 8;
const GATE_COMMAND_MAX_HEIGHT: f32 = 168.;

/// One row of a picker menu, in pixels.
const MODEL_PICKER_ROW_HEIGHT: f32 = 30.;
/// Rows a model picker shows before it scrolls.
const MODEL_PICKER_VISIBLE_ROWS: usize = 8;
/// Informational notifications disappear on their own; errors stay until the
/// user dismisses them.
const TOAST_HIDE_DELAY: Duration = Duration::from_secs(3);
/// How long an answer's Copy action shows its check mark before settling back
/// to the copy glyph.
const COPY_CONFIRM_DURATION: Duration = Duration::from_millis(1600);
#[cfg(not(test))]
const SCROLL_COALESCE_INTERVAL: Duration = Duration::from_millis(24);
#[cfg(test)]
const SCROLL_COALESCE_INTERVAL: Duration = Duration::ZERO;

#[derive(Clone)]
struct Toast {
    title: SharedString,
    body: SharedString,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum DividerSide {
    Rail,
    Inspector,
}

#[derive(Clone, Copy, Debug)]
struct DividerDrag {
    side: DividerSide,
    pointer_x: f32,
    width: f32,
}

#[derive(Clone)]
struct ReaderState {
    title: SharedString,
    markdown: SharedString,
    /// Shared with the chat transcript's Markdown selection surface so reader
    /// text follows the same click, double-click and drag semantics.
    selection: Option<Entity<SelectionActions>>,
    /// Owns the reader's scroll viewport so wheel input invalidates only the
    /// Markdown body instead of rebuilding the whole Desktop shell.
    markdown_view: Option<Entity<ReaderMarkdownView>>,
    typed: Option<ReaderKind>,
    /// Which transcript row (or static surface) produced this reader. The
    /// shell uses it to mount the typed surfaces — ANSI, search results,
    /// artifacts and multi-file review — instead of raw Markdown.
    reference: Option<ReaderRef>,
    artifact_view: ArtifactView,
    /// Built on first render for a multi-file diff and reused across frames.
    diff_table: Option<Entity<DiffTable>>,
    /// One decision per file of a multi-file diff, in patch order.
    decisions: Vec<DiffProposalState>,
    /// Bumped when a decision changes; `diff_applied` records the epoch the
    /// table rows were last built from.
    diff_epoch: u64,
    diff_applied: u64,
}

impl ReaderState {
    fn new(title: impl Into<SharedString>, markdown: impl Into<SharedString>) -> Self {
        Self {
            title: title.into(),
            markdown: markdown.into(),
            selection: None,
            markdown_view: None,
            typed: None,
            reference: None,
            artifact_view: ArtifactView::Preview,
            diff_table: None,
            decisions: Vec::new(),
            diff_epoch: 0,
            diff_applied: 0,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ReaderKind {
    SystemPrompt,
    Stats,
    History,
    TasksDag,
    Balance,
}

#[derive(Clone)]
struct FormState {
    title: SharedString,
    action: FormAction,
    field: Option<String>,
    required: bool,
    choice: Option<Vec<(String, String)>>,
}

#[derive(Clone, Debug)]
struct SlashSuggestion {
    title: String,
    detail: String,
    insertion: String,
    has_children: bool,
}

#[derive(Clone, Debug)]
struct SlashOverlayState {
    suggestions: Vec<SlashSuggestion>,
    active: usize,
}

#[derive(Clone)]
enum FormAction {
    Command(CommandId),
    RenameSession(SessionId),
    CreateGoal,
    SteerGoal(String),
    AcceptGoal(String),
    McpAddUrl(String),
    McpAddTransport(String),
    McpAddChoose(String),
    McpAddCommand(String),
    McpPrompt { server: String, name: String },
    RemoveProject(ProjectId),
    ConfirmCancelRun,
}

#[derive(Clone)]
enum Overlay {
    CommandCenter,
    Settings,
    Form(FormState),
    Reader(ReaderState),
    Subagent(String),
    ModelPicker(SettingId),
    Extensions(ExtensionsTab),
    Hooks,
    SessionManager,
}

/// The shell's view of the voice worker.
#[derive(Clone, Copy, Debug, Default)]
struct VoiceUi {
    enabled: bool,
    missing_api_key: bool,
    listening: bool,
    transcribing: bool,
}

pub(crate) struct TranscriptRowView {
    row: Arc<TranscriptRow>,
    snapshot: Arc<DesktopSnapshot>,
    root: WeakEntity<DesktopRoot>,
    assistant_selection: Option<Entity<SelectionActions>>,
    /// Inline expansion state for a thinking row.
    thinking_open: bool,
    /// This row is a plan card that yields to the run's tool group.
    plan_yields: bool,
    /// The first action of a pending gate tracks this handle, so Review can
    /// move focus onto the primary allow option without selecting it.
    gate_focus: gpui::FocusHandle,
    /// Copy was pressed on this answer and the check mark is still showing.
    copied: bool,
    /// The reader's thumbs on this answer, if any. The host has no feedback
    /// channel yet, so the mark lives on the row rather than being sent.
    feedback: Option<AnswerFeedback>,
}

/// Which thumb the reader left on a final answer.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum AnswerFeedback {
    Up,
    Down,
}

/// One assistant row's selectable prose.
///
/// The row Arc is the cache key: the reducer replaces it only when the
/// message changed, so a frame with no edits skips stripping Mermaid blocks
/// and re-laying-out every answer in the transcript.
pub(crate) struct AssistantSelection {
    pub(crate) row: Arc<TranscriptRow>,
    pub(crate) selection: Entity<SelectionActions>,
    pub(crate) language: tact_catalog::CatalogLocale,
    pub(crate) appearance: Appearance,
}

impl Render for TranscriptRowView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        transcript_row_element(
            &self.row,
            &self.snapshot,
            self.root.clone(),
            self.assistant_selection.clone(),
            RowViewState {
                read_only: false,
                gate_focus: Some(&self.gate_focus),
                thinking_open: self.thinking_open,
                plan_yields: self.plan_yields,
                copied: self.copied,
                feedback: self.feedback,
                row_view: Some(cx.entity().downgrade()),
            },
        )
    }
}

struct ReaderMarkdownView {
    selection: Entity<SelectionActions>,
    scroll: ScrollHandle,
    pending_scroll: Rc<Cell<f32>>,
    scroll_scheduled: Rc<Cell<bool>>,
    scroll_task: Rc<RefCell<Option<Task<()>>>>,
}

impl Render for ReaderMarkdownView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let weak = cx.weak_entity();
        div()
            .id("reader-scroll-content")
            .debug_selector(|| "reader-scroll-content".into())
            .size_full()
            .min_h_0()
            .overflow_y_scroll()
            .track_scroll(&self.scroll)
            .child(self.selection.clone())
            .child(coalesced_wheel_canvas(
                self.pending_scroll.clone(),
                self.scroll_scheduled.clone(),
                self.scroll_task.clone(),
                move |delta, cx| {
                    let _ = weak.update(cx, |view, cx| {
                        let offset = view.scroll.offset();
                        let minimum = -view.scroll.max_offset().y;
                        let next = (offset.y + px(delta)).clamp(minimum, px(0.));
                        view.scroll.set_offset(point(px(0.), next));
                        cx.notify();
                    });
                },
            ))
    }
}

fn coalesced_wheel_canvas(
    pending: Rc<Cell<f32>>,
    scheduled: Rc<Cell<bool>>,
    task: Rc<RefCell<Option<Task<()>>>>,
    apply: impl Fn(f32, &mut gpui::App) + 'static,
) -> impl IntoElement {
    let apply = Rc::new(apply);
    canvas(
        // The hitbox lets the capture handler ask gpui's cached hit test
        // whether the wheel belongs to this surface. A popup painted above
        // occludes it, so the popup's own scroll area keeps the event.
        |bounds, window, _| window.insert_hitbox(bounds, gpui::HitboxBehavior::Normal),
        move |_, hitbox, window, _| {
            let apply = apply.clone();
            let pending = pending.clone();
            let scheduled = scheduled.clone();
            let task = task.clone();
            let hitbox_id = hitbox.id;
            window.on_mouse_event(move |event: &gpui::ScrollWheelEvent, phase, window, cx| {
                if !(phase.capture() && hitbox_id.should_handle_scroll(window)) {
                    return;
                }
                let delta = f32::from(event.delta.pixel_delta(window.line_height()).y);
                pending.set(pending.get() + delta);
                if !scheduled.replace(true) {
                    let apply = apply.clone();
                    let pending = pending.clone();
                    let scheduled = scheduled.clone();
                    *task.borrow_mut() = Some(cx.spawn(async move |cx| {
                        loop {
                            cx.background_executor()
                                .timer(SCROLL_COALESCE_INTERVAL)
                                .await;
                            let delta = pending.replace(0.);
                            if delta != 0. {
                                cx.update(|cx| apply(delta, cx));
                            }
                            if pending.get() != 0. {
                                continue;
                            }
                            scheduled.set(false);
                            if pending.get() == 0. {
                                break;
                            }
                            if scheduled.replace(true) {
                                break;
                            }
                        }
                    }));
                }
                cx.stop_propagation();
            });
        },
    )
    .absolute()
    .inset_0()
}

struct TranscriptListState {
    list_state: ListState,
}

impl TranscriptListState {
    fn new(item_count: usize) -> Self {
        let list_state = ListState::new(item_count, ListAlignment::Top, px(400.));
        list_state.set_follow_mode(FollowMode::Tail);
        Self { list_state }
    }

    fn item_count(&self) -> usize {
        self.list_state.item_count()
    }

    fn is_scrolled_up(&self) -> bool {
        self.list_state.max_offset_for_scrollbar().y > px(0.)
            && !self.list_state.is_following_tail()
            && !self.list_state.is_scrolled_to_end().unwrap_or(false)
    }

    fn reset(&mut self, item_count: usize, cx: &mut Context<Self>) {
        self.list_state.reset(item_count);
        self.list_state.set_follow_mode(FollowMode::Tail);
        cx.notify();
    }

    fn splice(
        &mut self,
        old_range: std::ops::Range<usize>,
        count: usize,
        cx: &mut Context<Self>,
    ) -> bool {
        if old_range.start > old_range.end || old_range.end > self.list_state.item_count() {
            return false;
        }
        let neighbor = old_range.start.checked_sub(1);
        self.list_state.splice(old_range, count);
        if let Some(last) = self.list_state.item_count().checked_sub(1) {
            self.list_state.remeasure_items(last..last + 1);
            if let Some(neighbor) = neighbor.filter(|neighbor| *neighbor != last) {
                self.list_state.remeasure_items(neighbor..neighbor + 1);
            }
        }
        cx.notify();
        true
    }

    fn append(&mut self, count: usize, cx: &mut Context<Self>) -> bool {
        let item_count = self.list_state.item_count();
        self.splice(item_count..item_count, count, cx)
    }

    fn remeasure_items(&mut self, range: std::ops::Range<usize>, cx: &mut Context<Self>) -> bool {
        if range.start > range.end || range.end > self.list_state.item_count() {
            return false;
        }
        self.list_state.remeasure_items(range);
        cx.notify();
        true
    }

    fn scroll_to_item(&mut self, index: usize, cx: &mut Context<Self>) -> bool {
        if index >= self.list_state.item_count() {
            return false;
        }
        self.list_state.scroll_to(ListOffset {
            item_ix: index,
            offset_in_item: px(0.),
        });
        cx.notify();
        true
    }

    fn scroll_to_end(&mut self, cx: &mut Context<Self>) {
        self.list_state.set_follow_mode(FollowMode::Tail);
        self.list_state.scroll_to_end();
        cx.notify();
    }
}

struct TranscriptScrollerView {
    scroller: Entity<TranscriptListState>,
    rows: Arc<Vec<Entity<TranscriptRowView>>>,
    root: WeakEntity<DesktopRoot>,
    session_id: SessionId,
    language: tact_catalog::CatalogLocale,
    tail_following: bool,
    new_activity: bool,
    wheel_enabled: bool,
    answers_only: bool,
    /// Current live activity label ("Running · edit_file bridge.rs").
    live_label: Option<String>,
    /// When each active process group started.
    group_started: HashMap<RowId, chrono::DateTime<chrono::Utc>>,
    /// Elapsed time retained for a settled process group.
    group_elapsed: HashMap<RowId, String>,
    activity_timer: Option<Task<()>>,
    /// One layout pass: fold roles, groups, and the plans that yield to them.
    process_layout: Arc<ProcessLayout>,
    expanded_process_groups: HashSet<RowId>,
    pending_scroll: Rc<Cell<f32>>,
    scroll_scheduled: Rc<Cell<bool>>,
    scroll_task: Rc<RefCell<Option<Task<()>>>>,
}

/// Per-frame inputs the root hands the transcript scroller. Bundled so the
/// setter keeps one argument per concern as the shell grows.
struct TranscriptViewState {
    rows: Vec<Entity<TranscriptRowView>>,
    /// The fold layout for `rows`, computed once while building them.
    process_layout: Arc<ProcessLayout>,
    new_activity: bool,
    wheel_enabled: bool,
    answers_only: bool,
    live_label: Option<String>,
}

impl TranscriptScrollerView {
    fn new(
        scroller: Entity<TranscriptListState>,
        root: WeakEntity<DesktopRoot>,
        session_id: SessionId,
        language: tact_catalog::CatalogLocale,
        tail_following: bool,
    ) -> Self {
        Self {
            scroller,
            rows: Arc::new(Vec::new()),
            root,
            session_id,
            language,
            tail_following,
            new_activity: false,
            wheel_enabled: true,
            answers_only: false,
            live_label: None,
            group_started: HashMap::new(),
            group_elapsed: HashMap::new(),
            activity_timer: None,
            process_layout: Arc::new(ProcessLayout::default()),
            expanded_process_groups: HashSet::new(),
            pending_scroll: Rc::new(Cell::new(0.)),
            scroll_scheduled: Rc::new(Cell::new(false)),
            scroll_task: Rc::new(RefCell::new(None)),
        }
    }

    fn set_state(
        &mut self,
        state: TranscriptViewState,
        session_id: &SessionId,
        snapshot: &DesktopSnapshot,
        cx: &mut Context<Self>,
    ) -> bool {
        let TranscriptViewState {
            rows,
            process_layout,
            new_activity,
            wheel_enabled,
            answers_only,
            live_label,
        } = state;
        let language = snapshot.language;
        let tail_following = snapshot.tail_following;
        let rows_changed = self.rows.len() != rows.len()
            || self
                .rows
                .iter()
                .zip(rows.iter())
                .any(|(current, next)| current.entity_id() != next.entity_id());
        let session_changed = self.session_id != *session_id;
        if session_changed {
            self.session_id = session_id.clone();
            self.expanded_process_groups.clear();
            self.group_started.clear();
            self.group_elapsed.clear();
        }
        if rows_changed {
            self.rows = Arc::new(rows);
        }
        let layout_changed = self.process_layout.as_ref() != process_layout.as_ref();
        self.process_layout = process_layout;
        if !session_changed {
            let now = chrono::Utc::now();
            // A group that pauses between tool batches is not finished: the
            // next thinking chunk reopens it. Keep its clock until the run
            // ends or a newer group takes over.
            let run_active = matches!(
                snapshot.session.phase,
                SessionPhase::Running | SessionPhase::Starting | SessionPhase::Opening
            );
            let current_group = self
                .process_layout
                .groups
                .last()
                .map(|group| group.first_row);
            let mut settled = Vec::new();
            for (row, started) in &self.group_started {
                let active = self
                    .process_layout
                    .groups
                    .iter()
                    .any(|group| group.first_row == *row && group.active);
                let live = run_active && current_group == Some(*row);
                if !active && !live {
                    settled.push((*row, *started));
                }
            }
            for (row, started) in settled {
                self.group_started.remove(&row);
                self.group_elapsed.insert(row, format_elapsed(started));
            }
            for group in self
                .process_layout
                .groups
                .iter()
                .filter(|group| group.active)
            {
                self.group_started.entry(group.first_row).or_insert(now);
            }
        }
        self.ensure_activity_timer(cx);
        self.expanded_process_groups.retain(|row| {
            self.process_layout
                .groups
                .iter()
                .any(|group| &group.first_row == row)
        });
        let changed = rows_changed
            || session_changed
            || layout_changed
            || self.language != language
            || self.tail_following != tail_following
            || self.new_activity != new_activity
            || self.wheel_enabled != wheel_enabled
            || self.answers_only != answers_only
            || self.live_label != live_label;
        self.language = language;
        self.tail_following = tail_following;
        self.new_activity = new_activity;
        self.wheel_enabled = wheel_enabled;
        self.answers_only = answers_only;
        self.live_label = live_label;
        if !wheel_enabled {
            self.pending_scroll.set(0.);
        }
        if changed {
            cx.notify();
        }
        changed
    }

    /// Repaints the summary clock once a second while a group's clock runs.
    fn ensure_activity_timer(&mut self, cx: &mut Context<Self>) {
        let live = !self.group_started.is_empty();
        if !live {
            self.activity_timer = None;
            return;
        }
        if self.activity_timer.is_some() {
            return;
        }
        self.activity_timer = Some(cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor().timer(Duration::from_secs(1)).await;
                let keep = this
                    .update(cx, |this, cx| {
                        cx.notify();
                        !this.group_started.is_empty()
                    })
                    .unwrap_or(false);
                if !keep {
                    break;
                }
            }
        }));
    }

    fn toggle_process_group(&mut self, first_row: RowId, cx: &mut Context<Self>) {
        let Some(group) = self
            .process_layout
            .groups
            .iter()
            .find(|group| group.first_row == first_row)
            .cloned()
        else {
            return;
        };
        if !self.expanded_process_groups.remove(&first_row) {
            self.expanded_process_groups.insert(first_row);
        }
        self.scroller.update(cx, |state, cx| {
            state.remeasure_items(group.first_index..group.end_index, cx);
        });
        cx.notify();
    }

    fn back_to_bottom(&self, cx: &mut Context<Self>) -> AnyElement {
        let label = format!(
            "{} · {}",
            i18n::text(self.language, TextKey::BackToBottom),
            i18n::text(self.language, TextKey::NewActivity)
        );
        let new_activity = self.new_activity;
        h_flex()
            .id("back-to-bottom-strip")
            .absolute()
            .right_4()
            .bottom_4()
            .occlude()
            .items_center()
            .gap(px(6.))
            .when(new_activity, |strip| {
                strip.child(
                    div()
                        .rounded_full()
                        .bg(cx.theme().accent)
                        .text_color(cx.theme().link)
                        .px_3()
                        .py_2()
                        .text_xs()
                        .font_semibold()
                        .child(i18n::text(self.language, TextKey::NewActivity)),
                )
            })
            .child(
                div()
                    .id("back-to-bottom")
                    .debug_selector(|| "back-to-bottom".into())
                    .role(Role::Button)
                    .focusable()
                    .tab_stop(true)
                    .focus_visible(|style| style.bg(gpui::rgba(0x007aff22)))
                    .aria_label(label)
                    .cursor_pointer()
                    .rounded_full()
                    .border_1()
                    .border_color(cx.theme().border)
                    .bg(cx.theme().popover)
                    .px_3()
                    .py_2()
                    .text_xs()
                    .text_color(cx.theme().foreground)
                    .shadow_md()
                    .child(
                        h_flex()
                            .items_center()
                            .gap(px(5.))
                            .child(i18n::text(self.language, TextKey::BackToBottom))
                            .child(
                                Icon::new(IconName::ChevronDown)
                                    .xsmall()
                                    .text_color(cx.theme().muted_foreground),
                            ),
                    )
                    .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                        this.new_activity = false;
                        this.scroller
                            .update(cx, |state, cx| state.scroll_to_end(cx));
                        if let Some(root) = this.root.upgrade() {
                            root.update(cx, |root, cx| {
                                root.new_activity = false;
                                root.dispatch(DesktopIntent::BackToBottom);
                                cx.notify();
                            });
                        }
                        cx.notify();
                    })),
            )
            .into_any_element()
    }
}

/// The summary row's text: the elapsed duration leads, followed by the live
/// action while the group runs or the counts once it settles.
fn process_summary_label(
    group: &ProcessGroup,
    live: Option<&str>,
    elapsed: Option<&str>,
    language: tact_catalog::CatalogLocale,
) -> String {
    if group.active
        && let Some(live) = live
    {
        return match elapsed {
            Some(elapsed) => format!("{elapsed} · {live}"),
            None => live.to_string(),
        };
    }
    let counts = process_summary_text(group, language);
    match elapsed {
        Some(elapsed) => format!("{elapsed} · {counts}"),
        None => counts,
    }
}

fn process_summary_element(
    group: &ProcessGroup,
    expanded: bool,
    language: tact_catalog::CatalogLocale,
    live: Option<&str>,
    elapsed: Option<&str>,
    weak: WeakEntity<TranscriptScrollerView>,
    cx: &gpui::App,
) -> AnyElement {
    let label = process_summary_label(group, live, elapsed, language);
    let first_row = group.first_row;
    let ordinal = group.first_ordinal;
    h_flex()
        .id(SharedString::from(format!("process-summary-{ordinal}")))
        .debug_selector(move || format!("transcript-process-summary-{ordinal}"))
        .role(Role::Button)
        .aria_label(label.clone())
        .aria_expanded(expanded)
        .focusable()
        .tab_stop(true)
        .focus_visible(|style| style.bg(gpui::rgba(0x007aff22)))
        .cursor_pointer()
        .gap_1()
        .items_center()
        .rounded(px(6.))
        .px_1()
        .py_1()
        .hover(|style| style.bg(cx.theme().muted.opacity(0.5)))
        .child(
            Icon::new(if expanded {
                IconName::ChevronDown
            } else {
                IconName::ChevronRight
            })
            .xsmall()
            .text_color(cx.theme().muted_foreground),
        )
        .when(group.active, |row| row.child(Orbs::new().diameter(px(12.))))
        .child(
            div()
                .min_w_0()
                .flex_1()
                .truncate()
                .text_size(px(13.))
                .text_color(cx.theme().muted_foreground)
                .child(label),
        )
        .on_click(move |_, _, cx| {
            let _ = weak.update(cx, |view, cx| {
                view.toggle_process_group(first_row, cx);
            });
        })
        .into_any_element()
}

impl Render for TranscriptScrollerView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let rows = self.rows.clone();
        let answers_only = self.answers_only;
        let live_label = self.live_label.clone();
        let group_started = self.group_started.clone();
        let group_elapsed = self.group_elapsed.clone();
        let process_layout = self.process_layout.clone();
        let expanded_process_groups = self.expanded_process_groups.clone();
        let language = self.language;
        let process_weak = cx.weak_entity();
        let list_state = self.scroller.read(cx).list_state.clone();
        let item_count = list_state.item_count();
        let list = list(list_state.clone(), move |index, _, cx| {
            if answers_only
                && rows
                    .get(index)
                    .is_some_and(|view| !answers_only_visible(&view.read(cx).row.body))
            {
                return div().into_any_element();
            }
            let role = process_layout
                .roles
                .get(index)
                .copied()
                .unwrap_or(ProcessRowRole::Normal);
            let process_group = match role {
                ProcessRowRole::Summary(group) | ProcessRowRole::Hidden(group) => {
                    process_layout.groups.get(group)
                }
                ProcessRowRole::Normal => None,
            };
            let process_expanded = process_group
                .is_some_and(|group| expanded_process_groups.contains(&group.first_row));
            let summary_live = process_group
                .filter(|group| group.active)
                .and_then(|_| live_label.clone());
            let summary_elapsed = process_group.and_then(|group| {
                group_started
                    .get(&group.first_row)
                    .map(|started| format_elapsed(*started))
                    .or_else(|| group_elapsed.get(&group.first_row).cloned())
            });
            if matches!(role, ProcessRowRole::Hidden(_)) && !process_expanded {
                return div().into_any_element();
            }
            // Every item owned by a process group uses the stream rhythm,
            // including transparent plan rows that render no content. Letting
            // those invisible items pay the prose gap opened a blank band
            // between consecutive thinking and tool rows.
            let tight_process_gap = !matches!(role, ProcessRowRole::Normal)
                || process_layout
                    .roles
                    .get(index + 1)
                    .is_some_and(|next| !matches!(next, ProcessRowRole::Normal))
                || (rows
                    .get(index)
                    .is_some_and(|view| is_process_row(&view.read(cx).row.body))
                    && rows
                        .get(index + 1)
                        .is_some_and(|view| is_process_row(&view.read(cx).row.body)));
            let row_element = rows
                .get(index)
                .cloned()
                .map(IntoElement::into_any_element)
                .unwrap_or_else(|| div().into_any_element());
            let (content, tight) = match (role, process_group) {
                (ProcessRowRole::Summary(_), Some(group)) if !process_expanded => (
                    process_summary_element(
                        group,
                        false,
                        language,
                        summary_live.as_deref(),
                        summary_elapsed.as_deref(),
                        process_weak.clone(),
                        cx,
                    ),
                    false,
                ),
                (ProcessRowRole::Summary(_), Some(group)) => (
                    v_flex()
                        .w_full()
                        .gap(px(2.))
                        .child(process_summary_element(
                            group,
                            true,
                            language,
                            summary_live.as_deref(),
                            summary_elapsed.as_deref(),
                            process_weak.clone(),
                            cx,
                        ))
                        .child(row_element)
                        .into_any_element(),
                    tight_process_gap,
                ),
                _ => (row_element, tight_process_gap),
            };
            div()
                .w_full()
                .min_w_0()
                .px_3()
                .refine_style(&transcript_row_style())
                .when(index + 1 < item_count, |this| {
                    this.pb(px(if tight { 0. } else { 12. }))
                })
                .child(content)
                .into_any_element()
        })
        .size_full()
        .min_h_0()
        .py_2();
        let viewport = div()
            .id("desktop-transcript")
            .debug_selector(|| "desktop-transcript".to_owned())
            .role(Role::Log)
            .size_full()
            .min_h_0()
            .min_w_0()
            .child(list);
        let scroll_weak = cx.weak_entity();
        let scroll = coalesced_wheel_canvas(
            self.pending_scroll.clone(),
            self.scroll_scheduled.clone(),
            self.scroll_task.clone(),
            move |delta, cx| {
                let _ = scroll_weak.update(cx, |view, cx| {
                    view.scroller.read(cx).list_state.scroll_by(px(-delta));
                    cx.notify();
                });
            },
        );
        let show_back_to_bottom = self.scroller.read(cx).is_scrolled_up();
        div()
            .relative()
            .size_full()
            .min_h_0()
            .child(viewport)
            .when(self.wheel_enabled, |region| region.child(scroll))
            .when(show_back_to_bottom, |region| {
                region.child(self.back_to_bottom(cx))
            })
    }
}

pub(crate) struct DesktopRoot {
    controller: DesktopController,
    snapshot: Arc<DesktopSnapshot>,
    scroller: Entity<TranscriptListState>,
    transcript_scroller: Entity<TranscriptScrollerView>,
    prompt: Entity<PromptBar>,
    sidebar_nav: Entity<SidebarNav>,
    extensions_table: Entity<FilterTable>,
    /// Row views, assistant selection surfaces, dirty rows, expanded thinking
    /// cards, and the recent-Session order. See `ui::transcript_cache`.
    transcript_cache: TranscriptCache,
    /// Thinking rows the reader expanded inline. The `Thinking` component is
    /// controlled, so the shell owns this state and the trace stays in the
    /// transcript instead of opening a reader.
    command_search: Entity<CommandSearch>,
    command_scope: Option<CommandId>,
    command_hit_count: usize,
    command_query: String,
    form_input: Entity<gpui_component::input::InputState>,
    criteria_input: Entity<gpui_component::input::InputState>,
    session_search: Entity<gpui_component::input::InputState>,
    extension_search: Entity<gpui_component::input::InputState>,
    queue_focus: gpui::FocusHandle,
    overlay_focus: gpui::FocusHandle,
    overlay_focus_pending: bool,
    focus_restore_pending: bool,
    focus_composer_on_ready: bool,
    _events_task: Option<Task<()>>,
    run_clock_timer: Option<Task<()>>,
    left_visible: bool,
    right_visible: bool,
    overlay: Option<Overlay>,
    overlay_stack: Vec<Overlay>,
    extension_query: String,
    extension_manage: bool,
    slash_overlay: Option<SlashOverlayState>,
    slash_dismissed_for: Option<String>,
    permission_picker_open: bool,
    effort_picker_open: bool,
    /// The rail's New Session menu: the registered projects plus a folder
    /// picker, opened from the `+` beside the rail search field.
    new_session_menu_open: bool,
    /// The rail's New Session menu asked for the folder picker. The menu's own
    /// content closure cannot raise a window-level prompt, so it records the
    /// request and the rail's next render, which has the shell's context,
    /// opens it.
    new_session_browse_pending: bool,
    model_picker_cursor: usize,
    /// Quick filter for the model pickers. A provider's index can hold dozens
    /// of ids, so the list is searchable and navigable rather than scrolled
    /// by hand.
    model_search: Entity<gpui_component::input::InputState>,
    model_picker_query: String,
    /// Scroll owner for the model rows, so keyboard selection can bring the
    /// highlighted row into view.
    model_picker_scroll: RowScroll,
    /// Bumped whenever an overlay opens, so the entrance animation plays for
    /// each one instead of only for the first.
    overlay_epoch: u64,
    submitted_gates: HashSet<u64>,
    /// Test-only count of intents that actually reached the controller.
    ///
    /// A catalog entry whose match arm returns without dispatching or opening
    /// a surface is visible but inert; the execution-coverage test needs a
    /// signal that does not itself prove the route ran.
    #[cfg(test)]
    dispatched_intents: std::sync::atomic::AtomicUsize,
    /// Test-only count of platform file pickers a route asked the OS to show.
    #[cfg(test)]
    platform_prompts: std::sync::atomic::AtomicUsize,
    queue_cursor: usize,
    queue_expanded: bool,
    /// Hide process rows and keep only the user's messages and final answers.
    answers_only: bool,
    recent_commands: Vec<CommandId>,
    sticky_tasks_collapsed: bool,
    /// First row the expanded strip paints. The strip shows at most
    /// `sticky::MAX_VISIBLE_ROWS` rows, so this is bounded by the list length
    /// rather than free-running.
    sticky_tasks_scroll: usize,
    /// Whether transcript rows arrived while the reader was scrolled away.
    ///
    /// The pill's Back to bottom control is about position; the New activity
    /// cue is about content, so it must not appear merely because a session
    /// is scrolled up or has finished.
    new_activity: bool,
    voice: VoiceUi,
    /// Dictated text waiting for a render pass that owns a `Window`.
    pending_voice_text: Option<String>,
    history_cursor: Option<usize>,
    session_project_filter: Option<ProjectId>,
    collapsed_session_projects: HashSet<ProjectId>,
    /// Whether the rail's pinned block is collapsed. Its own flag rather than
    /// an entry in `collapsed_session_projects`: that set is keyed by
    /// `ProjectId`, and the pinned block deliberately has no project.
    pinned_sessions_collapsed: bool,
    reset_session_search_on_open: bool,
    reset_extension_search_on_open: bool,
    toast: Option<Toast>,
    toast_epoch: u64,
    rail_width: f32,
    inspector_width: f32,
    /// How the inspector crossfades when the strip's selection changes: the
    /// direction the incoming page slides from (`+1` toward later tabs, `-1`
    /// back), and an epoch that restarts the transition on every switch.
    inspector_tab_shift: f32,
    inspector_tab_epoch: u64,
    divider_drag: Option<DividerDrag>,
    focus_restore: crate::ui::shell::FocusRestoration<gpui::FocusHandle>,
    last_surface_revision: Option<String>,
    /// The transcript row whose reader request is in flight.
    pending_reader: Option<ReaderRef>,
    /// Pending decisions currently drawn on the dock/taskbar badge.
    last_badge: usize,
    last_commit_revision: u64,
    last_appearance: Appearance,
    last_theme: DesktopTheme,
    last_language: tact_catalog::CatalogLocale,
    mentions_root: Option<PathBuf>,
    prompt_mentions: Vec<PromptMention>,
    rail_search: Entity<gpui_component::input::InputState>,
    _subscriptions: Vec<gpui::Subscription>,
    attachments: Vec<PathBuf>,
    /// Which page of the run room is showing: the conversation or the
    /// trajectory ledger.
    run_tab: RunTab,
    /// The Trajectory page's own state: the cached projection, the live
    /// query, the selection and the detail tab. Only the gpui wiring (search
    /// input, list scroller, canvas track, detail scroll) stays on the root.
    trajectory_pane: TrajectoryPane,
    /// Live search over the ledger.
    trajectory_search: Entity<gpui_component::input::InputState>,
    /// Scroll owner for the ledger list, shared with the capture harness.
    trajectory_scroller: Entity<TranscriptListState>,
    /// Item count the ledger list was last reset to.
    trajectory_row_count: Rc<Cell<usize>>,
    /// The overview plot's painted track origin and width, written by the
    /// canvas prepaint so a click maps back to the block it landed on.
    trajectory_track: Rc<Cell<(f32, f32)>>,
    /// Scroll owner for the detail panel's body, so a tool result longer than
    /// the column scrolls instead of painting past it.
    trajectory_detail_scroll: gpui::ScrollHandle,
}

impl DesktopRoot {
    pub(crate) fn new(
        controller: DesktopController,
        events: tact_desktop_core::DesktopEvents,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        Self::new_inner(controller, Some(events), window, cx)
    }

    #[cfg(any(test, feature = "ui-capture"))]
    pub(crate) fn new_for_test(
        controller: DesktopController,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        Self::new_inner(controller, None, window, cx)
    }

    fn new_inner(
        controller: DesktopController,
        events: Option<tact_desktop_core::DesktopEvents>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let snapshot = controller.snapshot();
        let initial_language = snapshot.language;
        let voice = VoiceUi {
            enabled: snapshot.voice_enabled,
            missing_api_key: snapshot.voice_missing_api_key,
            listening: false,
            transcribing: false,
        };
        let scroller = cx.new(|_| TranscriptListState::new(snapshot.transcript.len()));
        let root_weak = cx.weak_entity();
        let initial_session_id = snapshot
            .session
            .id
            .clone()
            .unwrap_or_else(|| SessionId(format!("epoch-{}", snapshot.session.epoch.0)));
        let transcript_scroller = cx.new(|_| {
            TranscriptScrollerView::new(
                scroller.clone(),
                root_weak.clone(),
                initial_session_id,
                snapshot.language,
                snapshot.tail_following,
            )
        });
        let prompt = cx.new(|cx| PromptBar::new("tact-composer", window, cx));
        let trailing_weak = root_weak.clone();
        prompt.update(cx, |prompt, cx| {
            prompt.set_leading_controls(
                move |window, cx| {
                    let Some(root) = root_weak.upgrade() else {
                        return Vec::new();
                    };
                    root.update(cx, |root, cx| root.render_composer_leading(window, cx))
                },
                cx,
            );
            prompt.set_trailing_controls(
                move |window, cx| {
                    let Some(root) = trailing_weak.upgrade() else {
                        return Vec::new();
                    };
                    root.update(cx, |root, cx| root.render_composer_trailing(window, cx))
                },
                cx,
            );
            prompt.set_attach_visible(false, cx);
            prompt.set_enhance_visible(false, cx);
        });
        let sidebar_nav = cx.new(|cx| {
            SidebarNav::new("tact-session-nav", window, cx)
                // The rail is chrome, not component content: the design's
                // rows are 12px over 10px with a monospace time, not the
                // component library's 14px over 12px.
                .with_compact_rows(true)
        });
        let extensions_table = cx.new(|cx| {
            FilterTable::new(
                "tact-extensions-table",
                i18n::text(snapshot.language, TextKey::Extensions),
                window,
                cx,
            )
        });
        let command_search = cx.new(|cx| CommandSearch::new("tact-command-center", window, cx));
        let form_input = cx.new(|cx| gpui_component::input::InputState::new(window, cx));
        let criteria_input = cx.new(|cx| gpui_component::input::InputState::new(window, cx));
        let session_search = cx.new(|cx| {
            gpui_component::input::InputState::new(window, cx)
                .placeholder(i18n::text(snapshot.language, TextKey::SearchSessions))
        });
        let extension_search = cx.new(|cx| {
            gpui_component::input::InputState::new(window, cx)
                .placeholder(i18n::text(snapshot.language, TextKey::SearchExtensions))
        });
        let rail_search = cx.new(|cx| {
            gpui_component::input::InputState::new(window, cx)
                .placeholder(rail_search_placeholder(snapshot.language))
        });
        let model_search = cx.new(|cx| {
            gpui_component::input::InputState::new(window, cx)
                .placeholder(i18n::text(snapshot.language, TextKey::SearchModels))
        });
        let trajectory_search = cx.new(|cx| {
            gpui_component::input::InputState::new(window, cx)
                .placeholder(i18n::text(snapshot.language, TextKey::SearchTrajectory))
        });
        let trajectory_scroller = cx.new(|_| TranscriptListState::new(0));
        let queue_focus = cx.focus_handle();
        let overlay_focus = cx.focus_handle();

        let trajectory_search_subscription = cx.subscribe_in(
            &trajectory_search,
            window,
            |this, _, event: &gpui_component::input::InputEvent, window, cx| match event {
                gpui_component::input::InputEvent::Change => {
                    let query = this.trajectory_search.read(cx).value().to_string();
                    this.set_trajectory_query(query, window, cx);
                }
                gpui_component::input::InputEvent::Focus
                | gpui_component::input::InputEvent::Blur => cx.notify(),
                gpui_component::input::InputEvent::PressEnter { .. } => {}
            },
        );
        let editor_subscription = cx.subscribe_in(
            &prompt,
            window,
            |this, prompt, event: &PromptBarEvent, window, cx| {
                this.on_prompt_event(prompt, event, window, cx);
            },
        );
        let search_subscription = cx.subscribe_in(
            &command_search,
            window,
            |this, _, event: &CommandSearchEvent, window, cx| {
                this.on_command_search(event, window, cx);
            },
        );
        let sidebar_subscription = cx.subscribe_in(
            &sidebar_nav,
            window,
            |this, _, event: &SidebarNavEvent, window, cx| match event {
                SidebarNavEvent::Selected { item_id, .. } => {
                    this.dispatch(DesktopIntent::ResumeSession {
                        session_id: SessionId(item_id.to_string()),
                    });
                }
                SidebarNavEvent::NewTaskRequested { .. } => {
                    this.dispatch(DesktopIntent::NewSession);
                }
                // The nav already owns its query; the shell has nothing to
                // mirror, so this is only a repaint.
                SidebarNavEvent::QueryChanged { .. } => cx.notify(),
                SidebarNavEvent::SectionToggled {
                    section_id,
                    collapsed,
                    ..
                } => {
                    if let Some(project_id) =
                        crate::ui::session_rail::project_of_section(section_id)
                    {
                        if *collapsed {
                            this.collapsed_session_projects.insert(project_id);
                        } else {
                            this.collapsed_session_projects.remove(&project_id);
                        }
                        cx.notify();
                    } else if section_id.as_ref() == crate::ui::session_rail::PINNED_SECTION_ID {
                        this.pinned_sessions_collapsed = *collapsed;
                        cx.notify();
                    }
                }
                SidebarNavEvent::SectionActionRequested { section_id, .. } => {
                    if let Some(project_id) =
                        crate::ui::session_rail::project_of_section(section_id)
                    {
                        this.open_remove_project(project_id, window, cx);
                    }
                }
                SidebarNavEvent::SectionNewSessionRequested { section_id, .. } => {
                    if let Some(project_id) =
                        crate::ui::session_rail::project_of_section(section_id)
                    {
                        this.dispatch(DesktopIntent::NewSessionInProject { project_id });
                    }
                }
                SidebarNavEvent::ItemActionRequested { item_id, .. } => {
                    if let Some(session) = this
                        .snapshot
                        .sessions
                        .items
                        .iter()
                        .find(|session| session.id == item_id.as_ref())
                    {
                        let archived = session.archived_at.is_none();
                        this.dispatch(DesktopIntent::SetSessionArchived {
                            session_id: SessionId(item_id.to_string()),
                            archived,
                        });
                    }
                }
                SidebarNavEvent::ItemNamedActionRequested {
                    item_id, action, ..
                } => {
                    let session_id = SessionId(item_id.to_string());
                    match action {
                        SidebarNavItemAction::Rename => {
                            this.open_rename_session(session_id, window, cx);
                        }
                        SidebarNavItemAction::Fork => {
                            this.dispatch(DesktopIntent::ForkSession { session_id });
                        }
                        SidebarNavItemAction::Pin => {
                            this.dispatch(DesktopIntent::SetSessionPinned {
                                session_id,
                                pinned: true,
                            });
                        }
                        SidebarNavItemAction::Unpin => {
                            this.dispatch(DesktopIntent::SetSessionPinned {
                                session_id,
                                pinned: false,
                            });
                        }
                        SidebarNavItemAction::Archive => {
                            this.dispatch(DesktopIntent::SetSessionArchived {
                                session_id,
                                archived: true,
                            });
                        }
                        SidebarNavItemAction::Restore => {
                            this.dispatch(DesktopIntent::SetSessionArchived {
                                session_id,
                                archived: false,
                            });
                        }
                    }
                }
                SidebarNavEvent::CollapsedChanged { .. } => {}
            },
        );
        let rail_search_subscription = cx.subscribe_in(
            &rail_search,
            window,
            |this, _, event: &gpui_component::input::InputEvent, window, cx| match event {
                gpui_component::input::InputEvent::Change => {
                    let query = this.rail_search.read(cx).value().to_string();
                    this.sidebar_nav.update(cx, |nav, cx| {
                        nav.set_query(query, window, cx);
                    });
                    cx.notify();
                }
                gpui_component::input::InputEvent::Focus
                | gpui_component::input::InputEvent::Blur => cx.notify(),
                gpui_component::input::InputEvent::PressEnter { .. } => {}
            },
        );
        let extensions_table_subscription = cx.subscribe_in(
            &extensions_table,
            window,
            |this, _, event: &FilterTableEvent, window, cx| match event {
                FilterTableEvent::FilterRequested { filter_id, .. } => {
                    let tab = match filter_id.as_ref() {
                        "mcp" => ExtensionsTab::Mcp,
                        "skills" => ExtensionsTab::Skills,
                        "plugins" => ExtensionsTab::Plugins,
                        "hooks" => ExtensionsTab::Hooks,
                        _ => return,
                    };
                    if let Some(Overlay::Extensions(current)) = &mut this.overlay {
                        *current = tab;
                    } else {
                        this.open_overlay(Overlay::Extensions(tab));
                    }
                    this.extension_manage = true;
                    let id = match tab {
                        ExtensionsTab::Mcp => CommandId::Builtin(BuiltinCommand::Mcp),
                        ExtensionsTab::Skills => CommandId::Builtin(BuiltinCommand::Skill),
                        ExtensionsTab::Plugins => CommandId::Builtin(BuiltinCommand::Plugin),
                        ExtensionsTab::Hooks => CommandId::Builtin(BuiltinCommand::Hooks),
                    };
                    this.dispatch(DesktopIntent::InvokeCommand {
                        id,
                        args: CommandArguments::default(),
                    });
                    cx.notify();
                }
                FilterTableEvent::SelectionRequested { row_id, .. } => {
                    this.extensions_table.update(cx, |table, cx| {
                        table.set_selected_row(row_id.clone(), window, cx);
                    });
                }
                FilterTableEvent::ActivationRequested { row_id, .. } => {
                    let mut parts = row_id.splitn(3, '|');
                    let kind = parts.next().unwrap_or_default();
                    let action = parts.next().unwrap_or_default();
                    let target = parts.next().unwrap_or_default();
                    match (kind, action) {
                        ("mcp", "auth") => {
                            this.dispatch(DesktopIntent::InvokeCommand {
                                id: CommandId::BuiltinPath {
                                    root: BuiltinCommand::Mcp,
                                    path: vec!["mcp", "auth"],
                                },
                                args: CommandArguments {
                                    tokens: vec![target.to_string()],
                                },
                            });
                        }
                        ("skill", "toggle") => {
                            this.toggle_skill(target);
                        }
                        ("plugin", "update") => {
                            this.dispatch(DesktopIntent::InvokeCommand {
                                id: CommandId::Cli(tact_catalog::CliEntry::PluginUpdate),
                                args: CommandArguments {
                                    tokens: vec![target.to_string()],
                                },
                            });
                        }
                        ("hook", "trust") => {
                            this.dispatch(DesktopIntent::InvokeCommand {
                                id: CommandId::Cli(tact_catalog::CliEntry::HooksTrust),
                                args: CommandArguments {
                                    tokens: vec!["--source".into(), target.to_string()],
                                },
                            });
                        }
                        _ => {}
                    }
                }
                FilterTableEvent::SortRequested { .. } => {}
            },
        );
        let session_search_subscription = cx.subscribe_in(
            &session_search,
            window,
            |this, _, event: &gpui_component::input::InputEvent, _, cx| match event {
                gpui_component::input::InputEvent::Change => {
                    let query = this.session_search.read(cx).value().to_string();
                    this.dispatch(DesktopIntent::SetSessionQuery(query));
                }
                gpui_component::input::InputEvent::Focus
                | gpui_component::input::InputEvent::Blur => cx.notify(),
                gpui_component::input::InputEvent::PressEnter { .. } => {}
            },
        );
        let extension_search_subscription = cx.subscribe_in(
            &extension_search,
            window,
            |this, _, event: &gpui_component::input::InputEvent, window, cx| match event {
                gpui_component::input::InputEvent::Change => {
                    this.extension_query = this.extension_search.read(cx).value().to_string();
                    cx.notify();
                }
                gpui_component::input::InputEvent::PressEnter { .. } => {
                    this.activate_extension_search_result(window, cx);
                }
                gpui_component::input::InputEvent::Focus
                | gpui_component::input::InputEvent::Blur => cx.notify(),
            },
        );
        let model_search_subscription = cx.subscribe_in(
            &model_search,
            window,
            |this, _, event: &gpui_component::input::InputEvent, _, cx| {
                match event {
                    gpui_component::input::InputEvent::Change => {
                        this.model_picker_query = this.model_search.read(cx).value().to_string();
                        // A query change reorders nothing but rebuilds the visible
                        // set, so the old cursor would point at a different model.
                        this.model_picker_cursor = 0;
                        this.model_picker_scroll.reset();
                        cx.notify();
                    }
                    gpui_component::input::InputEvent::Focus
                    | gpui_component::input::InputEvent::Blur => cx.notify(),
                    _ => {}
                }
            },
        );

        let events_task = events.map(|events| {
            cx.spawn(async move |this: WeakEntity<Self>, cx| {
                while let Ok(event) = events.recv().await {
                    if this
                        .update(cx, |this, cx| this.handle_event(event, cx))
                        .is_err()
                    {
                        break;
                    }
                }
            })
        });

        let initial_revision = snapshot.revision;
        let mut root = Self {
            controller,
            snapshot,
            scroller,
            transcript_scroller,
            prompt,
            sidebar_nav,
            extensions_table,
            transcript_cache: TranscriptCache::default(),
            command_search,
            command_scope: None,
            command_hit_count: 0,
            command_query: String::new(),
            form_input,
            criteria_input,
            session_search,
            extension_search,
            queue_focus,
            overlay_focus,
            overlay_focus_pending: false,
            focus_restore_pending: false,
            focus_composer_on_ready: false,
            _events_task: events_task,
            run_clock_timer: None,
            left_visible: true,
            right_visible: false,
            overlay: None,
            overlay_stack: Vec::new(),
            extension_query: String::new(),
            extension_manage: false,
            slash_overlay: None,
            slash_dismissed_for: None,
            permission_picker_open: false,
            effort_picker_open: false,
            new_session_menu_open: false,
            new_session_browse_pending: false,
            model_picker_cursor: 0,
            model_search,
            model_picker_query: String::new(),
            model_picker_scroll: RowScroll::default(),
            overlay_epoch: 0,
            submitted_gates: HashSet::new(),
            #[cfg(test)]
            dispatched_intents: std::sync::atomic::AtomicUsize::new(0),
            #[cfg(test)]
            platform_prompts: std::sync::atomic::AtomicUsize::new(0),
            queue_cursor: 0,
            queue_expanded: false,
            answers_only: false,
            recent_commands: Vec::new(),
            sticky_tasks_collapsed: true,
            sticky_tasks_scroll: 0,
            new_activity: false,
            voice,
            pending_voice_text: None,
            history_cursor: None,
            session_project_filter: None,
            collapsed_session_projects: HashSet::new(),
            pinned_sessions_collapsed: false,
            reset_session_search_on_open: false,
            reset_extension_search_on_open: false,
            toast: None,
            toast_epoch: 0,
            rail_width: crate::ui::layout::RAIL_WIDTH,
            inspector_width: crate::ui::layout::INSPECTOR_WIDTH,
            inspector_tab_shift: 1.0,
            inspector_tab_epoch: 0,
            divider_drag: None,
            focus_restore: crate::ui::shell::FocusRestoration::default(),
            last_surface_revision: None,
            pending_reader: None,
            last_badge: 0,
            last_commit_revision: initial_revision,
            last_appearance: Appearance::Light,
            last_theme: DesktopTheme::Tact,
            last_language: initial_language,
            mentions_root: None,
            prompt_mentions: Vec::new(),
            rail_search,
            _subscriptions: vec![
                editor_subscription,
                search_subscription,
                sidebar_subscription,
                rail_search_subscription,
                extensions_table_subscription,
                session_search_subscription,
                extension_search_subscription,
                model_search_subscription,
                trajectory_search_subscription,
            ],
            attachments: Vec::new(),
            run_tab: RunTab::Chat,
            trajectory_pane: TrajectoryPane::default(),
            trajectory_search,
            trajectory_scroller,
            trajectory_row_count: Rc::new(Cell::new(0)),
            trajectory_track: Rc::new(Cell::new((0., 0.))),
            trajectory_detail_scroll: gpui::ScrollHandle::new(),
        };
        root.last_appearance = root.snapshot.appearance;
        root.last_theme = root.snapshot.theme;
        root.sync_prompt_commands(cx);
        root.sync_prompt_state(cx);
        root.rebuild_command_search(window, cx, "");
        let weak = cx.weak_entity();
        let keyboard_subscription = cx.intercept_keystrokes(move |event, window, cx| {
            let handled = weak
                .update(cx, |this, cx| {
                    this.handle_intercepted_key(
                        &event.keystroke.key,
                        event.keystroke.modifiers.shift,
                        window,
                        cx,
                    )
                })
                .unwrap_or(false);
            if handled {
                cx.stop_propagation();
            }
        });
        root._subscriptions.push(keyboard_subscription);
        root
    }

    fn dispatch(&self, intent: DesktopIntent) {
        #[cfg(test)]
        self.dispatched_intents
            .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let _ = self.controller.dispatch(intent);
    }

    fn select_inspector(&mut self, tab: InspectorTab, cx: &mut Context<Self>) {
        self.right_visible = true;
        if self.snapshot.inspector.tab != tab {
            let from = inspector_tab_position(self.snapshot.inspector.tab);
            let to = inspector_tab_position(tab);
            // Moving toward a later tab slides the new page in from the right,
            // moving back slides it in from the left, so the transition points
            // the way the user is travelling. The epoch restarts the curve on
            // every switch, including a return to a tab already visited.
            self.inspector_tab_shift = if to >= from { 1.0 } else { -1.0 };
            self.inspector_tab_epoch = self.inspector_tab_epoch.wrapping_add(1);
            let mut snapshot = (*self.snapshot).clone();
            snapshot.inspector.tab = tab;
            self.snapshot = Arc::new(snapshot);
        }
        self.dispatch(DesktopIntent::SetInspector(tab));
        cx.notify();
    }

    fn text(&self, key: TextKey) -> &'static str {
        i18n::text(self.snapshot.language, key)
    }

    /// Switch the run room between the conversation and the ledger.
    ///
    /// Entering the ledger also gives it focus for scrolling, so the wheel
    /// addresses the page the reader is looking at rather than the chat
    /// transcript behind it.
    fn select_run_tab(&mut self, tab: RunTab, cx: &mut Context<Self>) {
        if self.run_tab == tab {
            return;
        }
        self.run_tab = tab;
        if tab == RunTab::Trajectory {
            self.sync_trajectory_scroller(cx);
        }
        cx.notify();
    }

    /// The current transcript projected as a ledger, rebuilt only when the
    /// transcript changed.
    fn trajectory_view(&self) -> Arc<TrajectoryView> {
        self.trajectory_pane
            .view(self.snapshot.revision, &self.snapshot.transcript)
    }

    /// Update the ledger's live filter and keep the list in step.
    fn set_trajectory_query(&mut self, query: String, window: &mut Window, cx: &mut Context<Self>) {
        if !self.trajectory_pane.set_query(query) {
            return;
        }
        let view = self.trajectory_view();
        if !self.trajectory_pane.shows_selected(&view) {
            self.trajectory_pane.clear_selection();
        }
        self.sync_trajectory_scroller(cx);
        let _ = window;
        cx.notify();
    }

    /// 1-based record indexes the live query keeps, or `None` for "all".
    fn trajectory_visible_indexes(&self, view: &TrajectoryView) -> Option<Vec<usize>> {
        self.trajectory_pane.visible_indexes(view)
    }

    /// One list item per ledger row: a turn header or a record.
    fn trajectory_list_rows(&self, view: &TrajectoryView) -> Vec<trajectory_page::LedgerRow> {
        self.trajectory_pane.list_rows(view)
    }

    /// Keep the ledger's list item count in step with its projection. A turn
    /// header is a property of the record that opens the turn, so every list
    /// item is one record and the count is the projection's length.
    fn sync_trajectory_scroller(&mut self, cx: &mut Context<Self>) {
        let view = self.trajectory_view();
        let target = self.trajectory_list_rows(&view).len();
        if self.trajectory_row_count.get() == target {
            return;
        }
        self.trajectory_row_count.set(target);
        self.trajectory_scroller
            .update(cx, |state, cx| state.reset(target, cx));
    }

    /// Select one ledger record and reveal it in the ledger.
    pub(crate) fn select_trajectory_record(
        &mut self,
        id: TrajectoryRecordId,
        cx: &mut Context<Self>,
    ) -> bool {
        let view = self.trajectory_view();
        if !self.trajectory_pane.select(id, &view) {
            return false;
        }
        // A live query can hide the selected row: the selection is still
        // valid, there is just nothing to reveal.
        if let Some(index) = self.trajectory_pane.selected_index() {
            self.trajectory_scroller
                .update(cx, |state, cx| state.scroll_to_item(index, cx));
        }
        cx.notify();
        true
    }

    pub(crate) fn clear_trajectory_detail(&mut self, cx: &mut Context<Self>) {
        self.trajectory_pane.clear_selection();
        cx.notify();
    }

    pub(crate) fn set_trajectory_detail_tab(
        &mut self,
        tab: TrajectoryDetailTab,
        cx: &mut Context<Self>,
    ) {
        if self.trajectory_pane.set_tab(tab) {
            cx.notify();
        }
    }

    pub(crate) fn open_trajectory_detail_in_chat(&mut self, row: RowId, cx: &mut Context<Self>) {
        self.open_transcript_row_reader(row, cx);
    }

    /// The record the detail panel shows, cloned so the render pass can hold
    /// it while it mutates the root.
    fn trajectory_selected_record(
        &self,
        view: &TrajectoryView,
    ) -> Option<tact_desktop_core::TrajectoryRecord> {
        self.trajectory_pane.selected_record(view)
    }

    fn session_title(&self, session: &tact_desktop_core::SessionSummaryView) -> String {
        crate::ui::session_rail::session_title_label(
            self.snapshot.language,
            &session.title,
            session.message_count,
        )
    }

    fn toggle_session_project(&mut self, project_id: ProjectId) {
        if !self.collapsed_session_projects.remove(&project_id) {
            self.collapsed_session_projects.insert(project_id);
        }
    }

    fn sync_sidebar_nav(&self, window: &mut Window, cx: &mut Context<Self>) {
        // The list itself is built by `ui::session_rail::sections`, which is
        // pure: it reads the four snapshot fields it needs and returns the
        // sections. This method's only job is the entity write-back.
        //
        // `sessions.selected` is set when the click lands, before the new host
        // has produced a snapshot. Prefer it so the rail answers immediately;
        // `session.id` still covers the startup frame where no row is selected.
        let selected = self.snapshot.sessions.selected.as_ref();
        let active_id = selected.or(self.snapshot.session.id.as_ref());
        let sections = crate::ui::session_rail::sections(&crate::ui::session_rail::RailLists {
            sessions: &self.snapshot.sessions.items,
            projects: &self.snapshot.projects,
            current_project: Some(&self.snapshot.project),
            active_session: active_id.map(|id| id.0.as_str()),
            collapsed: &self.collapsed_session_projects,
            pinned_collapsed: self.pinned_sessions_collapsed,
            language: self.snapshot.language,
            today: chrono::Local::now().date_naive(),
            now: chrono::Utc::now(),
        });
        let labels = crate::ui::session_rail::labels(self.snapshot.language);
        let active = active_id.map(|id| id.0.clone());
        self.sidebar_nav.update(cx, |nav, cx| {
            nav.set_labels(labels, window, cx);
            nav.set_sections(sections, cx);
            if let Some(active) = active {
                nav.set_active_item(active, cx);
            } else {
                nav.clear_active_item(cx);
            }
        });
    }

    fn activate_extension_search_result(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.extension_manage {
            return;
        }
        if matches!(
            self.overlay.as_ref(),
            Some(Overlay::Extensions(ExtensionsTab::Skills))
        ) {
            self.insert_first_matching_skill(window, cx);
        }
    }

    /// The skills the Extensions popover lists for the current query, best
    /// match first.
    ///
    /// The list and the popover's `Enter` both start here, so a skill the
    /// popover hides is exactly a skill `Enter` will not insert.
    fn visible_skills(&self) -> Vec<&tact_host::SkillSnapshot> {
        ranked_skills(
            self.extension_query.trim(),
            &self.snapshot.extensions.snapshot.skills,
        )
    }

    fn insert_first_matching_skill(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        // An empty query lists every skill, so "the first match" would be an
        // arbitrary alphabetically-first pick rather than a choice the reader
        // made. Clicking a row is the way to insert without typing.
        if self.extension_query.trim().is_empty() {
            return;
        }
        let first = self
            .visible_skills()
            .first()
            .map(|skill| skill.name.clone());
        if let Some(name) = first {
            self.insert_skill(&name, window, cx);
        }
    }

    fn toggle_skill(&mut self, name: &str) {
        let enabled = self
            .snapshot
            .extensions
            .snapshot
            .skills
            .iter()
            .any(|skill| skill.name == name && skill.enabled);
        self.dispatch(DesktopIntent::SetSkillEnabled {
            name: name.to_string(),
            enabled: !enabled,
        });
    }

    fn insert_skill(&mut self, name: &str, window: &mut Window, cx: &mut Context<Self>) {
        self.overlay = None;
        self.overlay_stack.clear();
        self.prompt.update(cx, |prompt, cx| {
            prompt.set_draft_at_end(format!("/skill {name} "), window, cx);
            prompt.focus(window, cx);
        });
        self.slash_overlay = None;
        self.slash_dismissed_for = None;
        cx.notify();
    }

    fn sync_extensions_table(
        &self,
        tab: ExtensionsTab,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let projected = ExtensionTableRows::new(
            self.snapshot.surface.as_ref(),
            &self.snapshot.extensions.snapshot,
            &self.extension_query,
            self.snapshot.language,
        );
        let [mcp_count, skill_count, plugin_count, hook_count] = projected.counts();
        let labels = extensions::table_labels(self.snapshot.language, tab);
        let filters = [
            FilterDefinition::new(
                "mcp",
                extensions::tab_label(ExtensionsTab::Mcp, self.snapshot.language),
                mcp_count,
            )
            .active(tab == ExtensionsTab::Mcp),
            FilterDefinition::new(
                "skills",
                extensions::tab_label(ExtensionsTab::Skills, self.snapshot.language),
                skill_count,
            )
            .active(tab == ExtensionsTab::Skills),
            FilterDefinition::new(
                "plugins",
                extensions::tab_label(ExtensionsTab::Plugins, self.snapshot.language),
                plugin_count,
            )
            .active(tab == ExtensionsTab::Plugins),
            FilterDefinition::new(
                "hooks",
                extensions::tab_label(ExtensionsTab::Hooks, self.snapshot.language),
                hook_count,
            )
            .active(tab == ExtensionsTab::Hooks),
        ];
        let rows = projected.into_rows(tab);
        let has_rows = !rows.is_empty();
        let extension_label = self.text(TextKey::Extensions);
        self.extensions_table.update(cx, |table, cx| {
            table.set_label(extension_label, cx);
            table.set_filter_labels(labels.filters, labels.active, labels.inactive, cx);
            table.set_activation_label(labels.open, cx);
            table.set_empty_label(labels.empty, cx);
            table.set_filters(filters, cx);
            table.set_columns(
                [
                    FilterColumn::new("name", labels.name).fill(1.0),
                    FilterColumn::new("detail", labels.detail).fill(2.0),
                    FilterColumn::new("status", labels.status),
                ],
                window,
                cx,
            );
            table.set_rows(Arc::from(rows), cx);
        });
        has_rows
    }

    fn remember_focus(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(focus) = window.focused(cx) {
            self.focus_restore.remember(focus);
        }
    }

    fn open_overlay(&mut self, overlay: Overlay) {
        if matches!(overlay, Overlay::Extensions(_)) {
            self.extension_manage = false;
            // The filter belongs to the popover, not to the app: reopening it
            // must not show a list silently narrowed by a query the reader
            // typed last time, where `Enter` would insert the only visible
            // row. The manager carries its query in through `Manage` instead.
            self.extension_query.clear();
            self.reset_extension_search_on_open = true;
        }
        if let Some(current) = self.overlay.take() {
            self.overlay_stack.push(current);
        }
        self.overlay = Some(overlay);
        // Keys the entrance animation, so every opening plays it once
        // instead of only the first one for the lifetime of the element.
        self.overlay_epoch = self.overlay_epoch.wrapping_add(1);
        self.overlay_focus_pending = true;
    }

    fn close_overlay(&mut self) {
        if matches!(self.overlay, Some(Overlay::SessionManager)) {
            // The manager's query is controller state, not overlay-local
            // state. Closing the manager must not leave the rail silently
            // filtered behind an empty rail-search field.
            self.dispatch(DesktopIntent::SetSessionQuery(String::new()));
            self.reset_session_search_on_open = true;
        }
        self.overlay = self.overlay_stack.pop();
    }

    /// The overlay's variant as a comparable label.
    ///
    /// `Overlay` carries state that is not `PartialEq`, and a test that asks
    /// "did this command open, switch, or close a surface?" only needs the
    /// shape of the overlay, not its payload.
    #[cfg(test)]
    fn overlay_kind(&self) -> Option<&'static str> {
        self.overlay.as_ref().map(|overlay| match overlay {
            Overlay::CommandCenter => "command-center",
            Overlay::Settings => "settings",
            Overlay::Form(_) => "form",
            Overlay::Reader(_) => "reader",
            Overlay::Subagent(_) => "subagent",
            Overlay::ModelPicker(_) => "model-picker",
            Overlay::Extensions(_) => "extensions",
            Overlay::Hooks => "hooks",
            Overlay::SessionManager => "session-manager",
        })
    }

    fn handle_event(&mut self, event: DesktopEvent, cx: &mut Context<Self>) {
        match event {
            DesktopEvent::Committed(commit) => {
                let old_rows = self.scroller.read(cx).item_count();
                let scrolled_up = self.scroller.read(cx).is_scrolled_up();
                let transcript_changed = commit.sections.contains(SectionMask::TRANSCRIPT)
                    && (commit.snapshot.transcript.len() != self.snapshot.transcript.len()
                        || !commit.dirty_rows.is_empty());
                let running = matches!(
                    commit.snapshot.session.phase,
                    SessionPhase::Running | SessionPhase::Starting | SessionPhase::Opening
                );
                let boundary = commit.revision > self.last_commit_revision.saturating_add(1)
                    || self.snapshot.session.epoch != commit.snapshot.session.epoch;
                self.new_activity = next_new_activity(
                    self.new_activity,
                    scrolled_up,
                    self.snapshot.tail_following,
                    transcript_changed,
                    running,
                    boundary,
                );
                let commit_gap = commit.revision > self.last_commit_revision.saturating_add(1);
                let epoch_changed = self.snapshot.session.epoch != commit.snapshot.session.epoch;
                if epoch_changed {
                    self.transcript_cache.clear_dirty();
                }
                self.transcript_cache
                    .mark_dirty_rows(commit.dirty_rows.iter().copied());
                if commit_gap && !epoch_changed {
                    self.transcript_cache
                        .mark_all_dirty(&commit.snapshot.transcript);
                }
                if epoch_changed {
                    self.submitted_gates.clear();
                }
                if commit.sections.contains(SectionMask::TRANSCRIPT) {
                    self.scroller.update(cx, |state, cx| {
                        let count = commit.snapshot.transcript.len();
                        if epoch_changed {
                            state.reset(count, cx);
                        } else if count > old_rows {
                            state.append(count - old_rows, cx);
                        } else if count < old_rows {
                            state.splice(count..old_rows, 0, cx);
                        } else if commit_gap {
                            if count > 0 {
                                state.remeasure_items(0..count, cx);
                            }
                        } else {
                            for row in commit.dirty_rows.iter() {
                                if let Some(index) = commit
                                    .snapshot
                                    .transcript
                                    .iter()
                                    .position(|candidate| candidate.id == *row)
                                {
                                    state.remeasure_items(index..index + 1, cx);
                                }
                            }
                        }
                    });
                }
                self.last_commit_revision = commit.revision;
                let became_ready = self.snapshot.session.phase != SessionPhase::Ready
                    && commit.snapshot.session.phase == SessionPhase::Ready;
                let appearance_changed = self.snapshot.appearance != commit.snapshot.appearance;
                let theme_changed = self.snapshot.theme != commit.snapshot.theme;
                self.snapshot = commit.snapshot;
                let pending_gates = self.snapshot.pending_gates.len();
                if pending_gates != self.last_badge {
                    self.last_badge = pending_gates;
                    crate::platform::set_dock_badge(pending_gates);
                }
                if became_ready {
                    self.focus_composer_on_ready = true;
                }
                if let Some(Overlay::Form(form)) = &mut self.overlay
                    && form.choice.is_none()
                    && let FormAction::Command(id) = &form.action
                {
                    let choices = choice_values(id.clone(), &self.snapshot);
                    if !choices.is_empty() {
                        form.choice = Some(choices);
                        form.field = None;
                        form.required = false;
                    }
                }
                if appearance_changed
                    || theme_changed
                    || self.snapshot.appearance != self.last_appearance
                    || self.snapshot.theme != self.last_theme
                {
                    self.last_appearance = self.snapshot.appearance;
                    self.last_theme = self.snapshot.theme;
                    theme::apply(self.snapshot.theme, self.snapshot.appearance, None, cx);
                }
                self.sync_prompt_state(cx);
                self.refresh_typed_reader();
                cx.notify();
            }
            DesktopEvent::Voice(event) => {
                use tact_desktop_core::VoiceEvent;
                match event {
                    VoiceEvent::RecordingStarted => {
                        self.voice.listening = true;
                        self.voice.transcribing = false;
                    }
                    VoiceEvent::RecordingStopped | VoiceEvent::Transcribing => {
                        self.voice.listening = false;
                        self.voice.transcribing = true;
                    }
                    VoiceEvent::Transcript(text) => {
                        self.voice.listening = false;
                        self.voice.transcribing = false;
                        self.pending_voice_text = Some(text);
                    }
                    VoiceEvent::Error(message) => {
                        self.voice.listening = false;
                        self.voice.transcribing = false;
                        self.show_toast(
                            Toast {
                                title: self.text(TextKey::VoiceInput).into(),
                                body: message.into(),
                            },
                            false,
                            cx,
                        );
                    }
                    VoiceEvent::Cancelled => {
                        self.voice.listening = false;
                        self.voice.transcribing = false;
                    }
                }
                cx.notify();
            }
            DesktopEvent::Effect(effect) => self.handle_effect(effect, cx),
            DesktopEvent::Fatal(failure) => {
                self.show_toast(
                    Toast {
                        title: self.text(TextKey::TactStopped).into(),
                        body: failure.message.to_string().into(),
                    },
                    false,
                    cx,
                );
            }
        }
    }

    fn handle_effect(&mut self, effect: DesktopEffect, cx: &mut Context<Self>) {
        match effect {
            DesktopEffect::CopyText(text) => {
                cx.write_to_clipboard(gpui::ClipboardItem::new_string(text));
            }
            DesktopEffect::OpenReader(request) => {
                let reference = self.pending_reader.take();
                if let Some(Overlay::Reader(reader)) = &mut self.overlay {
                    reader.title = request.title.to_string().into();
                    reader.markdown = request.markdown.to_string().into();
                    reader.reference = reference;
                    reader.artifact_view = ArtifactView::Preview;
                    reader.diff_table = None;
                    reader.decisions.clear();
                    reader.diff_epoch = 0;
                    reader.diff_applied = 0;
                } else {
                    let mut reader =
                        ReaderState::new(request.title.to_string(), request.markdown.to_string());
                    reader.reference = reference;
                    self.open_overlay(Overlay::Reader(reader));
                }
            }
            DesktopEffect::OpenPath(path) | DesktopEffect::RevealInFinder(path) => {
                cx.open_with_system(&path);
            }
            DesktopEffect::OpenExternal(url) => cx.open_url(url.as_str()),
            DesktopEffect::Notify { title, body } => {
                if self.snapshot.notifications {
                    cx.show_system_notification(gpui::SystemNotification {
                        tag: format!("tact-desktop-{}", self.snapshot.revision).into(),
                        title: title.clone().into(),
                        body: body.clone().into(),
                        actions: Vec::new(),
                    });
                }
                self.show_toast(
                    Toast {
                        title: title.into(),
                        body: body.into(),
                    },
                    true,
                    cx,
                );
            }
            DesktopEffect::SaveTranscript {
                markdown,
                suggested_name,
            } => {
                let receiver = cx.prompt_for_new_path(
                    self.snapshot
                        .project
                        .root
                        .as_deref()
                        .unwrap_or_else(|| std::path::Path::new(".")),
                    Some(&suggested_name),
                );
                let weak = cx.weak_entity();
                cx.spawn(async move |_, cx| {
                    if let Ok(Ok(Some(path))) = receiver.await {
                        let _ = std::fs::write(&path, markdown);
                        let _ = weak.update(cx, |this, cx| {
                            this.show_toast(
                                Toast {
                                    title: this.text(TextKey::TranscriptSaved).into(),
                                    body: path.display().to_string().into(),
                                },
                                false,
                                cx,
                            );
                        });
                    }
                })
                .detach();
            }
            DesktopEffect::WindowCloseRequested => cx.quit(),
        }
        cx.notify();
    }

    fn show_toast(&mut self, toast: Toast, auto_hide: bool, cx: &mut Context<Self>) {
        self.toast = Some(toast);
        self.toast_epoch = self.toast_epoch.wrapping_add(1);
        if auto_hide {
            let epoch = self.toast_epoch;
            let weak = cx.weak_entity();
            cx.spawn(async move |_, cx| {
                cx.background_executor().timer(TOAST_HIDE_DELAY).await;
                let _ = weak.update(cx, |this, cx| {
                    if this.toast_epoch == epoch {
                        this.toast = None;
                        cx.notify();
                    }
                });
            })
            .detach();
        }
        cx.notify();
    }

    #[cfg(feature = "ui-capture")]
    pub(crate) fn snapshot(&self) -> Arc<DesktopSnapshot> {
        self.snapshot.clone()
    }

    #[cfg(any(test, feature = "ui-capture"))]
    pub(crate) fn set_snapshot_for_capture(
        &mut self,
        snapshot: Arc<DesktopSnapshot>,
        cx: &mut Context<Self>,
    ) {
        self.snapshot = snapshot;
        self.transcript_cache.clear_rows();
        let count = self.snapshot.transcript.len();
        self.scroller.update(cx, |state, cx| state.reset(count, cx));
        self.sync_prompt_state(cx);
        cx.notify();
    }

    #[cfg(feature = "ui-capture")]
    pub(crate) fn capture_open_command_center(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.open_command_center(window, cx);
    }

    #[cfg(feature = "ui-capture")]
    pub(crate) fn capture_open_settings(&mut self) {
        self.open_overlay(Overlay::Settings);
    }

    #[cfg(feature = "ui-capture")]
    pub(crate) fn capture_open_session_manager(&mut self) {
        self.open_overlay(Overlay::SessionManager);
    }

    #[cfg(feature = "ui-capture")]
    pub(crate) fn capture_open_extensions(&mut self, tab: ExtensionsTab) {
        self.open_overlay(Overlay::Extensions(tab));
    }

    #[cfg(feature = "ui-capture")]
    pub(crate) fn capture_scroll_to(&mut self, index: usize, cx: &mut Context<Self>) {
        self.scroller
            .update(cx, |state, cx| state.scroll_to_item(index, cx));
        cx.notify();
    }

    #[cfg(feature = "ui-capture")]
    pub(crate) fn capture_show_reader(
        &mut self,
        request: tact_desktop_core::ReaderRequest,
        cx: &mut Context<Self>,
    ) {
        self.handle_effect(DesktopEffect::OpenReader(request), cx);
    }

    #[cfg(feature = "ui-capture")]
    pub(crate) fn capture_show_transcript_reader(
        &mut self,
        reference: ReaderRef,
        cx: &mut Context<Self>,
    ) {
        let request = self.transcript_reader_request(&reference);
        self.pending_reader = Some(reference);
        self.handle_effect(DesktopEffect::OpenReader(request), cx);
    }

    #[cfg(test)]
    fn open_transcript_reader_for_test(&mut self, reference: ReaderRef, cx: &mut Context<Self>) {
        let request = self.transcript_reader_request(&reference);
        self.pending_reader = Some(reference);
        self.handle_effect(DesktopEffect::OpenReader(request), cx);
    }

    /// Builds a transcript reader without going through the controller.
    ///
    /// The capture harness renders readers for seeded rows, so it needs the
    /// same title and body the controller would have produced.
    #[cfg(any(test, feature = "ui-capture"))]
    fn transcript_reader_request(&self, reference: &ReaderRef) -> tact_desktop_core::ReaderRequest {
        let (title, markdown) = match reference {
            ReaderRef::ToolOutput(row) => self
                .tool_row(*row)
                .map(|tool| {
                    (
                        tool.name.to_string(),
                        tool.output
                            .detail
                            .as_deref()
                            .unwrap_or_default()
                            .to_string(),
                    )
                })
                .unwrap_or_else(|| ("Reader".to_string(), String::new())),
            ReaderRef::Diff(row) => self
                .diff_row_patch(*row)
                .map(|patch| {
                    let path = self
                        .snapshot
                        .transcript
                        .iter()
                        .find_map(|item| match &item.body {
                            RowBody::Diff(diff) if item.id == *row => {
                                diff.path.as_deref().map(str::to_string)
                            }
                            _ => None,
                        })
                        .unwrap_or_else(|| "Diff".to_string());
                    (path, patch.to_string())
                })
                .unwrap_or_else(|| ("Diff".to_string(), String::new())),
            ReaderRef::Thinking(row) => self
                .snapshot
                .transcript
                .iter()
                .find_map(|item| match &item.body {
                    RowBody::Thinking(thinking) if item.id == *row => {
                        Some(("Thinking".to_string(), thinking.markdown.to_string()))
                    }
                    _ => None,
                })
                .unwrap_or_else(|| ("Thinking".to_string(), String::new())),
            _ => ("Reader".to_string(), String::new()),
        };
        tact_desktop_core::ReaderRequest {
            title: title.into(),
            markdown: markdown.into(),
        }
    }

    #[cfg(feature = "ui-capture")]
    pub(crate) fn capture_expand_thinking(&mut self, row: RowId, cx: &mut Context<Self>) {
        let session_id = self.transcript_session_id();
        self.transcript_cache
            .set_thinking_expanded(&session_id, row, true);
        self.transcript_cache.mark_dirty(row);
        cx.notify();
    }

    #[cfg(feature = "ui-capture")]
    pub(crate) fn capture_open_hooks(&mut self) {
        self.open_overlay(Overlay::Hooks);
    }

    #[cfg(feature = "ui-capture")]
    pub(crate) fn capture_open_subagent(&mut self, id: &str) {
        self.open_overlay(Overlay::Subagent(id.to_string()));
    }

    #[cfg(feature = "ui-capture")]
    pub(crate) fn capture_open_extensions_manager(&mut self, tab: ExtensionsTab) {
        self.open_overlay(Overlay::Extensions(tab));
        self.extension_manage = true;
    }

    #[cfg(feature = "ui-capture")]
    pub(crate) fn capture_insert_skill(
        &mut self,
        name: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.insert_skill(name, window, cx);
    }

    #[cfg(feature = "ui-capture")]
    pub(crate) fn capture_filter_extensions(
        &mut self,
        query: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.extension_query = query.to_string();
        self.extension_search.update(cx, |input, cx| {
            input.set_value(query, window, cx);
            input.focus(window, cx);
        });
    }

    #[cfg(feature = "ui-capture")]
    pub(crate) fn capture_prompt_draft(&self, cx: &gpui::App) -> String {
        self.prompt.read(cx).draft(cx).to_string()
    }

    #[cfg(feature = "ui-capture")]
    pub(crate) fn capture_overlay_open(&self) -> bool {
        self.overlay.is_some()
    }

    #[cfg(feature = "ui-capture")]
    pub(crate) fn capture_extension_manage(&self) -> bool {
        self.extension_manage
    }

    #[cfg(feature = "ui-capture")]
    pub(crate) fn capture_open_background(&mut self, cx: &mut Context<Self>) {
        self.select_inspector(InspectorTab::Background, cx);
    }

    #[cfg(feature = "ui-capture")]
    pub(crate) fn capture_open_model_picker(&mut self, id: SettingId, cx: &mut Context<Self>) {
        self.open_model_picker(id, cx);
    }

    #[cfg(feature = "ui-capture")]
    pub(crate) fn capture_open_setting_form(
        &mut self,
        id: SettingId,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.open_setting_form(id, window, cx);
    }

    #[cfg(feature = "ui-capture")]
    pub(crate) fn capture_open_reader(&mut self, kind: ReaderKind) {
        let title = match kind {
            ReaderKind::SystemPrompt => self.text(TextKey::SystemPrompt),
            ReaderKind::Stats => self.text(TextKey::SessionStatistics),
            ReaderKind::History => self.text(TextKey::TaskHistory),
            ReaderKind::TasksDag => self.text(TextKey::Tasks),
            ReaderKind::Balance => self.text(TextKey::Balance),
        };
        self.open_typed_reader(kind, title);
        self.refresh_typed_reader();
    }

    #[cfg(feature = "ui-capture")]
    pub(crate) fn capture_open_slash(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.prompt
            .update(cx, |prompt, cx| prompt.set_draft("/", window, cx));
        self.refresh_slash_overlay("/", cx);
    }

    #[cfg(feature = "ui-capture")]
    pub(crate) fn capture_reset_composer(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.dismiss_slash_overlay(cx);
        self.prompt
            .update(cx, |prompt, cx| prompt.set_draft("", window, cx));
        cx.notify();
    }

    #[cfg(feature = "ui-capture")]
    pub(crate) fn capture_attach_image(&mut self, path: PathBuf, cx: &mut Context<Self>) {
        self.attachments.push(path);
        self.sync_prompt_attachments(cx);
    }

    #[cfg(feature = "ui-capture")]
    pub(crate) fn capture_clear_attachments(&mut self, cx: &mut Context<Self>) {
        self.attachments.clear();
        self.sync_prompt_attachments(cx);
    }

    #[cfg(feature = "ui-capture")]
    pub(crate) fn capture_set_inspector(&mut self, tab: InspectorTab, cx: &mut Context<Self>) {
        let mut snapshot = (*self.snapshot).clone();
        snapshot.inspector.tab = tab;
        self.snapshot = Arc::new(snapshot);
        self.right_visible = true;
        cx.notify();
    }

    /// Switch the run room's page for the capture harness.
    #[cfg(any(test, feature = "ui-capture"))]
    pub(crate) fn capture_set_run_tab(&mut self, tab: RunTab, cx: &mut Context<Self>) {
        self.select_run_tab(tab, cx);
    }

    /// Turn the ledger's live filter on for the capture harness.
    #[cfg(any(test, feature = "ui-capture"))]
    pub(crate) fn capture_set_trajectory_query(
        &mut self,
        query: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.trajectory_search
            .update(cx, |input, cx| input.set_value(query, window, cx));
        self.set_trajectory_query(query.to_string(), window, cx);
    }

    /// Select one ledger record for the capture harness.
    #[cfg(any(test, feature = "ui-capture"))]
    pub(crate) fn capture_select_trajectory_record(
        &mut self,
        id: TrajectoryRecordId,
        cx: &mut Context<Self>,
    ) {
        self.select_trajectory_record(id, cx);
    }

    /// Expand the sticky strip for a capture, so the grouped task list is
    /// reviewable rather than only its collapsed header.
    ///
    /// Capture-only: the strip's grouping is asserted through
    /// `debug_bounds` in `root::tests`, so a test build has no caller.
    #[cfg(feature = "ui-capture")]
    pub(crate) fn capture_set_sticky_tasks_collapsed(
        &mut self,
        collapsed: bool,
        cx: &mut Context<Self>,
    ) {
        self.sticky_tasks_collapsed = collapsed;
        cx.notify();
    }

    /// Record a capture-facing detail-tab switch.
    #[cfg(any(test, feature = "ui-capture"))]
    pub(crate) fn capture_set_trajectory_tab(
        &mut self,
        tab: TrajectoryDetailTab,
        cx: &mut Context<Self>,
    ) {
        self.trajectory_pane.set_tab(tab);
        cx.notify();
    }

    #[cfg(feature = "ui-capture")]
    pub(crate) fn capture_close_overlay(&mut self, cx: &mut Context<Self>) {
        self.overlay = None;
        self.overlay_stack.clear();
        self.focus_restore.clear();
        self.focus_restore_pending = false;
        self.right_visible = false;
        cx.notify();
    }

    fn sync_prompt_state(&mut self, cx: &mut Context<Self>) {
        let project_root = self.snapshot.project.root.clone();
        if project_root != self.mentions_root {
            self.mentions_root = project_root;
            self.prompt_mentions = self.workspace_mentions();
        }
        let mentions = self.prompt_mentions.clone();
        let current_model = self
            .snapshot
            .composer
            .model
            .as_ref()
            .is_empty()
            .then(|| self.snapshot.runtime.model.as_deref())
            .flatten()
            .unwrap_or(self.snapshot.composer.model.as_ref());
        let models: Vec<PromptModel> = if self.snapshot.composer.models.is_empty() {
            if current_model.is_empty() {
                Vec::new()
            } else {
                vec![current_model.to_string()]
            }
        } else {
            self.snapshot
                .composer
                .models
                .iter()
                .map(ToString::to_string)
                .collect()
        }
        .into_iter()
        .map(|model| {
            PromptModel::new(model.clone(), model)
                .context_window(self.snapshot.runtime.usage.context_window.unwrap_or(0) as u64)
        })
        .collect();
        let running = matches!(
            self.snapshot.session.phase,
            SessionPhase::Running | SessionPhase::Starting | SessionPhase::Opening
        );
        // In steer mode Enter injects the prompt into the live run, so the
        // footer says what Enter does instead of only how to stop.
        let steer = self.snapshot.prompt_queue == tact_desktop_core::PromptQueueMode::Steer;
        let footer_status: Option<SharedString> = running.then(|| {
            SharedString::from(self.text(if steer {
                TextKey::RunningSteersEscInterrupts
            } else {
                TextKey::RunningEscInterrupts
            }))
        });
        let follow_ups = self
            .snapshot
            .composer
            .suggestions
            .iter()
            .map(|text| SharedString::from(text.to_string()))
            .collect::<Vec<_>>();
        self.prompt.update(cx, |prompt, cx| {
            prompt.set_models(models, cx);
            if !current_model.is_empty() {
                prompt.set_selected_model(current_model.to_string(), cx);
            }
            prompt.set_progress(
                if running {
                    ProgressState::Running
                } else {
                    ProgressState::Pending
                },
                cx,
            );
            prompt.set_progress_visible(false, cx);
            prompt.set_footer_status(footer_status, cx);
            prompt.set_submit(PromptSubmit::Plane, cx);
            prompt.set_mentions(mentions, cx);
            prompt.set_follow_ups(follow_ups, cx);
        });
        self.sync_prompt_commands(cx);
    }

    fn workspace_mentions(&self) -> Vec<PromptMention> {
        let Some(root) = self.snapshot.project.root.as_ref() else {
            return Vec::new();
        };
        fn walk(root: &std::path::Path, dir: &std::path::Path, output: &mut Vec<PromptMention>) {
            let Ok(entries) = std::fs::read_dir(dir) else {
                return;
            };
            for entry in entries.flatten() {
                let path = entry.path();
                let name = entry.file_name();
                let name = name.to_string_lossy();
                if path.is_dir() {
                    if matches!(name.as_ref(), ".git" | "target" | ".tact" | "node_modules") {
                        continue;
                    }
                    walk(root, &path, output);
                } else if let Ok(relative) = path.strip_prefix(root) {
                    output.push(PromptMention::new(
                        path.display().to_string(),
                        relative.display().to_string(),
                    ));
                }
            }
        }
        let mut output = Vec::new();
        walk(root, root, &mut output);
        output
    }

    fn refresh_workspace_mentions(&mut self, cx: &mut Context<Self>) {
        self.prompt_mentions = self.workspace_mentions();
        let mentions = self.prompt_mentions.clone();
        self.prompt.update(cx, |prompt, cx| {
            prompt.set_mentions(mentions, cx);
        });
    }

    fn sync_prompt_commands(&mut self, cx: &mut Context<Self>) {
        let commands = Vec::<PromptCommand>::new();
        self.prompt.update(cx, |prompt, cx| {
            prompt.set_commands(commands, cx);
        });
    }

    fn on_prompt_event(
        &mut self,
        prompt: &Entity<PromptBar>,
        event: &PromptBarEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match event {
            PromptBarEvent::Submit { submission, .. } => {
                // The reader is sending the next prompt, so the previous
                // turn's chips are stale before the host even acknowledges
                // the submit. Clearing here avoids a frame where they sit
                // above an empty composer.
                prompt.update(cx, |prompt, cx| prompt.set_follow_ups(Vec::new(), cx));
                let text = submission.text().trim().to_string();
                if text.starts_with('/') {
                    self.execute_slash_text(&text, window, cx);
                } else if !text.is_empty() {
                    self.dispatch(DesktopIntent::Submit(Submission {
                        text,
                        attachments: self.attachments(),
                        model: submission.model_id().map(ToString::to_string),
                        permission_mode: None,
                    }));
                }
                prompt.update(cx, |prompt, cx| prompt.set_draft("", window, cx));
                // The attachment strip belongs to the submission that just
                // left: leaving the chips behind would attach the same image
                // to the next prompt as well, and the user has no signal that
                // it is still armed.
                self.attachments.clear();
                self.sync_prompt_attachments(cx);
                self.history_cursor = None;
                self.slash_overlay = None;
                self.slash_dismissed_for = None;
            }
            PromptBarEvent::CancelRequested { .. } => {
                self.dispatch(DesktopIntent::CancelRun);
            }
            PromptBarEvent::CommandSelected { command_id, .. } => {
                if let Some(command) = find_command(command_id.as_ref()) {
                    if !command.children.is_empty() {
                        let path = format!("/{} ", command.path.join(" "));
                        prompt.update(cx, |prompt, cx| prompt.set_draft(path, window, cx));
                        self.sync_nested_commands(&command.id, window, cx);
                        prompt.update(cx, |prompt, cx| prompt.focus(window, cx));
                    } else if command.args.is_empty() {
                        prompt.update(cx, |prompt, cx| prompt.set_draft("", window, cx));
                        self.execute_command(
                            command.id.clone(),
                            CommandArguments::default(),
                            window,
                            cx,
                        );
                    } else {
                        self.remember_focus(window, cx);
                        self.open_form(command, window, cx);
                    }
                }
            }
            PromptBarEvent::DraftChanged { draft, .. } => {
                let draft = draft.to_string();
                if draft.contains('@') {
                    self.refresh_workspace_mentions(cx);
                }
                self.refresh_slash_overlay(&draft, cx);
            }
            PromptBarEvent::AttachRequested { .. } => self.pick_attachments(cx),
            PromptBarEvent::ImagePasted { path, .. } => {
                if !self.attachments.contains(path) {
                    self.attachments.push(path.clone());
                    self.sync_prompt_attachments(cx);
                }
            }
            PromptBarEvent::AttachmentRemoved { attachment_id, .. } => {
                self.attachments
                    .retain(|path| path.display().to_string() != attachment_id.as_ref());
                self.sync_prompt_attachments(cx);
            }
            PromptBarEvent::MentionSelected { .. } => {}
            PromptBarEvent::ModelChanged { model_id, .. } => {
                self.dispatch(DesktopIntent::SetSetting {
                    id: SettingId::Model,
                    value: SettingValue::Text(model_id.to_string()),
                });
            }
            PromptBarEvent::EnhanceRequested { .. } => {
                self.show_toast(
                    Toast {
                        title: self.text(TextKey::PromptEnhancement).into(),
                        body: self.text(TextKey::PromptEnhancementUnavailable).into(),
                    },
                    false,
                    cx,
                );
            }
        }
    }

    fn submit_composer_draft(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let text = self.prompt.read(cx).draft(cx).trim().to_string();
        if text.is_empty() {
            return;
        }
        if text.starts_with('/') {
            self.execute_slash_text(&text, window, cx);
        } else {
            self.history_cursor = None;
            self.dispatch(DesktopIntent::Submit(Submission {
                text,
                attachments: self.attachments(),
                model: None,
                permission_mode: None,
            }));
        }
        self.prompt
            .update(cx, |prompt, cx| prompt.set_draft("", window, cx));
        self.slash_overlay = None;
        self.slash_dismissed_for = None;
    }

    fn steer_composer_draft(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let text = self.prompt.read(cx).draft(cx).trim().to_string();
        if text.is_empty() {
            return;
        }
        if text.starts_with('/') {
            self.execute_slash_text(&text, window, cx);
        } else {
            self.history_cursor = None;
            self.dispatch(DesktopIntent::Steer(Submission {
                text,
                attachments: self.attachments(),
                model: None,
                permission_mode: None,
            }));
        }
        self.prompt
            .update(cx, |prompt, cx| prompt.set_draft("", window, cx));
        self.attachments.clear();
        self.sync_prompt_attachments(cx);
        self.slash_overlay = None;
        self.slash_dismissed_for = None;
    }

    fn sync_nested_commands(
        &mut self,
        parent: &CommandId,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let commands = tact_catalog::builtins()
            .children(parent)
            .map(|entry| {
                PromptCommand::new(
                    command_key(&entry.id),
                    entry.path.last().cloned().unwrap_or_default(),
                )
                .description(entry.description.get(self.snapshot.language).to_string())
            })
            .collect::<Vec<_>>();
        self.prompt.update(cx, |prompt, cx| {
            prompt.set_commands(commands, cx);
        });
        let _ = window;
    }

    fn refresh_slash_overlay(&mut self, draft: &str, cx: &mut Context<Self>) {
        if !draft.starts_with('/') || draft.contains(['\n', '\r']) {
            self.slash_dismissed_for = None;
            if self.slash_overlay.take().is_some() {
                cx.notify();
            }
            return;
        }
        if self.slash_dismissed_for.as_deref() == Some(draft) {
            if self.slash_overlay.take().is_some() {
                cx.notify();
            }
            return;
        }
        let availability = self.command_availability();
        let skills = self
            .snapshot
            .extensions
            .snapshot
            .skills
            .iter()
            .map(|skill| {
                let detail = if skill.enabled {
                    skill.description.clone()
                } else {
                    format!(
                        "{} · {}",
                        skill.description,
                        match self.snapshot.language {
                            tact_catalog::CatalogLocale::En => "disabled",
                            tact_catalog::CatalogLocale::Zh => "已禁用",
                        }
                    )
                };
                (skill.name.clone(), detail)
            })
            .collect::<Vec<_>>();
        let mut suggestions = crate::ui::slash_overlay::command_candidates(
            draft,
            self.snapshot.language,
            availability,
            &skills,
        )
        .into_iter()
        .map(|candidate| SlashSuggestion {
            title: candidate.title,
            detail: candidate.detail,
            insertion: candidate.insertion,
            has_children: candidate.has_children,
        })
        .collect::<Vec<_>>();
        if suggestions.is_empty()
            && let Some((descriptor, args)) = crate::ui::slash_overlay::resolve(draft)
            && descriptor.children.is_empty()
            && !descriptor.args.is_empty()
            && args.tokens.len() <= 1
            && is_enabled(descriptor, availability)
        {
            let trailing_space = draft.ends_with(char::is_whitespace);
            let fragment = if trailing_space {
                ""
            } else {
                args.tokens.first().map(String::as_str).unwrap_or("")
            };
            let path = descriptor.path.join(" ");
            for (label, value) in choice_values(descriptor.id.clone(), &self.snapshot) {
                let score = tact_catalog::fuzzy_score(fragment, &label)
                    .or_else(|| tact_catalog::fuzzy_score(fragment, &value));
                if score.is_none() {
                    continue;
                }
                suggestions.push(SlashSuggestion {
                    title: label,
                    detail: path.clone(),
                    insertion: format!("/{path} {value}"),
                    has_children: false,
                });
            }
        }
        let previous = self
            .slash_overlay
            .as_ref()
            .and_then(|overlay| overlay.suggestions.get(overlay.active))
            .map(|suggestion| suggestion.insertion.as_str());
        let active = previous
            .and_then(|previous| {
                suggestions
                    .iter()
                    .position(|suggestion| suggestion.insertion == previous)
            })
            .unwrap_or(0);
        self.slash_overlay = (!suggestions.is_empty()).then_some(SlashOverlayState {
            suggestions,
            active,
        });
        cx.notify();
    }

    fn move_slash_selection(&mut self, delta: isize, cx: &mut Context<Self>) {
        let Some(overlay) = self.slash_overlay.as_mut() else {
            return;
        };
        if overlay.suggestions.is_empty() {
            return;
        }
        let len = overlay.suggestions.len();
        overlay.active = if delta < 0 {
            overlay.active.checked_sub(1).unwrap_or(len - 1)
        } else {
            (overlay.active + 1) % len
        };
        cx.notify();
    }

    fn accept_slash_suggestion(
        &mut self,
        execute: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(suggestion) = self
            .slash_overlay
            .as_ref()
            .and_then(|overlay| overlay.suggestions.get(overlay.active))
            .cloned()
        else {
            if execute {
                let draft = self.prompt.read(cx).draft(cx).to_string();
                self.slash_overlay = None;
                self.execute_slash_text(&draft, window, cx);
            }
            return;
        };
        self.prompt.update(cx, |prompt, cx| {
            prompt.set_draft_at_end(suggestion.insertion.clone(), window, cx);
            prompt.focus(window, cx);
        });
        self.refresh_slash_overlay(&suggestion.insertion, cx);
        let executable_parent = suggestion.insertion.trim() == "/goal list";
        if execute && (!suggestion.has_children || executable_parent) {
            self.slash_overlay = None;
            if executable_parent {
                self.execute_command(
                    CommandId::BuiltinPath {
                        root: BuiltinCommand::Goal,
                        path: vec!["goal", "list"],
                    },
                    CommandArguments::default(),
                    window,
                    cx,
                );
            } else {
                self.execute_slash_text(&suggestion.insertion, window, cx);
            }
        }
    }

    fn dismiss_slash_overlay(&mut self, cx: &mut Context<Self>) {
        if self.slash_overlay.is_none() {
            return;
        }
        self.slash_dismissed_for = Some(self.prompt.read(cx).draft(cx).to_string());
        self.slash_overlay = None;
        cx.notify();
    }

    fn handle_intercepted_key(
        &mut self,
        key: &str,
        shift: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        if self.overlay.is_none() && self.slash_overlay.is_some() {
            match key {
                "down" => self.move_slash_selection(1, cx),
                "up" => self.move_slash_selection(-1, cx),
                "tab" if shift => self.move_slash_selection(-1, cx),
                "tab" => self.accept_slash_suggestion(false, window, cx),
                "enter" if !shift => self.accept_slash_suggestion(true, window, cx),
                "escape" => {
                    self.dismiss_slash_overlay(cx);
                    self.prompt
                        .update(cx, |prompt, cx| prompt.focus(window, cx));
                }
                _ => return false,
            }
            return true;
        }
        if self.overlay.is_none() && self.slash_overlay.is_none() {
            let history_len = self.snapshot.composer.history.len();
            let draft_empty = self.prompt.read(cx).draft(cx).is_empty();
            match key {
                "up" if history_len > 0 && (self.history_cursor.is_some() || draft_empty) => {
                    let next = self
                        .history_cursor
                        .map(|cursor| (cursor + 1).min(history_len - 1))
                        .unwrap_or(0);
                    self.history_cursor = Some(next);
                    let entry = self.snapshot.composer.history[next].to_string();
                    self.prompt
                        .update(cx, |prompt, cx| prompt.set_draft(entry, window, cx));
                    cx.notify();
                    return true;
                }
                "down" if self.history_cursor.is_some() => {
                    let cursor = self.history_cursor.unwrap_or(0);
                    if cursor == 0 {
                        self.history_cursor = None;
                        self.prompt
                            .update(cx, |prompt, cx| prompt.set_draft("", window, cx));
                    } else {
                        self.history_cursor = Some(cursor - 1);
                        let entry = self.snapshot.composer.history[cursor - 1].to_string();
                        self.prompt
                            .update(cx, |prompt, cx| prompt.set_draft(entry, window, cx));
                    }
                    cx.notify();
                    return true;
                }
                "escape" if self.history_cursor.is_some() => {
                    self.history_cursor = None;
                    self.prompt
                        .update(cx, |prompt, cx| prompt.set_draft("", window, cx));
                    cx.notify();
                    return true;
                }
                _ => {}
            }
        }
        if matches!(self.overlay, Some(Overlay::ModelPicker(_))) {
            match key {
                "down" => {
                    let count = self.model_picker_len();
                    if count > 0 {
                        self.model_picker_cursor = (self.model_picker_cursor + 1) % count;
                        self.reveal_model_cursor(cx);
                        cx.notify();
                    }
                    return true;
                }
                "up" => {
                    let count = self.model_picker_len();
                    if count > 0 {
                        self.model_picker_cursor =
                            self.model_picker_cursor.checked_sub(1).unwrap_or(count - 1);
                        self.reveal_model_cursor(cx);
                        cx.notify();
                    }
                    return true;
                }
                "enter" if !shift => {
                    self.activate_model_picker(window, cx);
                    return true;
                }
                "escape" => {
                    self.close_overlay();
                    self.restore_focus(window, cx);
                    cx.notify();
                    return true;
                }
                _ => {}
            }
        }
        false
    }

    fn execute_slash_text(&mut self, text: &str, window: &mut Window, cx: &mut Context<Self>) {
        let Some((descriptor, args)) = crate::ui::slash_overlay::resolve(text) else {
            let body = text.trim().strip_prefix('/').unwrap_or_default();
            let mut tokens = body.split_whitespace();
            let Some(name) = tokens.next() else {
                return;
            };
            if self
                .snapshot
                .extensions
                .snapshot
                .skills
                .iter()
                .any(|skill| skill.name == name)
            {
                self.execute_command(
                    CommandId::DynamicSkill(name.to_string()),
                    CommandArguments {
                        tokens: tokens.map(ToOwned::to_owned).collect(),
                    },
                    window,
                    cx,
                );
            }
            return;
        };
        let tokens = args.tokens;
        if descriptor.children.is_empty() {
            let required_args = descriptor
                .args
                .iter()
                .filter(|argument| argument.required)
                .count();
            if tokens.len() < required_args {
                if matches!(
                    &descriptor.id,
                    CommandId::BuiltinPath {
                        root: BuiltinCommand::Goal,
                        path,
                    } if matches!(path.as_slice(), ["goal", "steer" | "accept"])
                ) {
                    self.execute_command(
                        descriptor.id.clone(),
                        CommandArguments { tokens },
                        window,
                        cx,
                    );
                } else {
                    self.remember_focus(window, cx);
                    self.open_form(descriptor, window, cx);
                }
                return;
            }
            self.execute_command(
                descriptor.id.clone(),
                CommandArguments { tokens },
                window,
                cx,
            );
            self.prompt
                .update(cx, |prompt, cx| prompt.set_draft("", window, cx));
            return;
        }
        if tokens.is_empty() {
            self.remember_focus(window, cx);
            self.open_form(descriptor, window, cx);
            return;
        }
        let mut skill_tokens = descriptor.path.iter().skip(1).cloned().collect::<Vec<_>>();
        skill_tokens.extend(tokens);
        if descriptor.id == CommandId::Builtin(BuiltinCommand::Skill) && !skill_tokens.is_empty() {
            self.execute_command(
                CommandId::Builtin(BuiltinCommand::Skill),
                CommandArguments {
                    tokens: skill_tokens,
                },
                window,
                cx,
            );
            self.prompt
                .update(cx, |prompt, cx| prompt.set_draft("", window, cx));
            return;
        }
        self.show_toast(
            Toast {
                title: self.text(TextKey::UnknownCommand).into(),
                body: text.to_string().into(),
            },
            false,
            cx,
        );
    }

    fn execute_command(
        &mut self,
        id: CommandId,
        args: CommandArguments,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let availability = self.command_availability();
        if let Some(descriptor) = tact_catalog::builtins().get(&id)
            && !is_enabled(descriptor, availability)
        {
            self.show_toast(
                Toast {
                    title: self.text(TextKey::CommandUnavailable).into(),
                    body: descriptor.description.get(self.snapshot.language).into(),
                },
                false,
                cx,
            );
            return;
        }
        self.remember_focus(window, cx);
        self.remember_command(id.clone());
        match id.clone() {
            CommandId::Builtin(BuiltinCommand::ViewSystemPrompt) => {
                self.open_typed_reader(ReaderKind::SystemPrompt, self.text(TextKey::SystemPrompt));
                self.dispatch(DesktopIntent::InvokeCommand { id, args });
            }
            CommandId::Builtin(BuiltinCommand::Stats) => {
                self.open_typed_reader(ReaderKind::Stats, self.text(TextKey::SessionStatistics));
                self.dispatch(DesktopIntent::InvokeCommand { id, args });
            }
            CommandId::Builtin(BuiltinCommand::History) => {
                self.open_typed_reader(ReaderKind::History, self.text(TextKey::TaskHistory));
                self.dispatch(DesktopIntent::InvokeCommand { id, args });
            }
            CommandId::Builtin(BuiltinCommand::TasksDag) => {
                self.open_typed_reader(ReaderKind::TasksDag, self.text(TextKey::Tasks));
                self.dispatch(DesktopIntent::InvokeCommand { id, args });
            }
            CommandId::Builtin(BuiltinCommand::Balance) => {
                self.open_typed_reader(ReaderKind::Balance, self.text(TextKey::Balance));
                self.dispatch(DesktopIntent::InvokeCommand { id, args });
            }
            CommandId::Builtin(BuiltinCommand::ModelSubagent) => {
                if let Some(model) = args.tokens.first() {
                    self.dispatch(DesktopIntent::SetSetting {
                        id: SettingId::SubagentModel,
                        value: SettingValue::Text(model.clone()),
                    });
                } else {
                    self.open_model_picker(SettingId::SubagentModel, cx);
                }
            }
            CommandId::Builtin(BuiltinCommand::Model) => {
                if let Some(model) = args.tokens.first() {
                    self.dispatch(DesktopIntent::SetSetting {
                        id: SettingId::Model,
                        value: SettingValue::Text(model.clone()),
                    });
                } else {
                    self.open_model_picker(SettingId::Model, cx);
                }
            }
            CommandId::Builtin(BuiltinCommand::Permission) => {
                if let Some(mode) = args.tokens.first() {
                    self.dispatch(DesktopIntent::SetSetting {
                        id: SettingId::PermissionMode,
                        value: SettingValue::Choice(mode.clone()),
                    });
                } else {
                    self.open_setting_form(SettingId::PermissionMode, window, cx);
                }
            }
            CommandId::Builtin(
                command @ (BuiltinCommand::Mcp
                | BuiltinCommand::Skill
                | BuiltinCommand::Plugin
                | BuiltinCommand::Hooks),
            ) => {
                if matches!(command, BuiltinCommand::Hooks) {
                    self.open_overlay(Overlay::Hooks);
                    self.dispatch(DesktopIntent::InvokeCommand {
                        id: id.clone(),
                        args: args.clone(),
                    });
                    self.refresh_hooks_surface();
                    cx.notify();
                    return;
                } else {
                    self.open_overlay(Overlay::Extensions(match command {
                        BuiltinCommand::Mcp => ExtensionsTab::Mcp,
                        BuiltinCommand::Skill => ExtensionsTab::Skills,
                        BuiltinCommand::Plugin => ExtensionsTab::Plugins,
                        _ => ExtensionsTab::Mcp,
                    }));
                }
                self.dispatch(DesktopIntent::InvokeCommand { id, args });
            }
            CommandId::Setting(id) => {
                if matches!(id, SettingId::Model | SettingId::SubagentModel) {
                    self.open_model_picker(id, cx);
                } else {
                    self.open_setting_form(id, window, cx);
                }
            }
            CommandId::Composer(action) => match action {
                tact_catalog::ComposerAction::MentionFile => self.pick_files(cx),
                tact_catalog::ComposerAction::AttachImage => self.pick_attachments(cx),
                tact_catalog::ComposerAction::Voice => {
                    self.show_toast(
                        Toast {
                            title: self.text(TextKey::VoiceInput).into(),
                            body: self.text(TextKey::VoiceInputUnavailable).into(),
                        },
                        false,
                        cx,
                    );
                }
                tact_catalog::ComposerAction::Queue => {
                    let draft = self.prompt.read(cx).draft(cx).to_string();
                    if !draft.trim().is_empty() {
                        self.dispatch(DesktopIntent::Queue(Submission {
                            text: draft.trim().to_string(),
                            attachments: self.attachments(),
                            model: None,
                            permission_mode: None,
                        }));
                        self.prompt
                            .update(cx, |prompt, cx| prompt.set_draft("", window, cx));
                    }
                }
                tact_catalog::ComposerAction::Steer => {
                    self.steer_composer_draft(window, cx);
                }
                tact_catalog::ComposerAction::Stop => self.dispatch(DesktopIntent::CancelRun),
                tact_catalog::ComposerAction::Compact => {
                    self.dispatch(DesktopIntent::InvokeCommand { id, args });
                }
                tact_catalog::ComposerAction::SessionActions => {
                    self.remember_focus(window, cx);
                    self.session_project_filter = self.snapshot.project.id.clone();
                    self.session_search.update(cx, |input, cx| {
                        input.focus(window, cx);
                    });
                    self.open_overlay(Overlay::SessionManager);
                    self.overlay_focus_pending = false;
                }
            },
            CommandId::Cli(tact_catalog::CliEntry::ListSessions) => {
                self.dispatch(DesktopIntent::SetSessionFilter(ArchiveFilter::All));
                self.left_visible = true;
            }
            CommandId::Cli(tact_catalog::CliEntry::ResumeLast) => {
                self.dispatch(DesktopIntent::ResumeLast)
            }
            CommandId::Cli(
                tact_catalog::CliEntry::PluginList
                | tact_catalog::CliEntry::PluginInstall
                | tact_catalog::CliEntry::PluginUninstall
                | tact_catalog::CliEntry::PluginUpdate
                | tact_catalog::CliEntry::PluginReload
                | tact_catalog::CliEntry::MarketplaceAdd
                | tact_catalog::CliEntry::MarketplaceList
                | tact_catalog::CliEntry::MarketplaceUpdate
                | tact_catalog::CliEntry::MarketplaceRemove,
            ) => {
                self.open_overlay(Overlay::Extensions(ExtensionsTab::Plugins));
                self.dispatch(DesktopIntent::InvokeCommand { id, args });
            }
            CommandId::Cli(
                tact_catalog::CliEntry::McpList
                | tact_catalog::CliEntry::McpGet
                | tact_catalog::CliEntry::McpRemove
                | tact_catalog::CliEntry::McpLogin
                | tact_catalog::CliEntry::McpLogout,
            ) => {
                self.open_overlay(Overlay::Extensions(ExtensionsTab::Mcp));
                self.dispatch(DesktopIntent::InvokeCommand { id, args });
            }
            CommandId::Cli(tact_catalog::CliEntry::McpAdd) => {
                self.open_overlay(Overlay::Extensions(ExtensionsTab::Mcp));
                if args.tokens.len() > 1 {
                    self.dispatch(DesktopIntent::InvokeCommand {
                        id: CommandId::Cli(tact_catalog::CliEntry::McpAdd),
                        args,
                    });
                } else {
                    let name = args.tokens.first().cloned().unwrap_or_default();
                    self.set_form(
                        FormState {
                            title: self.text(TextKey::AddMcpServer).into(),
                            action: FormAction::McpAddTransport(name),
                            field: Some(self.text(TextKey::RemoteUrl).into()),
                            required: true,
                            choice: None,
                        },
                        window,
                        cx,
                    );
                }
            }
            CommandId::Cli(
                tact_catalog::CliEntry::HooksList
                | tact_catalog::CliEntry::HooksTrust
                | tact_catalog::CliEntry::HooksForget,
            ) => {
                self.open_overlay(Overlay::Hooks);
                self.dispatch(DesktopIntent::InvokeCommand { id, args });
                self.refresh_hooks_surface();
            }
            CommandId::BuiltinPath {
                root: BuiltinCommand::Goal,
                path,
            } if matches!(path.as_slice(), ["goal", "steer" | "accept"])
                && args.tokens.len() < 2 =>
            {
                if let Some(goal_id) = args.tokens.first().cloned() {
                    self.set_form(
                        FormState {
                            title: path.join(" ").into(),
                            action: if path.last() == Some(&"accept") {
                                FormAction::AcceptGoal(goal_id)
                            } else {
                                FormAction::SteerGoal(goal_id)
                            },
                            field: Some(argument_label("text", self.snapshot.language).into()),
                            required: true,
                            choice: None,
                        },
                        window,
                        cx,
                    );
                } else {
                    self.open_form(
                        tact_catalog::builtins()
                            .get(&CommandId::BuiltinPath {
                                root: BuiltinCommand::Goal,
                                path,
                            })
                            .expect("goal descriptor"),
                        window,
                        cx,
                    );
                }
            }
            CommandId::BuiltinPath {
                root: BuiltinCommand::Skill,
                path,
            } => {
                self.open_overlay(Overlay::Extensions(ExtensionsTab::Skills));
                if matches!(path.last().copied(), Some("enable" | "disable"))
                    && let Some(name) = args.tokens.first()
                {
                    self.dispatch(DesktopIntent::SetSkillEnabled {
                        name: name.clone(),
                        enabled: path.last() == Some(&"enable"),
                    });
                } else {
                    self.dispatch(DesktopIntent::InvokeCommand { id, args });
                }
            }
            CommandId::BuiltinPath {
                root: BuiltinCommand::Plugin,
                ..
            } => {
                self.open_overlay(Overlay::Extensions(ExtensionsTab::Plugins));
                self.dispatch(DesktopIntent::InvokeCommand { id, args });
            }
            CommandId::BuiltinPath {
                root: BuiltinCommand::Mcp,
                ..
            } => {
                self.open_overlay(Overlay::Extensions(ExtensionsTab::Mcp));
                self.dispatch(DesktopIntent::InvokeCommand { id, args });
            }
            CommandId::BuiltinPath {
                root: BuiltinCommand::Hooks,
                ref path,
            } => {
                self.open_overlay(Overlay::Hooks);
                self.dispatch(DesktopIntent::InvokeCommand {
                    id: if matches!(path.as_slice(), ["hooks", "trust" | "forget"]) {
                        CommandId::BuiltinPath {
                            root: BuiltinCommand::Hooks,
                            path: vec!["hooks", "list"],
                        }
                    } else {
                        id
                    },
                    args,
                });
            }
            CommandId::Builtin(BuiltinCommand::Goal) => {
                self.select_inspector(InspectorTab::Goals, cx);
                self.dispatch(DesktopIntent::InvokeCommand { id, args });
            }
            CommandId::BuiltinPath {
                root: BuiltinCommand::Goal,
                ..
            } => {
                self.select_inspector(InspectorTab::Goals, cx);
                self.dispatch(DesktopIntent::InvokeCommand { id, args });
            }
            CommandId::Cli(_)
            | CommandId::BuiltinPath { .. }
            | CommandId::DynamicSkill(_)
            | CommandId::Builtin(_) => {
                self.dispatch(DesktopIntent::InvokeCommand { id, args });
            }
        }
        cx.notify();
    }

    fn refresh_hooks_surface(&mut self) {
        self.dispatch(DesktopIntent::InvokeCommand {
            id: CommandId::BuiltinPath {
                root: BuiltinCommand::Hooks,
                path: vec!["hooks", "list"],
            },
            args: CommandArguments::default(),
        });
    }

    fn open_model_picker(&mut self, id: SettingId, cx: &mut Context<Self>) {
        let (models, selected) = if id == SettingId::SubagentModel {
            (
                self.snapshot.composer.subagent_models.as_ref(),
                self.snapshot.composer.subagent_model.as_ref(),
            )
        } else {
            (
                self.snapshot.composer.models.as_ref(),
                self.snapshot.composer.model.as_ref(),
            )
        };
        // Each opening starts from the unfiltered list, at the selected model.
        self.model_picker_query.clear();
        self.model_picker_scroll.reset();
        self.model_picker_cursor = models
            .iter()
            .position(|model| model.as_ref() == selected)
            .unwrap_or(0);
        self.open_overlay(Overlay::ModelPicker(id));
        // The selected model can sit past the first screenful; open with it in
        // view rather than at the top of an unfiltered index.
        self.reveal_model_cursor(cx);
        cx.notify();
    }

    fn model_picker_len(&self) -> usize {
        self.model_picker_models().len()
    }

    /// The models the open picker can offer right now, in configuration order.
    fn model_picker_models(&self) -> Vec<Arc<str>> {
        let models: &[Arc<str>] = match self.overlay {
            Some(Overlay::ModelPicker(SettingId::SubagentModel)) => {
                &self.snapshot.composer.subagent_models
            }
            Some(Overlay::ModelPicker(_)) => &self.snapshot.composer.models,
            _ => return Vec::new(),
        };
        let query = self.model_picker_query.trim().to_lowercase();
        models
            .iter()
            .filter(|model| query.is_empty() || model.to_lowercase().contains(&query))
            .cloned()
            .collect()
    }

    /// Keeps the keyboard cursor on screen after it moves.
    ///
    /// Rows are a fixed height, so the visible band is a row window rather
    /// than a pixel scroll. Wheel and keyboard share the same top row.
    fn reveal_model_cursor(&self, cx: &mut Context<Self>) {
        if self.model_picker_scroll.scroll_to(
            self.model_picker_cursor,
            self.model_picker_len(),
            MODEL_PICKER_VISIBLE_ROWS,
        ) {
            cx.notify();
        }
    }

    fn activate_model_picker(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(Overlay::ModelPicker(target)) = self.overlay.clone() else {
            return;
        };
        let Some(value) = self
            .model_picker_models()
            .get(self.model_picker_cursor)
            .map(ToString::to_string)
        else {
            return;
        };
        self.dispatch(DesktopIntent::SetSetting {
            id: target,
            value: SettingValue::Text(value.clone()),
        });
        if target == SettingId::Model {
            self.prompt.update(cx, |prompt, cx| {
                prompt.set_selected_model(value, cx);
            });
        }
        self.close_overlay();
        self.restore_focus(window, cx);
        cx.notify();
    }

    fn open_typed_reader(&mut self, kind: ReaderKind, title: &str) {
        let mut reader = ReaderState::new(title, self.text(TextKey::Loading));
        reader.typed = Some(kind);
        self.open_overlay(Overlay::Reader(reader));
    }

    /// Opens a transcript reader and remembers which row asked for it, so the
    /// reader can mount the typed surface for that row's content.
    fn open_transcript_reader(&mut self, reference: ReaderRef, cx: &mut Context<Self>) {
        self.pending_reader = Some(reference.clone());
        self.dispatch(DesktopIntent::OpenReader(reference));
        cx.notify();
    }

    /// Open the Chat page's reader for one transcript row.
    ///
    /// The Trajectory detail panel is a summary; the row's own reader is where
    /// the complete body lives, so "open" from the ledger lands on the same
    /// surface the row itself opens and returns the reader to the chat page
    /// where the row is addressable.
    fn open_transcript_row_reader(&mut self, row: RowId, cx: &mut Context<Self>) {
        self.select_run_tab(RunTab::Chat, cx);
        self.open_transcript_reader(ReaderRef::ToolOutput(row), cx);
    }

    fn refresh_typed_reader(&mut self) {
        let Some(Overlay::Reader(reader)) = &mut self.overlay else {
            return;
        };
        let Some(kind) = reader.typed else {
            return;
        };
        let key = format!(
            "{kind:?}:{}:{:?}",
            self.snapshot.revision,
            self.snapshot.surface.as_ref().map(surface_signature)
        );
        if self.last_surface_revision.as_deref() == Some(&key) {
            return;
        }
        self.last_surface_revision = Some(key);
        if kind == ReaderKind::TasksDag {
            let lines = crate::ui::task_dag::dependency_lines(
                &self.snapshot.inspector.tasks,
                self.snapshot.language,
            );
            reader.markdown = if lines.is_empty() {
                match self.snapshot.language {
                    tact_catalog::CatalogLocale::En => "No tasks yet.",
                    tact_catalog::CatalogLocale::Zh => "还没有任务。",
                }
                .into()
            } else {
                lines.join("\n").into()
            };
            return;
        }
        if kind == ReaderKind::Balance {
            reader.markdown = crate::ui::balance::balance_markdown(
                self.snapshot.account.as_ref(),
                self.snapshot.language,
            )
            .into();
            return;
        }
        if let Some(surface) = &self.snapshot.surface
            && let Some(markdown) = surface_reader_markdown(kind, surface, self.snapshot.language)
        {
            reader.markdown = markdown.into();
        }
    }

    fn open_form(
        &mut self,
        descriptor: &CommandDescriptor,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(argument) = descriptor.args.first() {
            match argument.value {
                ArgumentValue::Choice(ChoiceSource::McpServers) => {
                    self.dispatch(DesktopIntent::InvokeCommand {
                        id: CommandId::BuiltinPath {
                            root: BuiltinCommand::Mcp,
                            path: vec!["mcp", "list"],
                        },
                        args: CommandArguments::default(),
                    });
                }
                ArgumentValue::Choice(ChoiceSource::HookSources) => {
                    self.dispatch(DesktopIntent::InvokeCommand {
                        id: CommandId::BuiltinPath {
                            root: BuiltinCommand::Hooks,
                            path: vec!["hooks", "list"],
                        },
                        args: CommandArguments::default(),
                    });
                }
                _ => {}
            }
        }
        let form = match descriptor.args.first() {
            Some(argument) => match argument.value {
                ArgumentValue::FreeText => FormState {
                    title: descriptor.path.join(" ").into(),
                    action: FormAction::Command(descriptor.id.clone()),
                    field: Some(argument_label(argument.name, self.snapshot.language).to_string()),
                    required: argument.required,
                    choice: None,
                },
                ArgumentValue::Choice(_) => {
                    let choices = choice_values(descriptor.id.clone(), &self.snapshot);
                    FormState {
                        title: descriptor.path.join(" ").into(),
                        action: FormAction::Command(descriptor.id.clone()),
                        field: choices.is_empty().then(|| {
                            argument_label(argument.name, self.snapshot.language).to_string()
                        }),
                        required: choices.is_empty() && argument.required,
                        choice: (!choices.is_empty()).then_some(choices),
                    }
                }
            },
            None => FormState {
                title: descriptor.path.join(" ").into(),
                action: FormAction::Command(descriptor.id.clone()),
                field: None,
                required: false,
                choice: None,
            },
        };
        self.set_form(form, window, cx);
    }

    fn open_setting_form(&mut self, id: SettingId, window: &mut Window, cx: &mut Context<Self>) {
        let label = tact_catalog::builtins()
            .get(&CommandId::Setting(id))
            .expect("every setting has a catalog descriptor")
            .label
            .get(self.snapshot.language)
            .to_string();
        let is_text = matches!(
            tact_desktop_core::form_for(&CommandId::Setting(id)),
            CommandForm::Text { .. }
        );
        let form = match tact_desktop_core::form_for(&CommandId::Setting(id)) {
            CommandForm::Text { required, .. } => FormState {
                title: label.clone().into(),
                action: FormAction::Command(CommandId::Setting(id)),
                field: Some(label),
                required,
                choice: None,
            },
            CommandForm::Choice { .. } => FormState {
                title: label.into(),
                action: FormAction::Command(CommandId::Setting(id)),
                field: None,
                required: false,
                choice: Some(settings::choices(
                    id,
                    self.snapshot.language,
                    Some(self.snapshot.composer.model.as_ref()),
                )),
            },
            CommandForm::None => FormState {
                title: label.into(),
                action: FormAction::Command(CommandId::Setting(id)),
                field: None,
                required: false,
                choice: None,
            },
        };
        self.set_form(form, window, cx);
        if is_text && id != SettingId::ApiKey {
            let value = settings::display_value(id, &self.snapshot);
            if value != "—" {
                self.form_input
                    .update(cx, |input, cx| input.set_value(value, window, cx));
            }
        }
    }

    fn set_form(&mut self, form: FormState, window: &mut Window, cx: &mut Context<Self>) {
        if matches!(self.overlay, Some(Overlay::Form(_))) {
            self.overlay = Some(Overlay::Form(form));
        } else {
            self.open_overlay(Overlay::Form(form));
        }
        self.criteria_input.update(cx, |input, cx| {
            input.set_value("", window, cx);
        });
        self.form_input.update(cx, |input, cx| {
            input.set_value("", window, cx);
            input.focus(window, cx);
        });
        self.overlay_focus_pending = false;
        cx.notify();
    }

    fn submit_form(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(Overlay::Form(form)) = &self.overlay else {
            return;
        };
        let action = form.action.clone();
        let text = self.form_input.read(cx).value().to_string();
        let criteria = self.criteria_input.read(cx).value().to_string();
        if let FormAction::McpAddTransport(name) = &action
            && !text.trim().is_empty()
        {
            self.set_form(
                FormState {
                    title: self.text(TextKey::AddMcpServer).into(),
                    action: FormAction::McpAddChoose(name.clone()),
                    field: None,
                    required: false,
                    choice: Some(vec![
                        (self.text(TextKey::RemoteUrl).into(), "url".into()),
                        (self.text(TextKey::LocalCommand).into(), "command".into()),
                    ]),
                },
                window,
                cx,
            );
            return;
        }
        self.close_overlay();
        self.restore_focus(window, cx);
        match action {
            FormAction::RenameSession(session_id) => {
                if !text.trim().is_empty() {
                    self.dispatch(DesktopIntent::RenameSession {
                        session_id,
                        title: text.trim().to_string(),
                    });
                }
            }
            FormAction::CreateGoal => {
                if !text.trim().is_empty() {
                    self.dispatch(DesktopIntent::InvokeCommand {
                        id: CommandId::Builtin(BuiltinCommand::Goal),
                        args: goal_create_arguments(text.trim(), &criteria),
                    });
                }
            }
            FormAction::SteerGoal(goal_id) => {
                if !text.trim().is_empty() {
                    self.dispatch(DesktopIntent::InvokeCommand {
                        id: CommandId::BuiltinPath {
                            root: BuiltinCommand::Goal,
                            path: vec!["goal", "steer"],
                        },
                        args: CommandArguments {
                            tokens: vec![goal_id, text.trim().into()],
                        },
                    });
                }
            }
            FormAction::AcceptGoal(goal_id) => {
                if !text.trim().is_empty() {
                    self.dispatch(DesktopIntent::InvokeCommand {
                        id: CommandId::BuiltinPath {
                            root: BuiltinCommand::Goal,
                            path: vec!["goal", "accept"],
                        },
                        args: CommandArguments {
                            tokens: vec![goal_id, text.trim().into()],
                        },
                    });
                }
            }
            FormAction::McpAddUrl(name) => {
                if !text.trim().is_empty() {
                    self.dispatch(DesktopIntent::InvokeCommand {
                        id: CommandId::Cli(tact_catalog::CliEntry::McpAdd),
                        args: CommandArguments {
                            tokens: vec![name, "--url".into(), text.trim().into()],
                        },
                    });
                }
            }
            FormAction::McpAddTransport(name) => {
                if !text.trim().is_empty() {
                    self.set_form(
                        FormState {
                            title: self.text(TextKey::AddMcpServer).into(),
                            action: FormAction::McpAddChoose(name),
                            field: None,
                            required: false,
                            choice: Some(vec![
                                (self.text(TextKey::RemoteUrl).into(), "url".into()),
                                (self.text(TextKey::LocalCommand).into(), "command".into()),
                            ]),
                        },
                        window,
                        cx,
                    );
                }
            }
            FormAction::McpAddCommand(name) => {
                if !text.trim().is_empty() {
                    self.dispatch(DesktopIntent::InvokeCommand {
                        id: CommandId::Cli(tact_catalog::CliEntry::McpAdd),
                        args: CommandArguments {
                            tokens: vec![name, "--command".into(), text.trim().into()],
                        },
                    });
                }
            }
            FormAction::McpPrompt { server, name } => {
                let mut tokens = vec![server, name];
                tokens.extend(text.split_whitespace().map(ToOwned::to_owned));
                self.execute_command(
                    CommandId::BuiltinPath {
                        root: BuiltinCommand::Mcp,
                        path: vec!["mcp", "prompt"],
                    },
                    CommandArguments { tokens },
                    window,
                    cx,
                );
            }
            FormAction::RemoveProject(_) => {}
            FormAction::ConfirmCancelRun => {}
            FormAction::McpAddChoose(_) => {}
            FormAction::Command(id) => {
                let value = match id {
                    CommandId::Setting(setting) => setting_value(setting, &text),
                    _ => FormValue::Args(CommandArguments {
                        tokens: text.split_whitespace().map(ToOwned::to_owned).collect(),
                    }),
                };
                match value {
                    FormValue::Args(args) => self.execute_command(id, args, window, cx),
                    FormValue::Setting(id, value) => {
                        self.dispatch(DesktopIntent::SetSetting { id, value });
                        self.sync_prompt_state(cx);
                    }
                }
            }
        }
        self.toast = None;
    }

    fn choose_form_option(&mut self, value: String, window: &mut Window, cx: &mut Context<Self>) {
        let Some(Overlay::Form(form)) = &self.overlay else {
            return;
        };
        let action = form.action.clone();
        if let FormAction::McpAddChoose(name) = &action {
            let (next_action, field) = if value == "command" {
                (
                    FormAction::McpAddCommand(name.clone()),
                    TextKey::LocalCommand,
                )
            } else {
                (FormAction::McpAddUrl(name.clone()), TextKey::RemoteUrl)
            };
            self.set_form(
                FormState {
                    title: self.text(TextKey::AddMcpServer).into(),
                    action: next_action,
                    field: Some(self.text(field).into()),
                    required: true,
                    choice: None,
                },
                window,
                cx,
            );
            return;
        }
        self.close_overlay();
        self.restore_focus(window, cx);
        match action {
            FormAction::RenameSession(session_id) => {
                self.dispatch(DesktopIntent::RenameSession {
                    session_id,
                    title: value,
                });
            }
            FormAction::CreateGoal => {
                self.dispatch(DesktopIntent::InvokeCommand {
                    id: CommandId::Builtin(BuiltinCommand::Goal),
                    args: goal_create_arguments(&value, ""),
                });
            }
            FormAction::SteerGoal(goal_id) => {
                self.dispatch(DesktopIntent::InvokeCommand {
                    id: CommandId::BuiltinPath {
                        root: BuiltinCommand::Goal,
                        path: vec!["goal", "steer"],
                    },
                    args: CommandArguments {
                        tokens: vec![goal_id, value],
                    },
                });
            }
            FormAction::AcceptGoal(goal_id) => {
                self.dispatch(DesktopIntent::InvokeCommand {
                    id: CommandId::BuiltinPath {
                        root: BuiltinCommand::Goal,
                        path: vec!["goal", "accept"],
                    },
                    args: CommandArguments {
                        tokens: vec![goal_id, value],
                    },
                });
            }
            FormAction::McpAddChoose(_) => {}
            FormAction::McpAddTransport(_) | FormAction::McpAddCommand(_) => {}
            FormAction::RemoveProject(project_id) => {
                if value == "remove" {
                    if self.session_project_filter.as_ref() == Some(&project_id) {
                        self.session_project_filter = None;
                    }
                    self.collapsed_session_projects.remove(&project_id);
                    self.dispatch(DesktopIntent::RemoveProject { project_id });
                }
            }
            FormAction::ConfirmCancelRun => {
                if value == "stop" {
                    self.dispatch(DesktopIntent::CancelRun);
                }
            }
            FormAction::McpAddUrl(name) => {
                self.dispatch(DesktopIntent::InvokeCommand {
                    id: CommandId::Cli(tact_catalog::CliEntry::McpAdd),
                    args: CommandArguments {
                        tokens: vec![name, "--url".into(), value],
                    },
                });
            }
            FormAction::McpPrompt { server, name } => {
                let mut tokens = vec![server, name];
                tokens.extend(value.split_whitespace().map(ToOwned::to_owned));
                self.execute_command(
                    CommandId::BuiltinPath {
                        root: BuiltinCommand::Mcp,
                        path: vec!["mcp", "prompt"],
                    },
                    CommandArguments { tokens },
                    window,
                    cx,
                );
            }
            FormAction::Command(CommandId::Setting(setting)) => {
                let value = setting_value(setting, &value);
                if let FormValue::Setting(id, value) = value {
                    self.dispatch(DesktopIntent::SetSetting { id, value });
                }
                self.sync_prompt_state(cx);
            }
            FormAction::Command(id) => {
                let tokens = value.split_whitespace().map(ToOwned::to_owned).collect();
                self.execute_command(id, CommandArguments { tokens }, window, cx);
            }
        }
    }

    fn on_command_search(
        &mut self,
        event: &CommandSearchEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match event {
            CommandSearchEvent::Selected { item_id, .. } => {
                if let Some(command) = find_command(item_id.as_ref()) {
                    let goal_list = matches!(
                        &command.id,
                        CommandId::BuiltinPath { path, .. }
                            if path.as_slice() == ["goal", "list"]
                    );
                    if goal_list {
                        self.command_scope = None;
                        self.close_overlay();
                        self.restore_focus(window, cx);
                        self.execute_command(
                            command.id.clone(),
                            CommandArguments::default(),
                            window,
                            cx,
                        );
                        return;
                    }
                    if !command.children.is_empty() {
                        self.command_scope = Some(command.id.clone());
                        self.rebuild_command_search(window, cx, "");
                        self.command_search.update(cx, |search, cx| {
                            search.focus(window, cx);
                        });
                        return;
                    }
                    if matches!(
                        command.id,
                        CommandId::Builtin(
                            BuiltinCommand::Model
                                | BuiltinCommand::ModelSubagent
                                | BuiltinCommand::Permission
                        )
                    ) {
                        self.command_scope = None;
                        self.close_overlay();
                        self.restore_focus(window, cx);
                        self.execute_command(
                            command.id.clone(),
                            CommandArguments::default(),
                            window,
                            cx,
                        );
                        return;
                    }
                    if command.args.is_empty() {
                        self.command_scope = None;
                        self.close_overlay();
                        self.restore_focus(window, cx);
                        self.execute_command(
                            command.id.clone(),
                            CommandArguments::default(),
                            window,
                            cx,
                        );
                    } else {
                        self.command_scope = None;
                        self.remember_focus(window, cx);
                        self.open_form(command, window, cx);
                    }
                }
            }
            CommandSearchEvent::Dismissed { .. } => {
                self.command_scope = None;
                self.close_overlay();
                self.restore_focus(window, cx);
                cx.notify();
            }
            CommandSearchEvent::QueryChanged { query, .. } => {
                self.rebuild_command_search(window, cx, query);
            }
        }
    }

    fn rebuild_command_search(&mut self, window: &mut Window, cx: &mut Context<Self>, query: &str) {
        self.command_query = query.to_string();
        let mut entries = if let Some(parent) = self.command_scope.as_ref() {
            let catalog = tact_catalog::builtins();
            let parent_path = catalog
                .get(parent)
                .map(|entry| entry.path.as_slice())
                .unwrap_or_default();
            let mut children = catalog
                .entries()
                .filter(|entry| {
                    entry.parent.as_ref() == Some(parent)
                        || (matches!(entry.id, CommandId::Cli(_))
                            && entry.path.len() > parent_path.len()
                            && entry
                                .path
                                .iter()
                                .zip(parent_path)
                                .all(|(left, right)| left == right))
                })
                .collect::<Vec<_>>();
            if !query.trim().is_empty() {
                let locale = self.snapshot.language;
                let mut ranked = children
                    .drain(..)
                    .filter_map(|entry| {
                        let score = tact_catalog::fuzzy_score(query, entry.label.get(locale))
                            .or_else(|| tact_catalog::fuzzy_score(query, &entry.path.join(" ")))
                            .or_else(|| {
                                tact_catalog::fuzzy_score(query, entry.description.get(locale))
                            })
                            .or_else(|| {
                                tact_catalog::fuzzy_score(query, entry.group.label().get(locale))
                            })?;
                        Some((score, entry))
                    })
                    .collect::<Vec<_>>();
                ranked.sort_by_key(|(score, _)| std::cmp::Reverse(*score));
                children = ranked.into_iter().map(|(_, entry)| entry).collect();
            }
            let mut seen = std::collections::HashSet::new();
            children.retain(|entry| seen.insert(tact_desktop_core::canonical_key(&entry.action)));
            children
        } else if query.trim().is_empty() && !self.recent_commands.is_empty() {
            self.recent_commands
                .iter()
                .filter_map(|id| tact_catalog::builtins().get(id))
                .collect::<Vec<_>>()
        } else if query.trim().is_empty() {
            tact_catalog::builtins()
                .entries()
                .filter(|entry| entry.parent.is_none())
                .take(8)
                .collect::<Vec<_>>()
        } else {
            tact_desktop_core::search_commands(
                tact_catalog::builtins(),
                query,
                self.snapshot.language,
            )
        };
        if query.trim().is_empty() && self.command_scope.is_none() {
            entries.truncate(8);
        }
        let availability = self.command_availability();
        let locale = self.snapshot.language;
        let items = entries
            .into_iter()
            .map(|entry| {
                let mut keywords = entry.aliases.clone();
                keywords.push(entry.path.join(" "));
                // The prototype's rows read "GROUP · description" and carry
                // the invocation on the right, so the palette teaches the
                // command instead of only naming it.
                let group = entry.group.label().get(locale);
                let subtitle = format!(
                    "{} · {}",
                    group.to_uppercase(),
                    entry.description.get(locale)
                );
                let hint = match &entry.id {
                    CommandId::Builtin(_) | CommandId::BuiltinPath { .. } => {
                        format!("/{}", entry.path.join(" "))
                    }
                    CommandId::Setting(_) => "setting".to_string(),
                    CommandId::Cli(_) => format!("tact {}", entry.path.join(" ")),
                    CommandId::Composer(_) => "composer".to_string(),
                    CommandId::DynamicSkill(_) => "skill".to_string(),
                };
                let icon = match entry.group {
                    tact_catalog::CommandGroup::Session => IconName::PanelLeft,
                    tact_catalog::CommandGroup::Run => IconName::Play,
                    tact_catalog::CommandGroup::Appearance => IconName::Palette,
                    tact_catalog::CommandGroup::Account => IconName::CircleUser,
                    tact_catalog::CommandGroup::Goals => IconName::CircleCheck,
                    tact_catalog::CommandGroup::Extensions => IconName::LayoutDashboard,
                    tact_catalog::CommandGroup::Readers => IconName::BookOpen,
                    tact_catalog::CommandGroup::Composer => IconName::PanelRight,
                    tact_catalog::CommandGroup::Cli => IconName::Settings,
                };
                CommandSearchItem::new(command_key(&entry.id), entry.label.get(locale))
                    .icon(icon.path())
                    .subtitle(subtitle)
                    .shortcut(hint)
                    .keywords(keywords)
                    .disabled(!is_enabled(entry, availability))
            })
            .collect::<Vec<_>>();
        self.command_hit_count = items.len();
        let locale = self.snapshot.language;
        self.command_search.update(cx, |search, cx| {
            search.set_labels(command_search_labels(locale), cx);
            search.set_items(items, window, cx);
            search.set_query(query, window, cx);
        });
    }

    fn command_availability(&self) -> CommandAvailability {
        CommandAvailability {
            has_project: self.snapshot.project.id.is_some(),
            has_session: self.snapshot.session.id.is_some(),
            has_account: self.snapshot.account_supported,
            has_installed_skill: !self.snapshot.extensions.snapshot.skills.is_empty(),
        }
    }

    fn open_command_center(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !matches!(self.overlay, Some(Overlay::CommandCenter)) {
            self.command_scope = None;
        }
        self.rebuild_command_search(window, cx, "");
        if !matches!(self.overlay, Some(Overlay::CommandCenter)) {
            self.open_overlay(Overlay::CommandCenter);
        }
        self.command_search
            .update(cx, |search, cx| search.focus(window, cx));
        self.overlay_focus_pending = false;
        cx.notify();
    }

    fn remember_command(&mut self, id: CommandId) {
        self.recent_commands.retain(|candidate| candidate != &id);
        self.recent_commands.insert(0, id);
        self.recent_commands.truncate(8);
    }

    fn attachments(&self) -> Vec<PathBuf> {
        self.attachments.clone()
    }

    fn pick_attachments(&mut self, cx: &mut Context<Self>) {
        #[cfg(test)]
        self.platform_prompts
            .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let receiver = cx.prompt_for_paths(gpui::PathPromptOptions {
            files: true,
            directories: false,
            multiple: true,
            prompt: Some(self.text(TextKey::AttachFiles).into()),
        });
        let weak = cx.weak_entity();
        cx.spawn(async move |_, cx| {
            if let Ok(Ok(Some(paths))) = receiver.await {
                let _ = weak.update(cx, |this, cx| {
                    this.attachments.extend(paths);
                    this.sync_prompt_attachments(cx);
                });
            }
        })
        .detach();
    }

    fn pick_files(&mut self, cx: &mut Context<Self>) {
        self.pick_attachments(cx);
    }

    fn sync_prompt_attachments(&mut self, cx: &mut Context<Self>) {
        let attachments = self
            .attachments
            .iter()
            .map(|path| {
                let mut item = AttachmentItem::new(
                    path.display().to_string(),
                    path.file_name()
                        .and_then(|name| name.to_str())
                        .unwrap_or(self.text(TextKey::Attachment)),
                );
                if is_image_path(path) {
                    item = item.image(path.clone());
                }
                item.size_bytes(std::fs::metadata(path).map(|meta| meta.len()).unwrap_or(0))
            })
            .collect::<Vec<_>>();
        self.prompt.update(cx, |prompt, cx| {
            prompt.set_attachments(attachments, cx);
        });
    }

    fn dismiss_topmost(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        // A pending gate ignores Esc unless it denies the request: the inline
        // card is the review surface, and leaving it unanswered would block
        // the run behind a prompt the user has dismissed.
        if self.overlay.is_none()
            && let Some(gate) = self.snapshot.pending_gates.first()
            && gate.status == GateState::Pending
        {
            self.dispatch(DesktopIntent::RespondGate {
                session_epoch: gate.session_epoch,
                request_id: gate.request_id.0,
                response: match gate.kind {
                    GateKind::Select => GateResponse::Select(None),
                    GateKind::MultiSelect => GateResponse::MultiSelect(None),
                },
            });
            self.submitted_gates.insert(gate.request_id.0);
            self.restore_focus(window, cx);
            cx.notify();
            return;
        }
        if self.overlay.is_some() {
            self.close_overlay();
            self.restore_focus(window, cx);
            cx.notify();
            return;
        }
        // In-page panels are surfaces the reader opened deliberately, and
        // closing one is undo, not damage. They come before the run interrupt
        // for the same reason: a run that is still going must not have to be
        // killed to put a panel away. Both are mounted per page — the queue
        // belongs to the composer, the detail panel to the ledger — so a panel
        // left open on the other page is not on screen and must not eat the
        // press.
        if self.run_tab == RunTab::Chat && self.queue_expanded {
            self.queue_expanded = false;
            self.prompt
                .update(cx, |prompt, cx| prompt.focus(window, cx));
            cx.notify();
            return;
        }
        if self.run_tab == RunTab::Trajectory && self.trajectory_pane.selected().is_some() {
            self.trajectory_pane.clear_selection();
            cx.notify();
            return;
        }
        // Esc interrupts a live run before it hides navigation chrome.
        if matches!(
            self.snapshot.session.phase,
            SessionPhase::Running | SessionPhase::Starting | SessionPhase::Opening
        ) {
            self.request_cancel_run(window, cx);
            return;
        }
        let layout = crate::ui::layout::layout(
            f32::from(window.viewport_size().width),
            self.snapshot.text_scale,
            self.left_visible,
            self.right_visible,
        );
        if !layout.three_column {
            if self.left_visible {
                self.left_visible = false;
                self.restore_focus(window, cx);
                cx.notify();
                return;
            }
            if self.right_visible {
                self.right_visible = false;
                self.restore_focus(window, cx);
                cx.notify();
                return;
            }
        }
        self.request_cancel_run(window, cx);
    }

    fn destructive_tool_active(&self) -> bool {
        self.snapshot.transcript.iter().any(|row| match &row.body {
            RowBody::ToolGroup(group) => group.items.iter().any(|item| {
                matches!(
                    item,
                    ToolGroupItem::Tool(tool)
                        if tool.status == RowStatus::Running
                            && (tool.destructive
                                || matches!(
                                    tool.body,
                                    tact_desktop_core::ToolBody::Diff { .. }
                                ))
                )
            }),
            _ => false,
        })
    }

    fn request_cancel_run(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.destructive_tool_active() {
            self.dispatch(DesktopIntent::CancelRun);
            return;
        }
        self.remember_focus(window, cx);
        self.set_form(
            FormState {
                title: self.text(TextKey::StopRun).into(),
                action: FormAction::ConfirmCancelRun,
                field: None,
                required: false,
                choice: Some(vec![
                    (self.text(TextKey::StopRun).into(), "stop".into()),
                    (self.text(TextKey::KeepRunning).into(), "keep".into()),
                ]),
            },
            window,
            cx,
        );
    }

    fn restore_focus(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(focus) = self.focus_restore.restore() {
            focus.focus(window, cx);
        }
    }

    /// Open the rename form for one session, prefilled with its current title.
    ///
    /// Shared by the rail's context menu and the Session Manager's row button,
    /// so the two surfaces cannot drift on the form's shape or its prefill.
    fn open_rename_session(
        &mut self,
        session_id: SessionId,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let title = self
            .snapshot
            .sessions
            .items
            .iter()
            .find(|session| session.id == session_id.0)
            .map(|session| self.session_title(session))
            .unwrap_or_default();
        let rename_label = self.text(TextKey::Rename);
        let title_label = argument_label("title", self.snapshot.language);
        self.remember_focus(window, cx);
        self.form_input.update(cx, |input, cx| {
            input.set_value(title, window, cx);
            input.focus(window, cx);
        });
        self.open_overlay(Overlay::Form(FormState {
            title: rename_label.into(),
            action: FormAction::RenameSession(session_id),
            field: Some(title_label.into()),
            required: true,
            choice: None,
        }));
        cx.notify();
    }

    fn open_project_picker(&mut self, cx: &mut Context<Self>) {
        #[cfg(test)]
        self.platform_prompts
            .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let receiver = cx.prompt_for_paths(gpui::PathPromptOptions {
            files: false,
            directories: true,
            multiple: false,
            prompt: Some(self.text(TextKey::OpenProjectFolder).into()),
        });
        let weak = cx.weak_entity();
        cx.spawn(async move |_, cx| {
            if let Ok(Ok(Some(mut paths))) = receiver.await
                && let Some(root) = paths.pop()
            {
                let _ = weak.update(cx, |this, _| {
                    this.dispatch(DesktopIntent::OpenProject { root });
                });
            }
        })
        .detach();
    }

    fn open_remove_project(
        &mut self,
        project_id: ProjectId,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let name = self
            .snapshot
            .projects
            .iter()
            .find(|project| project.id.as_ref() == Some(&project_id))
            .map(crate::ui::session_rail::project_identity_label)
            .unwrap_or_else(|| project_id.0.clone());
        self.remember_focus(window, cx);
        self.set_form(
            FormState {
                title: self.text(TextKey::RemoveProject).into(),
                action: FormAction::RemoveProject(project_id),
                field: Some(format!("{name}\n{}", self.text(TextKey::RemoveProjectHint))),
                required: false,
                choice: Some(vec![
                    (self.text(TextKey::Remove).into(), "remove".into()),
                    (self.text(TextKey::Cancel).into(), "cancel".into()),
                ]),
            },
            window,
            cx,
        );
    }

    fn render_title_bar(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let project = crate::ui::session_rail::project_identity_label(&self.snapshot.project);
        let session_label = self
            .snapshot
            .session
            .id
            .as_ref()
            .map(|id| {
                format!(
                    "{} {}",
                    self.text(TextKey::SessionShort),
                    crate::ui::session_rail::short_session_id(&id.0)
                )
            })
            .unwrap_or_else(|| self.text(TextKey::NoSession).to_string());
        let appearance_label = match self.snapshot.appearance {
            Appearance::Light => self.text(TextKey::Light),
            Appearance::Dark => self.text(TextKey::Dark),
        };
        let appearance_icon = match self.snapshot.appearance {
            Appearance::Light => IconName::Moon,
            Appearance::Dark => IconName::Sun,
        };
        let branch = self.snapshot.project.branch.clone();
        // A detached HEAD is already shown as the branch's short commit, so
        // repeating it as the commit would print the same hash twice.
        let commit = self
            .snapshot
            .project
            .head
            .clone()
            .filter(|head| branch.as_deref() != Some(head.as_ref()));
        let geometry = crate::ui::shell::geometry(self.snapshot.appearance);
        TitleBar::new()
            .h(px(f32::from(geometry.titlebar_height)))
            .child(
                h_flex()
                    .id("desktop-title-bar")
                    .debug_selector(|| "desktop-title-bar".into())
                    .role(Role::Toolbar)
                    .aria_label(self.text(TextKey::TitleBar))
                    .size_full()
                    .gap(px(10.))
                    .items_center()
                    .pl(px(0.))
                    .pr(px(18.))
                    .font_family(theme::native_font_family())
                    .border_b(px(theme::border_width()))
                    .border_color(cx.theme().border)
                    .bg(cx.theme().title_bar)
                    .child(
                        h_flex()
                            .id("toggle-sidebar")
                            .role(Role::Button)
                            .focusable()
                            .tab_stop(true)
                            .focus_visible(|style| style.bg(gpui::rgba(0x007aff22)))
                            .aria_label(self.text(TextKey::ToggleSidebar))
                            .aria_selected(self.left_visible)
                            .cursor_pointer()
                            .items_center()
                            .justify_center()
                            .size(px(26.))
                            .rounded_md()
                            .hover(|style| style.bg(cx.theme().muted))
                            .child(
                                Icon::new(IconName::PanelLeft)
                                    .size(px(16.))
                                    .text_color(cx.theme().muted_foreground),
                            )
                            // The title bar turns any pointer movement into a window drag
                            // (`start_window_move`), and macOS then owns the gesture: the
                            // mouse-up never reaches gpui and this click never fires. Claiming
                            // the press stops the bar's handler from seeing it.
                            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                            .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                                this.left_visible = !this.left_visible;
                                cx.notify();
                            })),
                    )
                    .child(
                        h_flex()
                            .gap_2()
                            .items_center()
                            .child(
                                div()
                                    .flex_none()
                                    .size(px(27.))
                                    .rounded(px(7.))
                                    .bg(cx.theme().primary)
                                    .text_color(cx.theme().primary_foreground)
                                    .text_size(px(18.))
                                    .font_bold()
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .child("T"),
                            )
                            .child(
                                v_flex()
                                    .gap_0()
                                    .child(
                                        div()
                                            .text_size(px(17.))
                                            .font_semibold()
                                            .line_height(px(17.))
                                            .child("tact"),
                                    )
                                    .child(
                                        div()
                                            .text_size(px(10.))
                                            .font_family(theme::MONO_FONT_FAMILY)
                                            .text_color(cx.theme().muted_foreground)
                                            .line_height(px(12.))
                                            .child(
                                                self.text(TextKey::DesktopPreview).to_uppercase(),
                                            ),
                                    ),
                            ),
                    )
                    .child(div().flex_1())
                    .child(
                        h_flex()
                            .id("workspace-switcher")
                            .debug_selector(|| "workspace-switcher".into())
                            .role(Role::Button)
                            .focusable()
                            .tab_stop(true)
                            .focus_visible(|style| style.bg(gpui::rgba(0x007aff22)))
                            .aria_label(self.text(TextKey::OpenProject))
                            .cursor_pointer()
                            .gap(px(9.))
                            .items_center()
                            .rounded(px(8.))
                            .bg(cx.theme().muted)
                            .px(px(10.))
                            .py(px(7.))
                            .hover(|style| style.bg(cx.theme().border))
                            .child(
                                Icon::new(IconName::Folder)
                                    .size(px(13.))
                                    .text_color(cx.theme().muted_foreground),
                            )
                            .child(
                                div()
                                    .max_w(px(220.))
                                    .truncate()
                                    .text_xs()
                                    .font_semibold()
                                    .child(project.to_string()),
                            )
                            .when_some(branch, |switcher, branch| {
                                switcher
                                    .child(div().h(px(12.)).w(px(1.)).bg(cx.theme().border))
                                    .child(
                                        div()
                                            .text_size(px(11.))
                                            .text_color(cx.theme().muted_foreground)
                                            .child("⑂"),
                                    )
                                    .child(
                                        div()
                                            .debug_selector(|| "title-bar-branch".into())
                                            .max_w(px(150.))
                                            .truncate()
                                            .text_xs()
                                            .font_family(theme::MONO_FONT_FAMILY)
                                            .text_color(cx.theme().muted_foreground)
                                            .child(branch.to_string()),
                                    )
                            })
                            .when_some(commit, |switcher, commit| {
                                switcher
                                    .child(div().h(px(12.)).w(px(1.)).bg(cx.theme().border))
                                    .child(
                                        div()
                                            .debug_selector(|| "title-bar-commit".into())
                                            .font_family(theme::MONO_FONT_FAMILY)
                                            .text_size(px(11.))
                                            .text_color(cx.theme().muted_foreground)
                                            .child(commit.to_string()),
                                    )
                            })
                            .child(div().h(px(12.)).w(px(1.)).bg(cx.theme().border))
                            .child(
                                div()
                                    .text_xs()
                                    .font_family(theme::MONO_FONT_FAMILY)
                                    .text_color(cx.theme().muted_foreground)
                                    .child(session_label),
                            )
                            .child(
                                Icon::new(IconName::ChevronDown)
                                    .size(px(12.))
                                    .text_color(cx.theme().muted_foreground),
                            )
                            // The title bar turns any pointer movement into a window drag
                            // (`start_window_move`), and macOS then owns the gesture: the
                            // mouse-up never reaches gpui and this click never fires. Claiming
                            // the press stops the bar's handler from seeing it.
                            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                            .on_click(cx.listener(|this, _: &ClickEvent, window, cx| {
                                this.remember_focus(window, cx);
                                this.open_project_picker(cx);
                            })),
                    )
                    .child(div().flex_1())
                    .child(
                        h_flex()
                            .id("appearance-toggle")
                            .role(Role::Button)
                            .focusable()
                            .tab_stop(true)
                            .focus_visible(|style| style.bg(gpui::rgba(0x007aff22)))
                            .aria_label(self.text(TextKey::SwitchAppearance))
                            .cursor_pointer()
                            .gap_1()
                            .items_center()
                            .rounded_md()
                            .px_2()
                            .py_1()
                            .hover(|style| style.bg(cx.theme().muted))
                            .child(
                                Icon::new(appearance_icon)
                                    .size(px(14.))
                                    .text_color(cx.theme().muted_foreground),
                            )
                            .child(
                                div()
                                    .text_xs()
                                    .text_color(cx.theme().muted_foreground)
                                    .child(appearance_label),
                            )
                            // The title bar turns any pointer movement into a window drag
                            // (`start_window_move`), and macOS then owns the gesture: the
                            // mouse-up never reaches gpui and this click never fires. Claiming
                            // the press stops the bar's handler from seeing it.
                            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                            .on_click(cx.listener(|this, _: &ClickEvent, _, _| {
                                this.dispatch(DesktopIntent::InvokeCommand {
                                    id: CommandId::Builtin(BuiltinCommand::Theme),
                                    args: CommandArguments::default(),
                                });
                            })),
                    )
                    .child(
                        h_flex()
                            .id("command-center-trigger")
                            .debug_selector(|| "command-center-trigger".into())
                            .role(Role::Button)
                            .focusable()
                            .tab_stop(true)
                            .focus_visible(|style| style.bg(gpui::rgba(0x007aff22)))
                            .aria_label(self.text(TextKey::OpenCommandCenter))
                            .cursor_pointer()
                            .gap_1()
                            .items_center()
                            .rounded_lg()
                            .border_1()
                            .border_color(cx.theme().border)
                            .bg(cx.theme().popover)
                            .px_2()
                            .py_1()
                            .hover(|style| style.bg(cx.theme().muted))
                            .child(
                                Icon::new(IconName::Settings2)
                                    .size(px(13.))
                                    .text_color(cx.theme().muted_foreground),
                            )
                            .child(div().text_xs().child(self.text(TextKey::Commands)))
                            .child(
                                div()
                                    .rounded_md()
                                    .bg(cx.theme().muted)
                                    .px_1()
                                    .text_xs()
                                    .font_family(theme::MONO_FONT_FAMILY)
                                    .text_color(cx.theme().muted_foreground)
                                    .child(keymap::command_center_hint()),
                            )
                            // The title bar turns any pointer movement into a window drag
                            // (`start_window_move`), and macOS then owns the gesture: the
                            // mouse-up never reaches gpui and this click never fires. Claiming
                            // the press stops the bar's handler from seeing it.
                            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                            .on_click(cx.listener(|this, _: &ClickEvent, window, cx| {
                                this.remember_focus(window, cx);
                                this.open_command_center(window, cx);
                            })),
                    )
                    .child(
                        // UI-parity placeholder until account identity is wired.
                        div()
                            .id("account-avatar")
                            .role(Role::Button)
                            .focusable()
                            .tab_stop(true)
                            .aria_label(self.text(TextKey::Account))
                            .cursor_pointer()
                            .flex_none()
                            .size(px(31.))
                            .rounded(px(8.))
                            .bg(cx.theme().foreground)
                            .text_color(cx.theme().background)
                            .text_size(px(10.))
                            .font_semibold()
                            .flex()
                            .items_center()
                            .justify_center()
                            .child(local_user_initials()),
                    )
                    .child(
                        div()
                            .id("toggle-inspector")
                            .debug_selector(|| "toggle-inspector".into())
                            .role(Role::Button)
                            .focusable()
                            .tab_stop(true)
                            .focus_visible(|style| style.bg(gpui::rgba(0x007aff22)))
                            .aria_label(self.text(TextKey::ToggleInspector))
                            .aria_selected(self.right_visible)
                            .cursor_pointer()
                            .flex()
                            .items_center()
                            .justify_center()
                            .size(px(26.))
                            .rounded_md()
                            .hover(|style| style.bg(cx.theme().muted))
                            .child(
                                Icon::new(IconName::PanelRight)
                                    .size(px(16.))
                                    .text_color(cx.theme().muted_foreground),
                            )
                            // The title bar turns any pointer movement into a window drag
                            // (`start_window_move`), and macOS then owns the gesture: the
                            // mouse-up never reaches gpui and this click never fires. Claiming
                            // the press stops the bar's handler from seeing it.
                            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                            .on_click(cx.listener(|this, _: &ClickEvent, window, cx| {
                                if !this.right_visible {
                                    this.remember_focus(window, cx);
                                }
                                this.right_visible = !this.right_visible;
                                cx.notify();
                            })),
                    ),
            )
    }

    fn render_divider(&self, side: DividerSide, cx: &mut Context<Self>) -> AnyElement {
        let id = match side {
            DividerSide::Rail => "rail-divider",
            DividerSide::Inspector => "inspector-divider",
        };
        let label = match (self.snapshot.language, side) {
            (tact_catalog::CatalogLocale::Zh, DividerSide::Rail) => "拖动调整会话栏宽度",
            (tact_catalog::CatalogLocale::Zh, DividerSide::Inspector) => "拖动调整检查器宽度",
            (_, DividerSide::Rail) => "Resize session rail",
            (_, DividerSide::Inspector) => "Resize inspector",
        };
        let active = self.divider_drag.is_some_and(|drag| drag.side == side);
        div()
            .id(id)
            .debug_selector(move || id.into())
            .role(Role::Button)
            .aria_label(label)
            .flex_none()
            .w(px(7.))
            .h_full()
            .relative()
            .cursor_col_resize()
            .hover(|style| style.bg(cx.theme().muted.opacity(0.55)))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |this, event: &MouseDownEvent, _, cx| {
                    this.divider_drag = Some(DividerDrag {
                        side,
                        pointer_x: f32::from(event.position.x),
                        width: match side {
                            DividerSide::Rail => this.rail_width,
                            DividerSide::Inspector => this.inspector_width,
                        },
                    });
                    cx.stop_propagation();
                    cx.notify();
                }),
            )
            .child(
                div()
                    .absolute()
                    .left(px(3.))
                    .top_0()
                    .h_full()
                    .w(px(1.))
                    .bg(if active {
                        cx.theme().primary
                    } else {
                        cx.theme().border
                    }),
            )
            .into_any_element()
    }

    fn render_session_rail(
        &mut self,
        width: gpui::Pixels,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        // The session list is the rail's main content: it stretches to fill
        // whatever the pinned blocks below leave, so every pixel the removed
        // DURABLE block freed goes to the sessions. Their height is
        // `flex_none` chrome; the list's `min_h` keeps a short window usable.
        self.sync_sidebar_nav(window, cx);
        // The New Session menu's folder picker is a window-level prompt, so it
        // is raised here: the menu's own content closure has only the
        // popover's context, not the shell's window.
        if std::mem::take(&mut self.new_session_browse_pending) {
            self.open_project_picker(cx);
        }

        v_flex()
            .id("session-rail")
            .debug_selector(|| "session-rail".into())
            .role(Role::Navigation)
            .aria_label(self.text(TextKey::ProjectsAndSessions))
            .w(width)
            .h_full()
            .pt(px(14.))
            .px(px(12.))
            .pb(px(12.))
            .gap_1()
            .font_family(theme::native_font_family())
            .bg(cx.theme().background)
            .child(
                h_flex()
                    .id("rail-search")
                    .debug_selector(|| "rail-search".into())
                    .w_full()
                    .h(px(33.))
                    .mt(px(8.))
                    .gap(px(6.))
                    .items_center()
                    .child(
                        // The field gives up room to the New Session button
                        // instead of the pair overflowing: `flex_1` plus
                        // `min_w_0` lets it shrink, and the button is
                        // `flex_none` so it keeps its own size.
                        div().flex_1().min_w_0().child(
                            surface::quiet_search_input(&self.rail_search, window, cx)
                                .w_full()
                                .prefix(
                                    Icon::new(IconName::Search)
                                        .size(px(13.))
                                        .text_color(cx.theme().muted_foreground),
                                )
                                .suffix(
                                    div()
                                        .flex_none()
                                        .rounded(px(5.))
                                        .bg(cx.theme().popover)
                                        .px(px(5.))
                                        .py(px(1.))
                                        .text_size(px(10.))
                                        .font_family(theme::MONO_FONT_FAMILY)
                                        .text_color(cx.theme().muted_foreground)
                                        .child("/"),
                                )
                                .aria_label(self.text(TextKey::SearchSessions)),
                        ),
                    )
                    .child(self.render_new_session_button(cx)),
            )
            .child(
                h_flex()
                    .id("rail-sessions-header")
                    .w_full()
                    .pl(px(14.))
                    .mt(px(10.))
                    .items_center()
                    .child(
                        div()
                            .flex_1()
                            .text_size(px(10.))
                            .font_family(theme::MONO_FONT_FAMILY)
                            .text_color(cx.theme().muted_foreground)
                            .child(self.text(TextKey::Sessions).to_uppercase()),
                    )
                    .child(
                        div()
                            .id("manage-sessions")
                            .role(Role::Button)
                            .focusable()
                            .tab_stop(true)
                            .focus_visible(|style| style.bg(gpui::rgba(0x007aff22)))
                            .aria_label(self.text(TextKey::ManageSessions))
                            .cursor_pointer()
                            .text_size(px(10.))
                            .text_color(cx.theme().muted_foreground)
                            .hover(|style| style.text_color(cx.theme().foreground))
                            .child(self.text(TextKey::Manage))
                            .on_click(cx.listener(|this, _: &ClickEvent, window, cx| {
                                this.remember_focus(window, cx);
                                this.session_project_filter = this.snapshot.project.id.clone();
                                this.session_search.update(cx, |input, cx| {
                                    input.focus(window, cx);
                                });
                                this.open_overlay(Overlay::SessionManager);
                                this.overlay_focus_pending = false;
                            })),
                    ),
            )
            .when_some(self.snapshot.sessions.error.clone(), |rail, failure| {
                rail.child(
                    v_flex()
                        .id("session-list-error")
                        .role(Role::Alert)
                        .aria_label(failure.message.to_string())
                        .gap_1()
                        .rounded_md()
                        .border_1()
                        .border_color(cx.theme().danger)
                        .p_2()
                        .text_xs()
                        .child(failure.message.to_string())
                        .child(
                            div()
                                .id("retry-session-list")
                                .role(Role::Button)
                                .focusable()
                                .tab_stop(true)
                                .focus_visible(|style| style.bg(gpui::rgba(0x007aff22)))
                                .aria_label(self.text(TextKey::Retry))
                                .cursor_pointer()
                                .text_color(cx.theme().link)
                                .child(self.text(TextKey::Retry))
                                .on_click(cx.listener(|this, _: &ClickEvent, _, _| {
                                    this.dispatch(DesktopIntent::RefreshSessions);
                                })),
                        ),
                )
            })
            .when(self.snapshot.sessions.loading, |rail| {
                rail.child(LoadingState::new().label(match self.snapshot.language {
                    tact_catalog::CatalogLocale::En => "Loading sessions",
                    tact_catalog::CatalogLocale::Zh => "正在加载会话",
                }))
            })
            .child(
                div()
                    .id("session-list")
                    .debug_selector(|| "session-list".into())
                    .min_h_0()
                    // The list absorbs every pixel the rail has left once the
                    // pinned blocks are placed: quota and Settings sit at the
                    // bottom, so spare height is the sessions'.
                    .flex_1()
                    .min_h(px(36. * self.snapshot.text_scale))
                    .mt(px(6.))
                    .child(self.sidebar_nav.clone()),
            )
            .child(
                h_flex()
                    .id("view-all-sessions")
                    .debug_selector(|| "view-all-sessions".into())
                    .w_full()
                    .h(px(28.))
                    .mt(px(4.))
                    .items_center()
                    .cursor_pointer()
                    .text_size(px(10.))
                    .text_color(cx.theme().muted_foreground)
                    .child(div().flex_1().child(self.text(TextKey::ViewAllSessions)))
                    .child(
                        div()
                            .text_size(px(10.))
                            .font_family(theme::MONO_FONT_FAMILY)
                            .child(self.snapshot.sessions.items.len().to_string()),
                    )
                    .on_click(cx.listener(|this, _: &ClickEvent, window, cx| {
                        this.remember_focus(window, cx);
                        this.session_project_filter = this.snapshot.project.id.clone();
                        this.session_search.update(cx, |input, cx| {
                            input.focus(window, cx);
                        });
                        this.open_overlay(Overlay::SessionManager);
                        this.overlay_focus_pending = false;
                        cx.notify();
                    })),
            )
            .when_some(
                self.account_summary(),
                |rail, (label, detail, ratio, resets)| {
                    rail.child(
                        v_flex()
                            .gap_1()
                            .rounded_lg()
                            .border_1()
                            .border_color(cx.theme().sidebar_border)
                            .bg(cx.theme().popover)
                            .p_2()
                            .child(
                                h_flex()
                                    .items_center()
                                    .child(
                                        div()
                                            .flex_1()
                                            .text_size(px(11.))
                                            .font_semibold()
                                            .child(label),
                                    )
                                    .child(
                                        div()
                                            .text_size(px(11.))
                                            .font_family(theme::MONO_FONT_FAMILY)
                                            .text_color(cx.theme().muted_foreground)
                                            .child(detail),
                                    ),
                            )
                            .child(
                                div()
                                    .h(px(4.))
                                    .w_full()
                                    .rounded_full()
                                    .bg(cx.theme().muted)
                                    .child(
                                        div()
                                            .h_full()
                                            .w(gpui::relative(ratio.clamp(0.0, 1.0)))
                                            .rounded_full()
                                            .bg(cx.theme().success),
                                    ),
                            )
                            .when_some(resets, |card, resets| {
                                card.child(
                                    div()
                                        .text_size(px(10.))
                                        .text_color(cx.theme().muted_foreground)
                                        .child(match self.snapshot.language {
                                            tact_catalog::CatalogLocale::En => {
                                                format!("Quota resets {resets}")
                                            }
                                            tact_catalog::CatalogLocale::Zh => {
                                                format!("配额将在 {resets} 重置")
                                            }
                                        }),
                                )
                            }),
                    )
                },
            )
            .child(
                h_flex()
                    .id("open-settings")
                    .debug_selector(|| "open-settings".into())
                    .role(Role::Button)
                    .focusable()
                    .tab_stop(true)
                    .focus_visible(|style| style.bg(gpui::rgba(0x007aff22)))
                    .aria_label(self.text(TextKey::Settings))
                    .cursor_pointer()
                    .items_center()
                    .gap_2()
                    .rounded_md()
                    .px_2()
                    .py_1()
                    .hover(|style| style.bg(cx.theme().muted))
                    .child(
                        Icon::new(IconName::Settings)
                            .size(px(14.))
                            .text_color(cx.theme().muted_foreground),
                    )
                    .child(div().flex_1().text_xs().child(self.text(TextKey::Settings)))
                    .child(
                        div()
                            .text_xs()
                            .font_family(theme::MONO_FONT_FAMILY)
                            .text_color(cx.theme().muted_foreground)
                            .child(keymap::settings_hint()),
                    )
                    .on_click(cx.listener(|this, _: &ClickEvent, window, cx| {
                        this.remember_focus(window, cx);
                        this.open_overlay(Overlay::Settings);
                    })),
            )
    }

    /// The `+` beside the rail search field: start a session in any registered
    /// project, or in a directory that is not registered yet.
    ///
    /// The rail already offers a per-project New Session action on each
    /// section header, but that requires finding the section first — and a
    /// workspace that has never been opened has no section at all. This menu
    /// is the rail-level entry point: every project in one list, plus the
    /// folder picker for a brand-new workspace.
    fn render_new_session_button(&self, cx: &mut Context<Self>) -> AnyElement {
        let label = self.text(TextKey::NewSession).to_string();
        let browse_label = self.text(TextKey::OpenProjectFolder).to_string();
        let projects_label = self.text(TextKey::Projects).to_uppercase();
        let current_id = self.snapshot.project.id.clone();
        // One row per registered project, plus the current one when the
        // registry has not seen it yet: a first launch points the window at
        // the process directory, which is not registered.
        let mut rows: Vec<(ProjectId, String, bool, bool)> = self
            .snapshot
            .projects
            .iter()
            .filter_map(|project| {
                let id = project.id.clone()?;
                Some((
                    id.clone(),
                    crate::ui::session_rail::project_identity_label(project),
                    current_id.as_ref() == Some(&id),
                    project.available,
                ))
            })
            .collect();
        if let Some(id) = current_id.clone()
            && !rows.iter().any(|row| row.2)
        {
            rows.insert(
                0,
                (
                    id,
                    crate::ui::session_rail::project_identity_label(&self.snapshot.project),
                    true,
                    self.snapshot.project.available,
                ),
            );
        }
        let menu_rows = rows;
        let weak = cx.weak_entity();
        let open_weak = weak.clone();
        Popover::new("new-session-popover")
            // The trigger sits on the rail's top edge; the menu drops below it
            // so it never covers the search field it belongs to.
            .anchor(Anchor::BottomLeft)
            .open(self.new_session_menu_open)
            .on_open_change(move |open, _, cx| {
                let _ = open_weak.update(cx, |this, cx| {
                    this.new_session_menu_open = *open;
                    cx.notify();
                });
            })
            .trigger(
                gpui_base::Button::new("new-session-trigger")
                    .debug_selector(|| "new-session-trigger".into())
                    .role(Role::Button)
                    .tab_stop(true)
                    .aria_label(label.clone())
                    .selected(false)
                    .cursor_pointer()
                    .flex_none()
                    .h(px(33.))
                    .w(px(33.))
                    .rounded(px(8.))
                    .border_1()
                    .border_color(cx.theme().border)
                    .justify_center()
                    .text_color(cx.theme().muted_foreground)
                    .hover(|style| style.bg(cx.theme().muted))
                    .child(Icon::new(IconName::Plus).size(px(14.))),
            )
            .content(move |_, _, cx| {
                let weak = weak.clone();
                let browse_weak = weak.clone();
                let menu_rows = menu_rows.clone();
                let current_id = current_id.clone();
                v_flex()
                    .id("new-session-menu")
                    .debug_selector(|| "new-session-menu".into())
                    .w(px(260.))
                    .gap_1()
                    .p_1()
                    .child(
                        div()
                            .px_2()
                            .pt_1()
                            .pb(px(2.))
                            .text_size(px(10.))
                            .font_family(theme::MONO_FONT_FAMILY)
                            .text_color(cx.theme().muted_foreground)
                            .child(projects_label.clone()),
                    )
                    .children(menu_rows.into_iter().enumerate().map(
                        |(index, (project_id, name, is_current, available))| {
                            let weak = weak.clone();
                            let row_selector = format!("new-session-project-{index}");
                            let is_active = current_id.as_ref() == Some(&project_id);
                            gpui_base::Button::new(SharedString::from(format!(
                                "new-session-project-{index}"
                            )))
                            .debug_selector(move || row_selector.clone())
                            .role(Role::Button)
                            .tab_stop(true)
                            .aria_label(name.clone())
                            .disabled(!available)
                            .cursor_pointer()
                            .w_full()
                            .rounded_md()
                            .px_2()
                            .h(px(26.))
                            .text_xs()
                            .when(is_active, |button| button.bg(gpui::rgba(0x007aff22)))
                            .child(
                                h_flex()
                                    .w_full()
                                    .min_w_0()
                                    .items_center()
                                    .gap(px(6.))
                                    .child(
                                        Icon::new(IconName::Folder)
                                            .size(px(12.))
                                            .text_color(cx.theme().muted_foreground),
                                    )
                                    .child(div().flex_1().min_w_0().truncate().child(name.clone()))
                                    .when(is_current, |row| {
                                        row.child(
                                            div()
                                                .flex_none()
                                                .text_size(px(9.))
                                                .text_color(cx.theme().muted_foreground)
                                                .child("●"),
                                        )
                                    }),
                            )
                            .on_click(move |_, _, cx| {
                                let project_id = project_id.clone();
                                let _ = weak.update(cx, |this, cx| {
                                    this.new_session_menu_open = false;
                                    this.dispatch(DesktopIntent::NewSessionInProject {
                                        project_id,
                                    });
                                    cx.notify();
                                });
                            })
                        },
                    ))
                    .child(div().h(px(1.)).w_full().bg(cx.theme().border))
                    .child(
                        gpui_base::Button::new("new-session-browse")
                            .debug_selector(|| "new-session-browse".into())
                            .role(Role::Button)
                            .tab_stop(true)
                            .aria_label(browse_label.clone())
                            .cursor_pointer()
                            .w_full()
                            .rounded_md()
                            .px_2()
                            .h(px(26.))
                            .text_xs()
                            .child(
                                h_flex()
                                    .w_full()
                                    .min_w_0()
                                    .items_center()
                                    .gap(px(6.))
                                    .child(
                                        Icon::new(IconName::Folder)
                                            .size(px(12.))
                                            .text_color(cx.theme().muted_foreground),
                                    )
                                    .child(
                                        div()
                                            .flex_1()
                                            .min_w_0()
                                            .truncate()
                                            .child(browse_label.clone()),
                                    ),
                            )
                            .on_click(move |_, _, cx| {
                                let _ = browse_weak.update(cx, |this, cx| {
                                    this.new_session_menu_open = false;
                                    // A directory picker is a window-level
                                    // prompt, and this menu's content closure
                                    // only holds the popover's own context.
                                    // Record the request; the rail's next
                                    // render raises the picker, because it
                                    // runs with the shell's window and its
                                    // `Context<DesktopRoot>`.
                                    this.new_session_browse_pending = true;
                                    cx.notify();
                                });
                            }),
                    )
                    .into_any_element()
            })
            .into_any_element()
    }

    fn account_summary(&self) -> Option<(String, String, f32, Option<String>)> {
        match self.snapshot.account.as_ref()? {
            tact_desktop_core::AccountView::UsageQuota {
                plan,
                used,
                limit,
                resets_at,
            } => {
                let ratio = match (used, limit) {
                    (Some(used), Some(limit)) if *limit > 0 => *used as f32 / *limit as f32,
                    _ => 0.0,
                };
                let label = plan
                    .as_deref()
                    .map(str::to_string)
                    .unwrap_or_else(|| self.text(TextKey::Quota).to_string());
                let detail = format!("{:.0}%", ratio.clamp(0.0, 1.0) * 100.0);
                Some((
                    label,
                    detail,
                    ratio,
                    resets_at.as_deref().map(str::to_string),
                ))
            }
            tact_desktop_core::AccountView::Balance { total, .. } => Some((
                self.text(TextKey::Balance).to_string(),
                total.to_string(),
                1.0,
                None,
            )),
            tact_desktop_core::AccountView::Error(_) => None,
        }
    }

    fn transcript_session_id(&self) -> SessionId {
        self.snapshot
            .session
            .id
            .clone()
            .unwrap_or_else(|| SessionId(format!("epoch-{}", self.snapshot.session.epoch.0)))
    }

    fn sync_assistant_selections(
        &mut self,
        transcript: &tact_desktop_core::TranscriptView,
        scope: &str,
        session_id: &SessionId,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        fn configure_selection(
            selection: &Entity<SelectionActions>,
            language: tact_catalog::CatalogLocale,
            appearance: Appearance,
            cx: &mut Context<DesktopRoot>,
        ) {
            selection.update(cx, |selection, cx| {
                selection.set_toolbar_label(i18n::text(language, TextKey::SelectionActions), cx);
                selection.set_actions(
                    [
                        SelectionAction::new("ask", i18n::text(language, TextKey::Ask)),
                        SelectionAction::new("explain", i18n::text(language, TextKey::Explain)),
                        SelectionAction::new("rewrite", i18n::text(language, TextKey::Rewrite)),
                    ],
                    cx,
                );
                selection.set_text_style(assistant_text_style(appearance), cx);
            });
        }

        let language = self.snapshot.language;
        let appearance = self.snapshot.appearance;
        let mut live = HashSet::new();
        for row in transcript.iter() {
            let RowBody::Assistant(assistant) = &row.body else {
                continue;
            };
            live.insert(row.id);
            let cached = self
                .transcript_cache
                .selection(scope, session_id, row.id)
                .map(|entry| {
                    (
                        entry.row.clone(),
                        entry.selection.clone(),
                        entry.language,
                        entry.appearance,
                    )
                });
            if let Some((cached_row, selection, cached_language, cached_appearance)) = cached {
                if Arc::ptr_eq(&cached_row, row) {
                    if cached_language != language || cached_appearance != appearance {
                        configure_selection(&selection, language, appearance, cx);
                        self.transcript_cache
                            .set_selection_style(scope, session_id, row.id, language, appearance);
                    }
                    continue;
                }
                let display_markdown = assistant_display_markdown(
                    &assistant.markdown,
                    self.snapshot.project.root.as_deref(),
                );
                selection.update(cx, |selection, cx| {
                    selection.set_markdown(display_markdown, cx);
                });
                if cached_language != language || cached_appearance != appearance {
                    configure_selection(&selection, language, appearance, cx);
                }
                self.transcript_cache.insert_selection(
                    scope,
                    session_id,
                    row.id,
                    AssistantSelection {
                        row: row.clone(),
                        selection,
                        language,
                        appearance,
                    },
                );
                continue;
            }
            let display_markdown = assistant_display_markdown(
                &assistant.markdown,
                self.snapshot.project.root.as_deref(),
            );
            let selection = cx.new(|cx| {
                SelectionActions::new(
                    format!("assistant-selection-{}", row.ordinal),
                    display_markdown.clone(),
                    window,
                    cx,
                )
                // The design draws an assistant answer as prose on the
                // transcript canvas; only the floating selection toolbar is
                // a surface.
                .frameless()
                .natural_height()
            });
            configure_selection(&selection, language, appearance, cx);
            let subscription = cx.subscribe_in(
                &selection,
                window,
                |this, _, event: &SelectionActionsEvent, window, cx| {
                    let SelectionActionsEvent::Invoked {
                        action_id,
                        selected_text,
                        ..
                    } = event;
                    let prefix = match action_id.as_ref() {
                        "explain" => this.text(TextKey::Explain),
                        "rewrite" => this.text(TextKey::Rewrite),
                        _ => this.text(TextKey::Ask),
                    };
                    this.prompt.update(cx, |prompt, cx| {
                        prompt.set_draft(format!("{prefix}: {selected_text}"), window, cx);
                        prompt.focus(window, cx);
                    });
                },
            );
            self._subscriptions.push(subscription);
            self.transcript_cache.insert_selection(
                scope,
                session_id,
                row.id,
                AssistantSelection {
                    row: row.clone(),
                    selection,
                    language,
                    appearance,
                },
            );
        }
        self.transcript_cache
            .retain_live_selections(scope, session_id, &live);
    }

    /// The run room's page tabs: the conversation and the trajectory ledger
    /// are two views of the same rows, not two sessions.
    fn render_run_tabs(&self, cx: &mut Context<Self>) -> AnyElement {
        let labels = [
            (RunTab::Chat, self.text(TextKey::ChatTab)),
            (RunTab::Trajectory, self.text(TextKey::TrajectoryTab)),
        ];
        h_flex()
            .id("run-tabs")
            .debug_selector(|| "run-tabs".into())
            .role(Role::TabList)
            .aria_label(self.text(TextKey::TrajectoryTab))
            .w_full()
            .flex_none()
            .gap(px(2.))
            .border_b_1()
            .border_color(cx.theme().border)
            .children(labels.into_iter().enumerate().map(|(index, (tab, label))| {
                let selected = self.run_tab == tab;
                div()
                    .id(SharedString::from(format!("run-tab-{index}")))
                    .debug_selector(move || format!("run-tab-{index}"))
                    .role(Role::Tab)
                    .focusable()
                    .tab_stop(true)
                    .focus_visible(|style| style.bg(gpui::rgba(0x007aff22)))
                    .aria_selected(selected)
                    .aria_label(label)
                    .cursor_pointer()
                    .px(px(12.))
                    .pt(px(9.))
                    .pb(px(8.))
                    .text_size(px(12.5))
                    .font_semibold()
                    .when(selected, |tab| {
                        tab.text_color(cx.theme().foreground)
                            .border_b_2()
                            .border_color(cx.theme().primary)
                    })
                    .when(!selected, |tab| {
                        tab.text_color(cx.theme().muted_foreground)
                            .hover(|style| style.text_color(cx.theme().foreground))
                    })
                    .child(label)
                    .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                        this.select_run_tab(tab, cx);
                    }))
            }))
            .when(self.run_tab == RunTab::Chat, |strip| {
                strip.child(div().flex_1()).child(
                    div()
                        .id("run-tab-answers-only")
                        .debug_selector(|| "run-tab-answers-only".into())
                        .role(Role::Button)
                        .aria_label(self.text(TextKey::AnswersOnly))
                        .aria_selected(self.answers_only)
                        .focusable()
                        .tab_stop(true)
                        .focus_visible(|style| style.bg(gpui::rgba(0x007aff22)))
                        .cursor_pointer()
                        .mr(px(8.))
                        .px(px(8.))
                        .py(px(3.))
                        .rounded(px(5.))
                        .text_size(px(11.))
                        .when(self.answers_only, |button| {
                            button
                                .bg(cx.theme().muted)
                                .text_color(cx.theme().foreground)
                        })
                        .when(!self.answers_only, |button| {
                            button
                                .text_color(cx.theme().muted_foreground)
                                .hover(|style| style.text_color(cx.theme().foreground))
                        })
                        .child(self.text(TextKey::AnswersOnly))
                        .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                            this.answers_only = !this.answers_only;
                            cx.notify();
                        })),
                )
            })
            .into_any_element()
    }

    /// Header figures for the ledger, with search-input wiring kept in the root.
    fn render_trajectory_summary(
        &self,
        view: &TrajectoryView,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let search = surface::quiet_search_input(&self.trajectory_search, window, cx)
            .prefix(
                Icon::new(IconName::Search)
                    .size(px(12.))
                    .text_color(cx.theme().muted_foreground),
            )
            .xsmall()
            .w(px(180.))
            .aria_label(self.text(TextKey::SearchTrajectory))
            .into_any_element();
        crate::ui::trajectory_pane::render_summary(
            view.summary(),
            crate::ui::trajectory_pane::SummaryLabels {
                measured: self.text(TextKey::Measured),
                duration: self.text(TextKey::Duration),
                turns: self.text(TextKey::Turns),
                calls: self.text(TextKey::Calls),
                records: self.text(TextKey::RecordPrefix),
            },
            search,
            cx,
        )
    }

    /// The network-plot overview delegates its GPUI surface to `TrajectoryPane`.
    fn render_trajectory_overview(
        &mut self,
        view: &Arc<TrajectoryView>,
        matches: Option<&[usize]>,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        crate::ui::trajectory_pane::render_overview(
            view,
            matches,
            self.trajectory_pane.selected(),
            self.trajectory_track.clone(),
            self.snapshot.language,
            TrajectoryPalette::new(cx.theme()),
            cx,
        )
    }

    /// The Trajectory page: overview, ledger, and the selected record's detail.
    ///
    /// Everything here is derived from the same transcript the Chat page
    /// renders, so the two pages can never disagree about what the run did.
    fn render_trajectory_page(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let view = self.trajectory_view();
        if view.is_empty() {
            return v_flex()
                .id("empty-trajectory")
                .size_full()
                .items_center()
                .justify_center()
                .p_8()
                .child(
                    v_flex()
                        .w(px(520.))
                        .max_w_full()
                        .gap_2()
                        .rounded_lg()
                        .border_1()
                        .border_color(cx.theme().border)
                        .bg(cx.theme().popover)
                        .p_6()
                        .child(
                            div()
                                .text_xl()
                                .font_semibold()
                                .child(self.text(TextKey::NoTrajectory)),
                        )
                        .child(
                            div()
                                .text_sm()
                                .text_color(cx.theme().muted_foreground)
                                .child(self.text(TextKey::NoTrajectoryBody)),
                        ),
                )
                .into_any_element();
        }
        let visible = self.trajectory_visible_indexes(&view);
        self.sync_trajectory_scroller(cx);
        let rows = self.trajectory_list_rows(&view);
        self.trajectory_pane.refresh_selected_index(&rows);
        let visible_count = rows.len();
        let list_state = self.trajectory_scroller.read(cx).list_state.clone();
        let row_lookup = Rc::new(rows);
        let weak = cx.weak_entity();
        let select_record = move |record_id, cx: &mut gpui::App| {
            let _ = weak.update(cx, |root, cx| root.select_trajectory_record(record_id, cx));
        };
        let language = self.snapshot.language;
        let selected = self.trajectory_pane.selected_index();
        let palette = LedgerPalette::new(cx.theme());
        let list = list(list_state.clone(), move |index, _, _| {
            let Some(row) = row_lookup.get(index) else {
                return div().into_any_element();
            };
            ledger_row_element(
                row,
                selected == Some(index),
                select_record.clone(),
                palette,
                language,
            )
        })
        .size_full()
        .min_h_0();
        let summary = self.render_trajectory_summary(&view, window, cx);
        let overview = self.render_trajectory_overview(&view, visible.as_deref(), cx);
        let trajectory_detail = self.render_trajectory_detail(&view, cx);
        let subtitle = self.trajectory_pane.subtitle(
            visible_count,
            view.len(),
            self.text(TextKey::NoMatchingRecords),
        );
        v_flex()
            .id("trajectory-page")
            .debug_selector(|| "trajectory-page".into())
            .size_full()
            .min_h_0()
            .gap(px(10.))
            .px(px(20.))
            .pt(px(14.))
            .pb(px(10.))
            .child(h_flex().w_full().items_center().gap(px(12.)).child(summary))
            .child(overview)
            .when_some(subtitle, |page, subtitle| {
                page.child(
                    div()
                        .text_size(px(11.))
                        .text_color(cx.theme().muted_foreground)
                        .child(subtitle),
                )
            })
            .child(
                h_flex()
                    .id("trajectory-body")
                    .flex_1()
                    .min_h_0()
                    .w_full()
                    .items_stretch()
                    .gap(px(12.))
                    .child(
                        v_flex()
                            .id("trajectory-ledger")
                            .debug_selector(|| "trajectory-ledger".into())
                            .role(Role::Log)
                            .aria_label(self.text(TextKey::TrajectoryTab))
                            .flex_1()
                            .min_w_0()
                            .min_h_0()
                            .h_full()
                            .rounded(px(8.))
                            .border_1()
                            .border_color(cx.theme().border)
                            .bg(cx.theme().background)
                            .child(
                                div()
                                    .relative()
                                    .flex_1()
                                    .min_h_0()
                                    .child(list)
                                    .vertical_scrollbar(&list_state),
                            ),
                    )
                    .when_some(trajectory_detail, |body, detail| body.child(detail)),
            )
            .child(self.render_trajectory_stats(&view, cx))
            .into_any_element()
    }

    /// The page footer delegates presentation to the Trajectory surface.
    fn render_trajectory_stats(&self, view: &TrajectoryView, cx: &mut Context<Self>) -> AnyElement {
        crate::ui::trajectory_pane::render_stats(
            view.summary(),
            trajectory_page::StatsLabels {
                turn: self.text(TextKey::TurnLabel),
                turns: self.text(TextKey::TurnsUnit),
                step: match self.snapshot.language {
                    tact_catalog::CatalogLocale::En => "step",
                    tact_catalog::CatalogLocale::Zh => self.text(TextKey::Steps),
                },
                steps: self.text(TextKey::Steps),
                tokens: self.text(TextKey::Tokens),
                cache_hit: self.text(TextKey::CacheHit),
            },
            self.text(TextKey::ContextMeter),
            cx,
        )
    }

    /// The selected record's detail panel, rendered by the Trajectory surface.
    fn render_trajectory_detail(
        &self,
        view: &TrajectoryView,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        Some(crate::ui::trajectory_pane::render_detail(
            self.trajectory_selected_record(view)?,
            self.trajectory_pane.tab(),
            self.snapshot.language,
            &self.trajectory_detail_scroll,
            cx,
        ))
    }

    fn render_transcript(&mut self, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let snapshot = self.snapshot.clone();
        let transcript = snapshot.transcript.clone();
        if transcript.is_empty() {
            return v_flex()
                .id("empty-transcript")
                .size_full()
                .items_center()
                .justify_center()
                .p_8()
                .child(
                    v_flex()
                        .w(px(520.))
                        .max_w_full()
                        .gap_3()
                        .rounded_lg()
                        .border_1()
                        .border_color(cx.theme().border)
                        .bg(cx.theme().popover)
                        .p_6()
                        .shadow_sm()
                        .child(
                            div()
                                .text_xl()
                                .font_semibold()
                                .child(self.text(TextKey::EmptySessionTitle)),
                        )
                        .child(
                            div()
                                .text_sm()
                                .text_color(cx.theme().muted_foreground)
                                .child(self.text(TextKey::EmptySessionBody)),
                        )
                        .child(
                            h_flex()
                                .gap_2()
                                .child(composer_insert_button(
                                    "empty-slash",
                                    "/",
                                    self.text(TextKey::InsertCommand),
                                    "/",
                                    cx,
                                ))
                                .child(composer_insert_button(
                                    "empty-mention",
                                    "@",
                                    self.text(TextKey::MentionFile),
                                    "@",
                                    cx,
                                )),
                        )
                        .child(
                            div()
                                .text_xs()
                                .text_color(cx.theme().muted_foreground)
                                .child(self.text(TextKey::EmptySessionHint)),
                        ),
                )
                .into_any_element();
        }
        let session_id = self.transcript_session_id();
        self.transcript_cache.touch_session(&session_id);
        let process_rows = transcript.iter().cloned().collect::<Vec<_>>();
        let process_layout = Arc::new(build_process_layout(&process_rows));
        self.sync_assistant_selections(&transcript, "main", &session_id, window, cx);
        let row_views = self.sync_transcript_row_views(
            &transcript,
            &session_id,
            snapshot.clone(),
            "main",
            &process_layout.yielded_plans,
            cx,
        );
        let new_activity = self.new_activity;
        let wheel_enabled = self.overlay.is_none();
        let answers_only = self.answers_only;
        let live_label = self.live_activity_label();
        let scroller_changed = self.transcript_scroller.update(cx, |view, cx| {
            view.set_state(
                TranscriptViewState {
                    process_layout,
                    rows: row_views,
                    new_activity,
                    wheel_enabled,
                    answers_only,
                    live_label,
                },
                &session_id,
                &snapshot,
                cx,
            )
        });
        if scroller_changed {
            cx.notify();
        }
        let run_text = transcript
            .iter()
            .find_map(|row| match &row.body {
                RowBody::User(user) => Some(strip_leading_url(&user.text)),
                _ => None,
            })
            .unwrap_or_else(|| self.snapshot.session.title.to_string());
        let (title, subtitle) = split_run_text(run_text);
        let session_label = self
            .snapshot
            .session
            .id
            .as_ref()
            .map(|id| crate::ui::session_rail::short_session_badge(&id.0))
            .unwrap_or_else(|| "—".to_string());
        let elapsed = self
            .snapshot
            .runtime
            .turn_started_at
            .or(self.snapshot.runtime.run_started_at)
            .map(format_elapsed)
            .unwrap_or_else(|| "0s".to_string());
        let turns = self.snapshot.runtime.turns_taken;
        let running = matches!(
            self.snapshot.session.phase,
            SessionPhase::Running
                | SessionPhase::Starting
                | SessionPhase::Opening
                | SessionPhase::Switching
        );
        let column =
            v_flex()
                .id("transcript-column")
                .flex_1()
                .min_w_0()
                .h_full()
                .w_full()
                .max_w(px(crate::ui::layout::COMPOSER_WIDTH))
                .mx_auto()
                .child(
                    v_flex()
                        .flex_none()
                        .gap(px(3.))
                        .px_0()
                        .pt(px(10.))
                        .pb(px(14.))
                        .border_b_1()
                        .border_color(cx.theme().border)
                        .child(
                            // Sentence case, regular weight, one muted ink: the
                            // meta line orients, it does not compete with the
                            // title underneath it.
                            h_flex()
                                .debug_selector(|| "transcript-run-meta".into())
                                .gap(px(7.))
                                .items_center()
                                .text_size(px(10.))
                                .text_color(cx.theme().muted_foreground)
                                .child(div().size(px(5.)).rounded_full().bg(if running {
                                    cx.theme().success
                                } else {
                                    cx.theme().muted_foreground
                                }))
                                .child(div().font_family(theme::MONO_FONT_FAMILY).child(format!(
                                    "{} {session_label}",
                                    self.text(TextKey::RunLabel)
                                )))
                                .child(div().h(px(10.)).w(px(1.)).bg(cx.theme().border))
                                .child(div().font_family(theme::MONO_FONT_FAMILY).child(format!(
                                    "{elapsed} {}",
                                    self.text(TextKey::ElapsedLabel)
                                )))
                                .child(
                                    div().font_family(theme::MONO_FONT_FAMILY).child(format!(
                                        "{} {turns}",
                                        self.text(TextKey::TurnLabel)
                                    )),
                                ),
                        )
                        .child({
                            // Keep the run title subordinate to the conversation:
                            // it is a header, not a headline — `clamp(15px, 1.3vw,
                            // 18px)`, a step down from the 18–23px it used to take.
                            let cjk_title = is_cjk_title(self.snapshot.language, &title);
                            let headline = (f32::from(window.viewport_size().width) * 0.013)
                                .clamp(15., 18.)
                                * self.snapshot.text_scale;
                            div()
                                .max_w(px(900.))
                                .font_family(theme::DISPLAY_FONT_FAMILY)
                                .font_semibold()
                                .when(cjk_title, |title| {
                                    title
                                        .max_w(px(840. * self.snapshot.text_scale))
                                        .text_size(px(headline))
                                        .line_height(px(headline * 1.3))
                                })
                                .when(!cjk_title, |title| {
                                    title
                                        .text_size(px(headline))
                                        .line_height(px(headline * 1.25))
                                })
                                .child(title)
                        })
                        .when_some(subtitle, |column, subtitle| {
                            column.child(
                                div()
                                    .max_w(px(900.))
                                    .text_size(px(12.))
                                    .line_height(px(18.))
                                    .text_color(cx.theme().muted_foreground)
                                    .child(subtitle),
                            )
                        }),
                )
                .child(
                    div()
                        .flex_1()
                        .min_h_0()
                        .child(self.transcript_scroller.clone()),
                );
        // A session switch replaces the whole row set in one frame; a short
        // settle keeps that swap from reading as a flash.
        if cx.reduce_motion() {
            column.into_any_element()
        } else {
            let epoch = self.snapshot.session.epoch.0;
            column
                .with_animation(
                    ("session-swap", epoch),
                    Animation::new(Duration::from_millis(180)),
                    |column, delta| column.opacity(delta),
                )
                .into_any_element()
        }
    }

    fn sync_transcript_row_views(
        &mut self,
        transcript: &TranscriptView,
        session_id: &SessionId,
        snapshot: Arc<DesktopSnapshot>,
        scope: &str,
        yielded_plans: &HashSet<RowId>,
        cx: &mut Context<Self>,
    ) -> Vec<Entity<TranscriptRowView>> {
        let live = transcript.iter().map(|row| row.id).collect::<HashSet<_>>();
        self.transcript_cache.retain_live_rows(session_id, &live);
        let mut views = Vec::with_capacity(transcript.len());
        for row in transcript.iter() {
            let selection = self
                .transcript_cache
                .selection(scope, session_id, row.id)
                .map(|entry| entry.selection.clone());
            let thinking_open = self
                .transcript_cache
                .is_thinking_expanded(session_id, row.id);
            let plan_yields = yielded_plans.contains(&row.id);
            let cached_view = self.transcript_cache.row(session_id, row.id).cloned();
            let needs_update = self.transcript_cache.is_dirty(row.id)
                || cached_view
                    .as_ref()
                    .is_none_or(|view| !Arc::ptr_eq(&view.read(cx).row, row));
            let view = if let Some(view) = cached_view {
                let cached = view.read(cx);
                let snapshot_changed = !Arc::ptr_eq(&cached.snapshot, &snapshot);
                let context_changed = cached.snapshot.appearance != snapshot.appearance
                    || cached.snapshot.language != snapshot.language
                    || cached.snapshot.show_hook_output != snapshot.show_hook_output
                    || (needs_update && cached.snapshot.session.epoch != snapshot.session.epoch)
                    || cached.thinking_open != thinking_open
                    || cached.plan_yields != plan_yields;
                if needs_update || context_changed || snapshot_changed {
                    view.update(cx, |view, cx| {
                        view.row = row.clone();
                        view.snapshot = snapshot.clone();
                        view.assistant_selection = selection;
                        view.thinking_open = thinking_open;
                        view.plan_yields = plan_yields;
                        // The answer was rewritten under the reader: the old
                        // copy check and thumb no longer describe it.
                        if needs_update {
                            view.copied = false;
                            view.feedback = None;
                        }
                        if needs_update || context_changed {
                            cx.notify();
                        }
                    });
                }
                view
            } else {
                let root = cx.weak_entity();
                let view = cx.new(|cx| TranscriptRowView {
                    row: row.clone(),
                    snapshot: snapshot.clone(),
                    root,
                    assistant_selection: selection,
                    thinking_open,
                    plan_yields,
                    gate_focus: cx.focus_handle(),
                    copied: false,
                    feedback: None,
                });
                self.transcript_cache
                    .insert_row(session_id, row.id, view.clone());
                view
            };
            views.push(view);
        }
        self.transcript_cache.clear_dirty();
        views
    }

    fn render_inspector(
        &mut self,
        width: gpui::Pixels,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let direct_motion = crate::ui::shell::motion_policy(self.snapshot.motion)
            .direct_state_changes
            || cx.reduce_motion();
        let epoch = self.inspector_tab_epoch;
        let shift = self.inspector_tab_shift;
        // Labels are bare: the counts already sit in the sticky strip and the
        // rail on the same screen, and duplicating them costs the width the
        // fifth tab needs. Context sits right after Run: both answer "what is
        // this run doing now", and the strip reads in the order the digit
        // shortcuts pick.
        let tabs = [
            (InspectorTab::Run, self.text(TextKey::Run)),
            (InspectorTab::Context, self.text(TextKey::Context)),
            (InspectorTab::Goals, self.text(TextKey::Goals)),
            (InspectorTab::Subagents, self.text(TextKey::Subagents)),
            (InspectorTab::Background, self.text(TextKey::Background)),
        ]
        .into_iter()
        .enumerate()
        .map(|(index, (tab, label))| {
            let selected = self.snapshot.inspector.tab == tab;
            let button = div()
                .id(SharedString::from(format!("inspector-tab-{index}")))
                .debug_selector(move || format!("inspector-tab-{index}"))
                .role(Role::Tab)
                .focusable()
                .tab_stop(true)
                .focus_visible(|style| style.bg(cx.theme().accent))
                .aria_selected(selected)
                .aria_label(label)
                .relative()
                .flex_none()
                .cursor_pointer()
                .px(px(6.))
                .pt(px(8.))
                .pb(px(7.))
                .text_size(px(11.))
                .when(selected, |tab| {
                    tab.text_color(cx.theme().foreground)
                        .font_weight(gpui::FontWeight::MEDIUM)
                })
                .when(!selected, |tab| tab.text_color(cx.theme().muted_foreground))
                .child(label)
                .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                    this.select_inspector(tab, cx);
                }));
            if !selected {
                return button;
            }
            // The active underline wipes in from the left instead of appearing
            // whole, so the eye follows the tab the selection moved to.
            let underline = div()
                .absolute()
                .left_0()
                .bottom_0()
                .h(px(2.))
                .rounded_full()
                .bg(cx.theme().primary);
            let underline = if direct_motion {
                underline.w_full().into_any_element()
            } else {
                underline
                    .with_animation(
                        ("inspector-tab-underline", epoch),
                        Animation::new(Duration::from_millis(180)).with_easing(ease_out_cubic),
                        |bar, delta| bar.w(gpui::relative(delta)),
                    )
                    .into_any_element()
            };
            button.child(underline)
        })
        .collect::<Vec<_>>();
        let tab_buttons = tabs;
        let content = match self.snapshot.inspector.tab {
            InspectorTab::Run => self.render_run_inspector(cx),
            InspectorTab::Goals => self.render_goals_inspector(cx),
            InspectorTab::Subagents => self.render_subagents_inspector(cx),
            InspectorTab::Context => self.render_context_inspector(cx),
            InspectorTab::Background => self.render_background_inspector(cx),
        };
        let content = if direct_motion {
            div().child(content).into_any_element()
        } else {
            // The new page settles in from the side the user is travelling
            // toward: 10px out, easing to rest while it fades up, so a tab
            // switch reads as one motion rather than a hard cut.
            div()
                .child(content)
                .with_animation(
                    ("inspector-tab-content", epoch),
                    Animation::new(Duration::from_millis(200)).with_easing(ease_out_cubic),
                    move |body, delta| {
                        body.opacity(delta)
                            .relative()
                            .left(px((1.0 - delta) * 10.0 * shift))
                    },
                )
                .into_any_element()
        };
        let palette = theme::current(cx);
        v_flex()
            .id("run-inspector")
            .debug_selector(|| "run-inspector".into())
            .role(Role::Complementary)
            .aria_label(self.text(TextKey::RunInspector))
            .w(width)
            .h_full()
            .p(px(16.))
            .gap(px(14.))
            .font_family(theme::native_font_family())
            .bg(cx.theme().background)
            .child(
                v_flex()
                    .gap(px(2.))
                    .child(
                        div()
                            .text_size(px(10.5))
                            .font_semibold()
                            .text_color(palette.faint)
                            .child(match self.snapshot.language {
                                tact_catalog::CatalogLocale::En => "INSPECTOR",
                                tact_catalog::CatalogLocale::Zh => "检查器",
                            }),
                    )
                    .child(
                        div()
                            .text_size(px(24.))
                            .font_semibold()
                            .line_height(px(29.))
                            .child(match self.snapshot.language {
                                tact_catalog::CatalogLocale::En => "Run map",
                                tact_catalog::CatalogLocale::Zh => "运行图",
                            }),
                    ),
            )
            .child(
                h_flex()
                    .id("inspector-tabs")
                    .role(Role::TabList)
                    .aria_label(self.text(TextKey::RunInspector))
                    .w_full()
                    .border_b_1()
                    .border_color(cx.theme().border)
                    // A fifth tab does not always fit 318px, and text scale can
                    // widen every label. Scroll instead of clipping one away.
                    .overflow_x_scroll()
                    .children(tab_buttons),
            )
            .child(
                div()
                    .id("inspector-content")
                    .flex_1()
                    .w_full()
                    .min_h_0()
                    .min_w_0()
                    // The vertical scrollbar overlays the content edge; keep
                    // right-aligned values clear of it.
                    .pr(px(14.))
                    .overflow_y_scrollbar()
                    .child(content),
            )
    }

    fn kicker(text: impl Into<SharedString>, cx: &mut Context<DesktopRoot>) -> impl IntoElement {
        let palette = theme::current(cx);
        div()
            .text_size(px(10.5))
            .font_semibold()
            .text_color(palette.faint)
            .child(text.into())
    }

    fn context_gauge(ratio: f32, percent: u32, cx: &mut Context<DesktopRoot>) -> AnyElement {
        let track = cx.theme().muted;
        let fill = cx.theme().primary;
        let label = percent.to_string();
        div()
            .relative()
            .flex_none()
            .size(px(68.))
            .child(
                canvas(
                    |_, _, _| {},
                    move |bounds, _, window, _| {
                        let center = bounds.center();
                        let radius = bounds.size.width.min(bounds.size.height) / 2. - px(4.);
                        let mut ring = PathBuilder::stroke(px(4.));
                        ring.move_to(center + point(radius, px(0.)));
                        ring.arc_to(
                            point(radius, radius),
                            px(0.),
                            false,
                            true,
                            center + point(-radius, px(0.)),
                        );
                        ring.arc_to(
                            point(radius, radius),
                            px(0.),
                            false,
                            true,
                            center + point(radius, px(0.)),
                        );
                        if let Ok(path) = ring.build() {
                            window.paint_path(path, track);
                        }
                        if ratio > 0.0 {
                            let start = -std::f32::consts::FRAC_PI_2;
                            let end = start + std::f32::consts::TAU * ratio;
                            let from = center + point(radius * start.cos(), radius * start.sin());
                            let to = center + point(radius * end.cos(), radius * end.sin());
                            let mut arc = PathBuilder::stroke(px(5.));
                            arc.move_to(from);
                            arc.arc_to(point(radius, radius), px(0.), ratio > 0.5, true, to);
                            if let Ok(path) = arc.build() {
                                window.paint_path(path, fill);
                            }
                        }
                    },
                )
                .absolute()
                .inset_0(),
            )
            .child(
                div()
                    .absolute()
                    .inset_0()
                    .flex()
                    .items_center()
                    .justify_center()
                    .text_size(px(15.))
                    .font_semibold()
                    .child(label),
            )
            .into_any_element()
    }

    fn render_run_inspector(&self, cx: &mut Context<Self>) -> AnyElement {
        let palette = theme::current(cx);
        let runtime = &self.snapshot.runtime;
        let phase = run_phase_label(runtime.current_phase, self.snapshot.language);
        let total = runtime.usage.total_tokens;
        let window = self
            .snapshot
            .runtime
            .usage
            .context_window
            .filter(|window| *window > 0)
            .unwrap_or(200_000);
        let ratio = (total as f32 / window as f32).clamp(0.0, 1.0);
        let percent = (ratio * 100.0).round() as u32;
        let pending = self.snapshot.pending_gates.len();
        let title = self.snapshot.session.title.to_string();
        let tasks = &self.snapshot.inspector.tasks;
        let current = tasks.iter().position(|task| {
            matches!(
                task.status,
                tact_desktop_core::TaskStatusSnapshot::InProgress
            )
        });
        let agents = self.snapshot.inspector.subagents.len();
        let background = &self.snapshot.inspector.background;
        let model = runtime
            .model
            .clone()
            .unwrap_or_else(|| self.snapshot.composer.model.clone());
        let run_meta = if runtime.turns_taken > 0 {
            match self.snapshot.language {
                tact_catalog::CatalogLocale::En => {
                    format!("Turn {} · {model}", runtime.turns_taken)
                }
                tact_catalog::CatalogLocale::Zh => {
                    format!("第 {} 轮 · {model}", runtime.turns_taken)
                }
            }
        } else {
            model.to_string()
        };
        let (status_text, status_tone) = if pending > 0 {
            (
                match self.snapshot.language {
                    tact_catalog::CatalogLocale::En => "Waiting on permission",
                    tact_catalog::CatalogLocale::Zh => "等待权限",
                },
                StatusTone::Warn,
            )
        } else {
            let tone = match runtime.current_phase {
                tact_desktop_core::RunPhase::Idle => StatusTone::Muted,
                tact_desktop_core::RunPhase::Failed => StatusTone::Bad,
                tact_desktop_core::RunPhase::WaitingForGate => StatusTone::Warn,
                _ => StatusTone::Ok,
            };
            (phase, tone)
        };
        let gate_value = if pending > 0 {
            match self.snapshot.language {
                tact_catalog::CatalogLocale::En => "waiting",
                tact_catalog::CatalogLocale::Zh => "等待中",
            }
        } else {
            match self.snapshot.language {
                tact_catalog::CatalogLocale::En => "clear",
                tact_catalog::CatalogLocale::Zh => "无",
            }
        };
        let gate_tone = if pending > 0 {
            cx.theme().warning
        } else {
            cx.theme().success
        };
        let agents_tone = if agents > 0 {
            cx.theme().primary
        } else {
            cx.theme().muted_foreground
        };
        let background_tone = if background.is_empty() {
            cx.theme().muted_foreground
        } else {
            cx.theme().success
        };
        let activity_rows = background
            .iter()
            .take(2)
            .map(|task| {
                h_flex()
                    .w_full()
                    .min_w(px(0.))
                    .items_center()
                    .gap(px(8.))
                    .rounded(px(12.))
                    .border_1()
                    .border_color(cx.theme().border)
                    .bg(cx.theme().popover)
                    .shadow(theme::floating_shadow(cx))
                    .px(px(10.))
                    .py(px(8.))
                    .child(
                        div()
                            .flex_none()
                            .font_family(theme::MONO_FONT_FAMILY)
                            .text_size(px(10.))
                            .text_color(palette.faint)
                            .child(">_"),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w(px(0.))
                            .truncate()
                            .font_family(theme::MONO_FONT_FAMILY)
                            .text_size(px(10.5))
                            .text_color(cx.theme().foreground)
                            .child(task.command.to_string()),
                    )
                    .into_any_element()
            })
            .collect::<Vec<_>>();

        let latest_activity: AnyElement = if let Some(tool) = runtime.latest_tool_detail.clone() {
            let label = tool.label.clone();
            let (tone, status_label) = match tool.status {
                RowStatus::Pending => (StatusTone::Muted, self.text(TextKey::Pending)),
                RowStatus::Running => (StatusTone::Run, self.text(TextKey::Running)),
                RowStatus::Success | RowStatus::Resolved => {
                    (StatusTone::Ok, self.text(TextKey::Completed))
                }
                RowStatus::Failed => (StatusTone::Bad, self.text(TextKey::Failed)),
                RowStatus::Cancelled => (StatusTone::Warn, self.text(TextKey::Cancelled)),
                RowStatus::Unknown => (StatusTone::Muted, self.text(TextKey::Unknown)),
            };
            let duration = tool
                .duration_ms
                .map(crate::ui::background::format_duration_ms);
            let row = h_flex()
                .w_full()
                .min_w(px(0.))
                .items_center()
                .gap(px(8.))
                .rounded(px(12.))
                .border_1()
                .border_color(cx.theme().border)
                .bg(cx.theme().popover)
                .shadow(theme::floating_shadow(cx))
                .px(px(10.))
                .py(px(8.))
                .child(
                    div()
                        .flex_none()
                        .font_family(theme::MONO_FONT_FAMILY)
                        .text_size(px(10.))
                        .text_color(palette.faint)
                        .child(">_"),
                )
                .child(
                    div()
                        .flex_1()
                        .min_w(px(0.))
                        .truncate()
                        .font_family(theme::MONO_FONT_FAMILY)
                        .text_size(px(10.5))
                        .text_color(cx.theme().foreground)
                        .child(label.to_string()),
                )
                .child(status_pill(status_label, tone, cx))
                .when_some(duration, |row, duration| {
                    row.child(
                        div()
                            .flex_none()
                            .font_family(theme::MONO_FONT_FAMILY)
                            .text_size(px(10.))
                            .text_color(cx.theme().muted_foreground)
                            .child(duration),
                    )
                });
            if let (Some(group), Some(row_id)) = (tool.group, tool.row) {
                let weak = cx.weak_entity();
                row.id("inspector-latest-tool")
                    .debug_selector(|| "inspector-latest-tool".into())
                    .cursor_pointer()
                    .hover(|style| style.bg(cx.theme().muted))
                    .on_click(move |_: &ClickEvent, window, cx| {
                        let _ = weak.update(cx, |this, cx| {
                            let group_row = this.snapshot.transcript.iter().find_map(|candidate| {
                                let RowBody::ToolGroup(candidate_group) = &candidate.body else {
                                    return None;
                                };
                                if candidate.id != group {
                                    return None;
                                }
                                let expanded =
                                    candidate_group.items.iter().find_map(|item| match item {
                                        ToolGroupItem::Tool(tool) if tool.id == row_id => {
                                            Some(tool.expanded)
                                        }
                                        _ => None,
                                    });
                                Some((candidate_group.collapsed, expanded))
                            });
                            if let Some((collapsed, expanded)) = group_row {
                                if expanded != Some(true) {
                                    this.dispatch(DesktopIntent::ToggleTool {
                                        group,
                                        tool: row_id,
                                    });
                                }
                                if collapsed {
                                    this.dispatch(DesktopIntent::ToggleGroup { id: group });
                                }
                            }
                            this.remember_focus(window, cx);
                            this.open_transcript_reader(ReaderRef::ToolOutput(row_id), cx);
                            let inline = crate::ui::layout::layout(
                                f32::from(window.viewport_size().width),
                                this.snapshot.text_scale,
                                this.left_visible,
                                true,
                            )
                            .inspector_inline;
                            if !inline {
                                this.right_visible = false;
                                this.restore_focus(window, cx);
                            }
                            cx.notify();
                        });
                    })
                    .into_any_element()
            } else {
                row.debug_selector(|| "inspector-latest-tool".into())
                    .into_any_element()
            }
        } else {
            v_flex()
                .w_full()
                .min_w(px(0.))
                .gap(px(6.))
                .children(activity_rows)
                .into_any_element()
        };

        v_flex()
            .id("run-inspector-content")
            .role(Role::Region)
            .aria_label(self.text(TextKey::Run))
            .w_full()
            .min_w(px(0.))
            .gap(px(14.))
            .child(
                v_flex()
                    .w_full()
                    .min_w(px(0.))
                    .rounded(px(14.))
                    .border_1()
                    .border_color(cx.theme().border)
                    .bg(cx.theme().popover)
                    .shadow(theme::floating_shadow(cx))
                    .p(px(14.))
                    .child(
                        h_flex()
                            .gap(px(12.))
                            .items_center()
                            .child(Self::context_gauge(ratio, percent, cx))
                            .child(
                                v_flex()
                                    .flex_1()
                                    .min_w(px(0.))
                                    .gap(px(5.))
                                    .child(Self::kicker(
                                        match self.snapshot.language {
                                            tact_catalog::CatalogLocale::En => "ACTIVE RUN",
                                            tact_catalog::CatalogLocale::Zh => "活动运行",
                                        },
                                        cx,
                                    ))
                                    .child(
                                        div()
                                            .text_size(px(15.))
                                            .font_semibold()
                                            .line_height(px(20.))
                                            .truncate()
                                            .child(title),
                                    )
                                    .child(status_pill(status_text, status_tone, cx))
                                    .child(
                                        div()
                                            .truncate()
                                            .font_family(theme::MONO_FONT_FAMILY)
                                            .text_size(px(10.5))
                                            .text_color(cx.theme().muted_foreground)
                                            .child(run_meta),
                                    ),
                            ),
                    ),
            )
            .when_some(current, |column, index| {
                let task = &tasks[index];
                column.child(
                    v_flex()
                        .w_full()
                        .min_w(px(0.))
                        .gap(px(6.))
                        .child(
                            h_flex()
                                .justify_between()
                                .child(Self::kicker(
                                    match self.snapshot.language {
                                        tact_catalog::CatalogLocale::En => "CURRENT STEP",
                                        tact_catalog::CatalogLocale::Zh => "当前步骤",
                                    },
                                    cx,
                                ))
                                .child(Self::kicker(
                                    format!("{:02} / {:02}", index + 1, tasks.len()),
                                    cx,
                                )),
                        )
                        .child(
                            v_flex()
                                .w_full()
                                .min_w(px(0.))
                                .rounded(px(14.))
                                .border_1()
                                .border_color(cx.theme().primary.opacity(0.35))
                                .bg(cx.theme().popover)
                                .shadow(theme::floating_shadow(cx))
                                .p(px(12.))
                                .gap(px(4.))
                                .child(
                                    h_flex()
                                        .gap(px(8.))
                                        .items_center()
                                        .min_w(px(0.))
                                        .child(
                                            div()
                                                .flex_none()
                                                .size(px(22.))
                                                .rounded_full()
                                                .border_1()
                                                .border_color(cx.theme().primary)
                                                .font_family(theme::MONO_FONT_FAMILY)
                                                .text_size(px(10.))
                                                .text_color(cx.theme().primary)
                                                .flex()
                                                .items_center()
                                                .justify_center()
                                                .child(format!("{:02}", index + 1)),
                                        )
                                        .child(
                                            div()
                                                .flex_1()
                                                .min_w(px(0.))
                                                .truncate()
                                                .text_size(px(13.))
                                                .font_semibold()
                                                .child(task.subject.to_string()),
                                        ),
                                )
                                .child(
                                    div()
                                        .pl(px(30.))
                                        .text_size(px(11.))
                                        .text_color(cx.theme().muted_foreground)
                                        .child(task.owner.to_string()),
                                ),
                        ),
                )
            })
            .child(
                v_flex()
                    .w_full()
                    .min_w(px(0.))
                    .gap(px(6.))
                    .child(
                        h_flex()
                            .w_full()
                            .justify_between()
                            .items_center()
                            .child(Self::kicker(
                                match self.snapshot.language {
                                    tact_catalog::CatalogLocale::En => "THREAD SIGNALS",
                                    tact_catalog::CatalogLocale::Zh => "线程信号",
                                },
                                cx,
                            ))
                            .child(live_indicator(cx)),
                    )
                    .child(
                        div()
                            .w_full()
                            .grid()
                            .grid_cols(2)
                            .gap(px(8.))
                            .child(signal_tile(
                                self.text(TextKey::MainAgent).to_string(),
                                phase.to_string(),
                                cx.theme().success,
                                cx,
                            ))
                            .child(signal_tile(
                                match self.snapshot.language {
                                    tact_catalog::CatalogLocale::En => "Permission gate",
                                    tact_catalog::CatalogLocale::Zh => "权限门",
                                }
                                .to_string(),
                                gate_value.to_string(),
                                gate_tone,
                                cx,
                            ))
                            .child(signal_tile(
                                self.text(TextKey::Subagents).to_string(),
                                agents.to_string(),
                                agents_tone,
                                cx,
                            ))
                            .child(signal_tile(
                                self.text(TextKey::Background).to_string(),
                                background.len().to_string(),
                                background_tone,
                                cx,
                            )),
                    ),
            )
            .child(
                v_flex()
                    .w_full()
                    .min_w(px(0.))
                    .gap(px(6.))
                    .child(
                        h_flex()
                            .w_full()
                            .justify_between()
                            .items_center()
                            .child(Self::kicker(
                                match self.snapshot.language {
                                    tact_catalog::CatalogLocale::En => "LATEST ACTIVITY",
                                    tact_catalog::CatalogLocale::Zh => "最近活动",
                                },
                                cx,
                            ))
                            .child(live_indicator(cx)),
                    )
                    .child(latest_activity),
            )
            .child(
                div()
                    .pt(px(2.))
                    .font_family(theme::MONO_FONT_FAMILY)
                    .text_size(px(10.))
                    .text_color(palette.faint)
                    .child(match self.snapshot.language {
                        tact_catalog::CatalogLocale::En => {
                            "Ctrl 1-5 · Inspect without losing the run"
                        }
                        tact_catalog::CatalogLocale::Zh => "Ctrl 1-5 · 检查而不离开运行",
                    }),
            )
            .into_any_element()
    }

    /// The Background inspector: every background task this session started,
    /// running ones first.
    ///
    /// Ordering mirrors the sticky task strip — what is still moving leads —
    /// and within a group the most recently started task comes first, so the
    /// top row is always the newest activity.
    fn render_background_inspector(&self, cx: &mut Context<Self>) -> AnyElement {
        let tasks = &self.snapshot.inspector.background;
        let running = tasks
            .iter()
            .filter(|task| task.status == tact_desktop_core::BackgroundTaskStatusSnapshot::Running)
            .count();
        let mut ordered: Vec<&tact_desktop_core::BackgroundTaskView> = tasks.iter().collect();
        ordered.sort_by_key(|task| {
            let running = task.status == tact_desktop_core::BackgroundTaskStatusSnapshot::Running;
            (
                std::cmp::Reverse(running),
                std::cmp::Reverse(task.started_at),
            )
        });
        let rows = self.background_task_rows_for(&ordered, cx);
        let live_tone = if running > 0 {
            cx.theme().primary
        } else {
            cx.theme().muted_foreground
        };
        v_flex()
            .w_full()
            .min_w(px(0.))
            .gap(px(14.))
            .child(
                h_flex()
                    .id("background-inspector-summary")
                    .debug_selector(|| "background-inspector-summary".into())
                    .w_full()
                    .items_center()
                    .justify_between()
                    .gap(px(8.))
                    .child(
                        h_flex()
                            .items_center()
                            .gap(px(7.))
                            .child(Self::kicker(
                                self.text(TextKey::Background).to_uppercase(),
                                cx,
                            ))
                            .child(
                                div()
                                    .id("background-inspector-running")
                                    .debug_selector(|| "background-inspector-running".into())
                                    .flex_none()
                                    .font_family(theme::MONO_FONT_FAMILY)
                                    .text_size(px(10.))
                                    .font_semibold()
                                    .px(px(6.))
                                    .py(px(1.))
                                    .rounded_full()
                                    .bg(cx.theme().muted)
                                    .text_color(cx.theme().muted_foreground)
                                    .child(format!("{running}/{}", tasks.len())),
                            ),
                    )
                    .child(
                        h_flex()
                            .flex_none()
                            .items_center()
                            .gap(px(5.))
                            .font_family(theme::MONO_FONT_FAMILY)
                            .text_size(px(10.))
                            .text_color(cx.theme().muted_foreground)
                            .child(div().size(px(5.)).rounded_full().bg(live_tone))
                            .child(match self.snapshot.language {
                                tact_catalog::CatalogLocale::En => {
                                    format!("{running} running")
                                }
                                tact_catalog::CatalogLocale::Zh => {
                                    format!("{running} 运行中")
                                }
                            }),
                    ),
            )
            .when(tasks.is_empty(), |column| {
                column.child(
                    div()
                        .text_sm()
                        .text_color(cx.theme().muted_foreground)
                        .child(self.text(TextKey::NoItems)),
                )
            })
            .children(rows)
            .into_any_element()
    }

    fn background_task_rows_for(
        &self,
        tasks: &[&tact_desktop_core::BackgroundTaskView],
        cx: &mut Context<Self>,
    ) -> Vec<AnyElement> {
        let palette = theme::current(cx);
        let now_ms = chrono::Utc::now().timestamp_millis();
        let open_label = format!("{} ↗", self.text(TextKey::OpenOutput));
        tasks
            .iter()
            .map(|task| {
                let status_label = background_status_label(task.status, self.snapshot.language);
                let meta = crate::ui::background::meta_label(task, now_ms, status_label);
                let elapsed = crate::ui::background::elapsed_label(task, now_ms);
                let tone = match task.status {
                    tact_desktop_core::BackgroundTaskStatusSnapshot::Running => StatusTone::Run,
                    tact_desktop_core::BackgroundTaskStatusSnapshot::Completed => StatusTone::Ok,
                    tact_desktop_core::BackgroundTaskStatusSnapshot::Error => StatusTone::Bad,
                };
                let running =
                    task.status == tact_desktop_core::BackgroundTaskStatusSnapshot::Running;
                let tail = plain_tail_line(&task.output_tail);
                v_flex()
                    .id(SharedString::from(format!(
                        "inspector-background-{}",
                        task.id
                    )))
                    .debug_selector({
                        let selector = format!("background-row-{}", task.id);
                        move || selector.clone()
                    })
                    .role(Role::Status)
                    .aria_label(format!("{meta} · {}", task.command))
                    .w_full()
                    .min_w(px(0.))
                    .gap(px(8.))
                    .rounded(px(14.))
                    .border_1()
                    .border_color(cx.theme().border)
                    .bg(cx.theme().popover)
                    .shadow(theme::floating_shadow(cx))
                    .p(px(12.))
                    .child(
                        h_flex()
                            .w_full()
                            .items_center()
                            .gap(px(7.))
                            .child(status_pill(status_label, tone, cx))
                            .when_some(elapsed, |row, elapsed| {
                                row.child(
                                    div()
                                        .ml_auto()
                                        .flex_none()
                                        .font_family(theme::MONO_FONT_FAMILY)
                                        .text_size(px(10.))
                                        .text_color(cx.theme().muted_foreground)
                                        .child(elapsed),
                                )
                            }),
                    )
                    .child(
                        v_flex()
                            .w_full()
                            .min_w(px(0.))
                            .gap(px(3.))
                            .rounded(px(6.))
                            .bg(palette.code_bg)
                            .px(px(8.))
                            .py(px(7.))
                            .child(
                                div()
                                    .w_full()
                                    .min_w(px(0.))
                                    .line_clamp(2)
                                    .font_family(theme::MONO_FONT_FAMILY)
                                    .text_size(px(10.5))
                                    .line_height(px(15.))
                                    .text_color(cx.theme().foreground)
                                    .child(task.command.to_string()),
                            )
                            .when_some(tail, |block, tail| {
                                block.child(
                                    div()
                                        .w_full()
                                        .min_w(px(0.))
                                        .line_clamp(1)
                                        .font_family(theme::MONO_FONT_FAMILY)
                                        .text_size(px(10.))
                                        .line_height(px(14.))
                                        .text_color(cx.theme().muted_foreground)
                                        .child(format!("↳ {tail}")),
                                )
                            }),
                    )
                    .when_some(task.output_path.clone(), |card, path| {
                        card.child(
                            div()
                                .w_full()
                                .min_w(px(0.))
                                .truncate()
                                .font_family(theme::MONO_FONT_FAMILY)
                                .text_size(px(9.5))
                                .text_color(palette.faint)
                                .child(format!("log · {path}")),
                        )
                    })
                    .child(
                        h_flex()
                            .w_full()
                            .items_center()
                            .flex_wrap()
                            .gap(px(5.))
                            .child(
                                pill_button(
                                    format!("open-background-{}", task.id),
                                    open_label.clone(),
                                    ButtonTone::Secondary,
                                    cx,
                                )
                                .debug_selector({
                                    let selector = format!("open-background-{}", task.id);
                                    move || selector.clone()
                                })
                                .on_click(cx.listener({
                                    let id = task.id.to_string();
                                    move |this, _: &ClickEvent, window, cx| {
                                        this.remember_focus(window, cx);
                                        this.open_transcript_reader(
                                            ReaderRef::Background(id.clone()),
                                            cx,
                                        );
                                    }
                                })),
                            )
                            .when(running, |row| {
                                row.child(
                                    pill_button(
                                        format!("stop-{}", task.id),
                                        self.text(TextKey::Stop),
                                        ButtonTone::Danger,
                                        cx,
                                    )
                                    .debug_selector({
                                        let selector = format!("stop-{}", task.id);
                                        move || selector.clone()
                                    })
                                    .on_click(cx.listener({
                                        let id = task.id.to_string();
                                        move |this, _: &ClickEvent, _, _| {
                                            this.dispatch(DesktopIntent::CancelBackgroundTask {
                                                task_id: id.clone(),
                                            });
                                        }
                                    })),
                                )
                            }),
                    )
                    .into_any_element()
            })
            .collect()
    }

    fn render_goals_inspector(&self, cx: &mut Context<Self>) -> AnyElement {
        let create_goal = self.text(TextKey::CreateGoal);
        let objective_label = argument_label("objective", self.snapshot.language);
        let palette = theme::current(cx);
        let goals = self
            .snapshot
            .inspector
            .goals
            .iter()
            .enumerate()
            .map(|(goal_index, goal)| {
                let snapshot = goal.snapshot.clone();
                let summary = snapshot
                    .as_ref()
                    .map(|goal| {
                        format!(
                            "{} · {}",
                            goal.objective
                                .lines()
                                .next()
                                .unwrap_or(self.text(TextKey::Goals)),
                            goal_status_label(goal.status, self.snapshot.language)
                        )
                    })
                    .unwrap_or_else(|| self.text(TextKey::NoGoalSnapshot).into());
                let Some(snapshot) = snapshot else {
                    return v_flex()
                        .w_full()
                        .rounded(px(14.))
                        .border_1()
                        .border_color(cx.theme().border)
                        .bg(cx.theme().popover)
                        .shadow(theme::floating_shadow(cx))
                        .p(px(14.))
                        .text_sm()
                        .child(summary)
                        .into_any_element();
                };
                let goal_id = snapshot.id.clone();
                let steer_id = goal_id.clone();
                let accept_id = goal_id.clone();
                let status_label = goal_status_label(snapshot.status, self.snapshot.language);
                let status_tone = match snapshot.status {
                    tact_desktop_core::GoalStatusSnapshot::Running => StatusTone::Run,
                    tact_desktop_core::GoalStatusSnapshot::Queued
                    | tact_desktop_core::GoalStatusSnapshot::Draft => StatusTone::Muted,
                    tact_desktop_core::GoalStatusSnapshot::WaitingUser
                    | tact_desktop_core::GoalStatusSnapshot::WaitingPermission
                    | tact_desktop_core::GoalStatusSnapshot::Verifying
                    | tact_desktop_core::GoalStatusSnapshot::Paused => StatusTone::Warn,
                    tact_desktop_core::GoalStatusSnapshot::Succeeded => StatusTone::Ok,
                    tact_desktop_core::GoalStatusSnapshot::Failed => StatusTone::Bad,
                    tact_desktop_core::GoalStatusSnapshot::Cancelled => StatusTone::Muted,
                };
                let goal_title = if snapshot.title.is_empty() {
                    snapshot.objective.clone()
                } else {
                    snapshot.title.clone()
                };
                let task_ratio = if snapshot.task_total == 0 {
                    0.0
                } else {
                    snapshot.task_completed as f32 / snapshot.task_total as f32
                };
                let criteria_ratio = if snapshot.acceptance.required == 0 {
                    0.0
                } else {
                    snapshot.acceptance.passed as f32 / snapshot.acceptance.required as f32
                };
                let (pending_word, passed_word, rejected_word) = match self.snapshot.language {
                    tact_catalog::CatalogLocale::En => ("pending", "passed", "rejected"),
                    tact_catalog::CatalogLocale::Zh => ("待验收", "通过", "驳回"),
                };
                let budget = snapshot.run_budget.as_ref().map(|budget| {
                    let elapsed = if budget.elapsed_ms >= 1_000
                        && budget.elapsed_ms < 60_000
                        && budget.elapsed_ms % 1_000 == 0
                    {
                        format!("{}s", budget.elapsed_ms / 1_000)
                    } else {
                        crate::ui::background::format_duration_ms(budget.elapsed_ms)
                    };
                    match self.snapshot.language {
                        tact_catalog::CatalogLocale::Zh => format!(
                            "{} / {} 轮 · {}",
                            budget.turns_used, budget.turn_limit, elapsed
                        ),
                        tact_catalog::CatalogLocale::En => format!(
                            "{} / {} turns · {}",
                            budget.turns_used, budget.turn_limit, elapsed
                        ),
                    }
                });
                let mut details = vec![
                    (
                        self.text(TextKey::Phase),
                        goal_phase_label(snapshot.phase, self.snapshot.language).to_string(),
                    ),
                    (
                        self.text(TextKey::Criteria),
                        format!(
                            "{} / {}",
                            snapshot.acceptance.passed, snapshot.acceptance.required
                        ),
                    ),
                    (
                        self.text(TextKey::Acceptance),
                        format!(
                            "{} + {} - {}",
                            snapshot.acceptance.pending,
                            snapshot.acceptance.passed,
                            snapshot.acceptance.rejected
                        ),
                    ),
                    (
                        self.text(TextKey::Tasks),
                        format!("{}/{}", snapshot.task_completed, snapshot.task_total),
                    ),
                    (
                        self.text(TextKey::RunBudget),
                        budget.clone().unwrap_or_else(|| "—".into()),
                    ),
                ];
                if let Some(reason) = snapshot.wait_reason.as_deref() {
                    details.push((
                        self.text(TextKey::WaitReason),
                        localized_wait_reason(reason, self.snapshot.language),
                    ));
                }
                let mut actions = Vec::new();
                if matches!(
                    snapshot.status,
                    tact_desktop_core::GoalStatusSnapshot::Running
                        | tact_desktop_core::GoalStatusSnapshot::Queued
                        | tact_desktop_core::GoalStatusSnapshot::WaitingUser
                        | tact_desktop_core::GoalStatusSnapshot::WaitingPermission
                        | tact_desktop_core::GoalStatusSnapshot::Verifying
                ) {
                    actions.push(
                        action_button(
                            format!("goal-pause-{goal_id}"),
                            self.text(TextKey::Pause),
                            ButtonTone::Secondary,
                            goal_invoke("pause", &goal_id, None),
                            cx,
                        )
                        .into_any_element(),
                    );
                }
                if snapshot.status == tact_desktop_core::GoalStatusSnapshot::Paused {
                    actions.push(
                        action_button(
                            format!("goal-resume-{goal_id}"),
                            self.text(TextKey::Resume),
                            ButtonTone::Secondary,
                            goal_invoke("resume", &goal_id, None),
                            cx,
                        )
                        .into_any_element(),
                    );
                }
                if !snapshot.status.is_terminal() {
                    actions.push(
                        action_button(
                            format!("goal-cancel-{goal_id}"),
                            self.text(TextKey::Cancel),
                            ButtonTone::Danger,
                            goal_invoke("cancel", &goal_id, None),
                            cx,
                        )
                        .into_any_element(),
                    );
                }
                actions.push(
                    form_action_button(
                        format!("goal-steer-{goal_id}"),
                        self.text(TextKey::Steer),
                        FormAction::SteerGoal(steer_id),
                        cx,
                    )
                    .into_any_element(),
                );
                if snapshot.status == tact_desktop_core::GoalStatusSnapshot::WaitingUser {
                    actions.push(
                        form_action_button(
                            format!("goal-accept-{goal_id}"),
                            self.text(TextKey::Accept),
                            FormAction::AcceptGoal(accept_id),
                            cx,
                        )
                        .into_any_element(),
                    );
                }
                actions.push(
                    action_button(
                        format!("goal-archive-{goal_id}"),
                        if snapshot.archived {
                            self.text(TextKey::Unarchive)
                        } else {
                            self.text(TextKey::Archive)
                        },
                        ButtonTone::Ghost,
                        goal_invoke(
                            if snapshot.archived {
                                "unarchive"
                            } else {
                                "archive"
                            },
                            &goal_id,
                            None,
                        ),
                        cx,
                    )
                    .into_any_element(),
                );
                let criteria = snapshot
                    .criteria
                    .iter()
                    .map(|criterion| {
                        let (mark_tone, mark_glyph, text_done) = match criterion.status {
                            tact_desktop_core::GoalCriterionStatusSnapshot::Passed => {
                                (StatusTone::Ok, "✓", true)
                            }
                            tact_desktop_core::GoalCriterionStatusSnapshot::Rejected => {
                                (StatusTone::Bad, "✕", true)
                            }
                            tact_desktop_core::GoalCriterionStatusSnapshot::Pending => {
                                (StatusTone::Muted, "", false)
                            }
                        };
                        let mark = match mark_tone {
                            StatusTone::Muted => div()
                                .flex_none()
                                .size(px(15.))
                                .rounded_full()
                                .border_1()
                                .border_color(palette.input)
                                .into_any_element(),
                            _ => div()
                                .flex_none()
                                .size(px(15.))
                                .rounded_full()
                                .flex()
                                .items_center()
                                .justify_center()
                                .text_size(px(9.))
                                .font_weight(gpui::FontWeight::BOLD)
                                .bg(if mark_tone == StatusTone::Ok {
                                    cx.theme().success.opacity(0.14)
                                } else {
                                    cx.theme().danger.opacity(0.12)
                                })
                                .text_color(if mark_tone == StatusTone::Ok {
                                    cx.theme().success
                                } else {
                                    cx.theme().danger
                                })
                                .child(mark_glyph)
                                .into_any_element(),
                        };
                        h_flex()
                            .w_full()
                            .min_w(px(0.))
                            .items_center()
                            .gap(px(8.))
                            .child(mark)
                            .child(
                                div()
                                    .flex_1()
                                    .min_w(px(0.))
                                    .line_clamp(2)
                                    .text_size(px(11.5))
                                    .line_height(px(16.))
                                    .when(text_done, |text| {
                                        text.text_color(cx.theme().muted_foreground)
                                    })
                                    .when(!text_done, |text| text.text_color(cx.theme().foreground))
                                    .child(criterion.description.clone()),
                            )
                            .child(
                                div()
                                    .flex_none()
                                    .font_family(theme::MONO_FONT_FAMILY)
                                    .text_size(px(9.5))
                                    .text_color(palette.faint)
                                    .child(match self.snapshot.language {
                                        tact_catalog::CatalogLocale::En => {
                                            format!("{} ev", criterion.evidence_count)
                                        }
                                        tact_catalog::CatalogLocale::Zh => {
                                            format!("{} 条", criterion.evidence_count)
                                        }
                                    }),
                            )
                            .into_any_element()
                    })
                    .collect::<Vec<_>>();
                v_flex()
                    .id(SharedString::from(format!("goal-{}", snapshot.id)))
                    .role(Role::Status)
                    .aria_label(format!(
                        "{summary} · {}",
                        details
                            .iter()
                            .map(|(label, value)| format!("{label}: {value}"))
                            .collect::<Vec<_>>()
                            .join(" · ")
                    ))
                    .w_full()
                    .min_w(px(0.))
                    .gap(px(10.))
                    .rounded(px(14.))
                    .border_1()
                    .border_color(cx.theme().border)
                    .bg(cx.theme().popover)
                    .shadow(theme::floating_shadow(cx))
                    .p(px(14.))
                    .child(
                        h_flex()
                            .w_full()
                            .items_center()
                            .justify_between()
                            .gap(px(8.))
                            .child(status_pill(status_label, status_tone, cx))
                            .child(Self::kicker(format!("#{}", goal_index + 1), cx)),
                    )
                    .child(
                        div()
                            .w_full()
                            .min_w(px(0.))
                            .line_clamp(2)
                            .text_size(px(13.5))
                            .font_semibold()
                            .line_height(px(18.))
                            .child(goal_title),
                    )
                    .child(
                        div()
                            .w_full()
                            .grid()
                            .grid_cols(2)
                            .gap_x(px(12.))
                            .gap_y(px(10.))
                            .child(
                                v_flex()
                                    .min_w(px(0.))
                                    .gap(px(5.))
                                    .child(
                                        h_flex()
                                            .w_full()
                                            .justify_between()
                                            .items_center()
                                            .text_size(px(10.))
                                            .text_color(cx.theme().muted_foreground)
                                            .child(self.text(TextKey::Tasks))
                                            .child(
                                                div()
                                                    .font_family(theme::MONO_FONT_FAMILY)
                                                    .font_semibold()
                                                    .text_color(cx.theme().foreground)
                                                    .child(format!(
                                                        "{}/{}",
                                                        snapshot.task_completed,
                                                        snapshot.task_total
                                                    )),
                                            ),
                                    )
                                    .child(thin_bar(
                                        task_ratio,
                                        if snapshot.task_total > 0
                                            && snapshot.task_completed >= snapshot.task_total
                                        {
                                            cx.theme().success
                                        } else {
                                            cx.theme().primary
                                        },
                                        cx,
                                    )),
                            )
                            .child(
                                v_flex()
                                    .min_w(px(0.))
                                    .gap(px(5.))
                                    .child(
                                        h_flex()
                                            .w_full()
                                            .justify_between()
                                            .items_center()
                                            .text_size(px(10.))
                                            .text_color(cx.theme().muted_foreground)
                                            .child(self.text(TextKey::Criteria))
                                            .child(
                                                div()
                                                    .font_family(theme::MONO_FONT_FAMILY)
                                                    .font_semibold()
                                                    .text_color(cx.theme().foreground)
                                                    .child(format!(
                                                        "{}/{}",
                                                        snapshot.acceptance.passed,
                                                        snapshot.acceptance.required
                                                    )),
                                            ),
                                    )
                                    .child(thin_bar(
                                        criteria_ratio,
                                        if snapshot.acceptance.required > 0
                                            && snapshot.acceptance.passed
                                                >= snapshot.acceptance.required
                                        {
                                            cx.theme().success
                                        } else {
                                            cx.theme().primary
                                        },
                                        cx,
                                    )),
                            ),
                    )
                    .child(
                        h_flex()
                            .w_full()
                            .flex_wrap()
                            .gap(px(5.))
                            .child(chip(
                                format!("{} {pending_word}", snapshot.acceptance.pending),
                                StatusTone::Warn,
                                cx,
                            ))
                            .child(chip(
                                format!("{} {passed_word}", snapshot.acceptance.passed),
                                StatusTone::Ok,
                                cx,
                            ))
                            .child(chip(
                                format!("{} {rejected_word}", snapshot.acceptance.rejected),
                                if snapshot.acceptance.rejected > 0 {
                                    StatusTone::Bad
                                } else {
                                    StatusTone::Muted
                                },
                                cx,
                            )),
                    )
                    .child(div().w_full().h(px(1.)).bg(cx.theme().border))
                    .child(kv_row(
                        self.text(TextKey::Phase).to_string(),
                        goal_phase_label(snapshot.phase, self.snapshot.language).to_string(),
                        cx,
                    ))
                    .when_some(budget, |card, budget| {
                        card.child(kv_row(
                            self.text(TextKey::RunBudget).to_string(),
                            budget,
                            cx,
                        ))
                    })
                    .when_some(snapshot.wait_reason.as_deref(), |card, reason| {
                        card.child(kv_row(
                            self.text(TextKey::WaitReason).to_string(),
                            localized_wait_reason(reason, self.snapshot.language),
                            cx,
                        ))
                    })
                    .when(!criteria.is_empty(), |card| {
                        card.child(div().w_full().h(px(1.)).bg(cx.theme().border))
                            .child(
                                v_flex()
                                    .w_full()
                                    .min_w(px(0.))
                                    .gap(px(8.))
                                    .children(criteria),
                            )
                    })
                    .child(h_flex().w_full().flex_wrap().gap(px(5.)).children(actions))
                    .into_any_element()
            })
            .collect::<Vec<_>>();
        v_flex()
            .w_full()
            .min_w(px(0.))
            .gap(px(14.))
            .children(goals)
            .child(
                div()
                    .id("create-goal")
                    .role(Role::Button)
                    .focusable()
                    .tab_stop(true)
                    .focus_visible(|style| style.bg(cx.theme().accent))
                    .aria_label(create_goal)
                    .cursor_pointer()
                    .w_full()
                    .h(px(34.))
                    .rounded(px(12.))
                    .border_1()
                    .border_color(palette.input)
                    .flex()
                    .items_center()
                    .justify_center()
                    .gap(px(5.))
                    .text_size(px(12.))
                    .text_color(cx.theme().muted_foreground)
                    .hover(|style| style.border_color(cx.theme().primary).bg(cx.theme().accent))
                    .child(format!("＋ {create_goal}"))
                    .on_click(cx.listener(move |this, _: &ClickEvent, window, cx| {
                        this.remember_focus(window, cx);
                        this.set_form(
                            FormState {
                                title: create_goal.into(),
                                action: FormAction::CreateGoal,
                                field: Some(objective_label.into()),
                                required: true,
                                choice: None,
                            },
                            window,
                            cx,
                        );
                    })),
            )
            .into_any_element()
    }

    fn render_subagents_inspector(&self, cx: &mut Context<Self>) -> AnyElement {
        let palette = theme::current(cx);
        let language = self.snapshot.language;
        let total = self.snapshot.inspector.subagents.len();
        let running = self
            .snapshot
            .inspector
            .subagents
            .iter()
            .filter(|agent| agent.status == tact_desktop_core::SubagentStatusSnapshot::Running)
            .count();
        let open_label = match language {
            tact_catalog::CatalogLocale::En => "Open transcript ↗",
            tact_catalog::CatalogLocale::Zh => "打开记录 ↗",
        };
        let rows = self
            .snapshot
            .inspector
            .subagents
            .iter()
            .map(|agent| {
                let model = agent.model.as_deref().unwrap_or("—");
                let total_tokens = agent.context.total_tokens as u64;
                let window = agent.context.context_window.unwrap_or(0) as u64;
                let known = window > 0;
                let ratio = if known {
                    (total_tokens as f32 / window as f32).clamp(0.0, 1.0)
                } else {
                    0.0
                };
                let context_tone = if ratio >= 0.85 {
                    cx.theme().danger
                } else if ratio >= 0.65 {
                    cx.theme().warning
                } else {
                    cx.theme().primary
                };
                let context_text = if known {
                    format!(
                        "{} / {} · {:.0}%",
                        format_tokens(total_tokens),
                        format_tokens(window),
                        ratio * 100.0
                    )
                } else {
                    format_tokens(total_tokens)
                };
                let last_activity = agent.last_activity.as_deref().unwrap_or("—");
                let status_label = subagent_status_label(agent.status, language);
                let status_tone = match agent.status {
                    tact_desktop_core::SubagentStatusSnapshot::Running => StatusTone::Run,
                    tact_desktop_core::SubagentStatusSnapshot::Completed => StatusTone::Ok,
                    tact_desktop_core::SubagentStatusSnapshot::Failed => StatusTone::Bad,
                    tact_desktop_core::SubagentStatusSnapshot::Cancelled => StatusTone::Muted,
                };
                let elapsed = crate::ui::background::format_duration_ms(agent.elapsed_ms);
                let title = if agent.summary.trim().is_empty() {
                    agent.child_id.to_string()
                } else {
                    agent.summary.to_string()
                };
                v_flex()
                    .id(SharedString::from(format!(
                        "inspector-subagent-{}",
                        agent.child_id
                    )))
                    .role(Role::Status)
                    .aria_label(format!(
                        "{} · {} · {} · {}",
                        agent.child_id, status_label, model, agent.summary
                    ))
                    .w_full()
                    .min_w(px(0.))
                    .gap(px(8.))
                    .rounded(px(14.))
                    .border_1()
                    .border_color(cx.theme().border)
                    .bg(cx.theme().popover)
                    .shadow(theme::floating_shadow(cx))
                    .p(px(12.))
                    .child(
                        h_flex()
                            .w_full()
                            .items_center()
                            .gap(px(7.))
                            .child(status_pill(status_label, status_tone, cx))
                            .child(
                                div()
                                    .flex_none()
                                    .font_family(theme::MONO_FONT_FAMILY)
                                    .text_size(px(10.))
                                    .text_color(cx.theme().muted_foreground)
                                    .bg(cx.theme().muted)
                                    .px(px(6.))
                                    .py(px(2.))
                                    .rounded(px(5.))
                                    .child(agent.child_id.to_string()),
                            )
                            .child(
                                div()
                                    .ml_auto()
                                    .flex_none()
                                    .font_family(theme::MONO_FONT_FAMILY)
                                    .text_size(px(10.))
                                    .text_color(cx.theme().muted_foreground)
                                    .child(elapsed),
                            ),
                    )
                    .child(
                        div()
                            .w_full()
                            .min_w(px(0.))
                            .line_clamp(2)
                            .text_size(px(12.5))
                            .font_semibold()
                            .line_height(px(17.))
                            .child(title),
                    )
                    .child(
                        div()
                            .w_full()
                            .min_w(px(0.))
                            .truncate()
                            .font_family(theme::MONO_FONT_FAMILY)
                            .text_size(px(10.))
                            .text_color(cx.theme().muted_foreground)
                            .child(model.to_string()),
                    )
                    .child(
                        v_flex()
                            .w_full()
                            .min_w(px(0.))
                            .gap(px(4.))
                            .child(
                                h_flex()
                                    .w_full()
                                    .justify_between()
                                    .items_center()
                                    .gap(px(8.))
                                    .text_size(px(10.))
                                    .text_color(cx.theme().muted_foreground)
                                    .child(self.text(TextKey::Context))
                                    .child(
                                        div()
                                            .min_w(px(0.))
                                            .truncate()
                                            .font_family(theme::MONO_FONT_FAMILY)
                                            .font_weight(gpui::FontWeight::MEDIUM)
                                            .text_color(cx.theme().foreground)
                                            .child(context_text),
                                    ),
                            )
                            .child(thin_bar(ratio, context_tone, cx)),
                    )
                    .child(
                        v_flex()
                            .w_full()
                            .min_w(px(0.))
                            .gap(px(4.))
                            .child(Self::kicker(
                                self.text(TextKey::LastActivity).to_uppercase(),
                                cx,
                            ))
                            .child(
                                div()
                                    .w_full()
                                    .min_w(px(0.))
                                    .line_clamp(2)
                                    .rounded(px(6.))
                                    .bg(palette.code_bg)
                                    .px(px(8.))
                                    .py(px(7.))
                                    .font_family(theme::MONO_FONT_FAMILY)
                                    .text_size(px(10.5))
                                    .line_height(px(15.))
                                    .text_color(cx.theme().foreground)
                                    .child(last_activity.to_string()),
                            ),
                    )
                    .child(
                        h_flex()
                            .w_full()
                            .items_center()
                            .flex_wrap()
                            .gap(px(5.))
                            .child(
                                pill_button(
                                    format!("open-{}", agent.child_id),
                                    open_label,
                                    ButtonTone::Secondary,
                                    cx,
                                )
                                .aria_label(self.text(TextKey::OpenSubagentTranscript))
                                .on_click(cx.listener({
                                    let child_id = agent.child_id.to_string();
                                    move |this, _: &ClickEvent, window, cx| {
                                        this.remember_focus(window, cx);
                                        this.open_overlay(Overlay::Subagent(child_id.clone()));
                                        cx.notify();
                                    }
                                })),
                            )
                            .when(
                                agent.status == tact_desktop_core::SubagentStatusSnapshot::Running,
                                |row| {
                                    row.child(
                                        pill_button(
                                            format!("cancel-{}", agent.child_id),
                                            self.text(TextKey::Cancel),
                                            ButtonTone::Danger,
                                            cx,
                                        )
                                        .aria_label(self.text(TextKey::CancelSubagent))
                                        .on_click(
                                            cx.listener({
                                                let child_id = agent.child_id.to_string();
                                                move |this, _: &ClickEvent, _, _| {
                                                    this.dispatch(DesktopIntent::CancelSubagent {
                                                        child_id: child_id.clone(),
                                                    });
                                                }
                                            }),
                                        ),
                                    )
                                },
                            ),
                    )
                    .into_any_element()
            })
            .collect::<Vec<_>>();
        let live_tone = if running > 0 {
            cx.theme().primary
        } else {
            cx.theme().muted_foreground
        };
        v_flex()
            .w_full()
            .min_w(px(0.))
            .gap(px(14.))
            .child(
                h_flex()
                    .w_full()
                    .items_center()
                    .justify_between()
                    .gap(px(8.))
                    .child(
                        h_flex()
                            .items_center()
                            .gap(px(7.))
                            .child(Self::kicker(
                                self.text(TextKey::Subagents).to_uppercase(),
                                cx,
                            ))
                            .child(
                                div()
                                    .flex_none()
                                    .font_family(theme::MONO_FONT_FAMILY)
                                    .text_size(px(10.))
                                    .font_semibold()
                                    .px(px(6.))
                                    .py(px(1.))
                                    .rounded_full()
                                    .bg(cx.theme().muted)
                                    .text_color(cx.theme().muted_foreground)
                                    .child(total.to_string()),
                            ),
                    )
                    .child(
                        h_flex()
                            .flex_none()
                            .items_center()
                            .gap(px(5.))
                            .font_family(theme::MONO_FONT_FAMILY)
                            .text_size(px(10.))
                            .text_color(cx.theme().muted_foreground)
                            .child(div().size(px(5.)).rounded_full().bg(live_tone))
                            .child(match language {
                                tact_catalog::CatalogLocale::En => format!("{running} running"),
                                tact_catalog::CatalogLocale::Zh => format!("{running} 运行中"),
                            }),
                    ),
            )
            .children(rows)
            .into_any_element()
    }

    fn render_context_inspector(&mut self, cx: &mut Context<Self>) -> AnyElement {
        let usage = &self.snapshot.inspector.context;
        let language = self.snapshot.language;
        let evidence = self.retained_evidence();
        let weak = cx.weak_entity();
        let count = evidence.len();
        let cards: Vec<AnyElement> = evidence
            .into_iter()
            .map(|(row_id, hook, name, source, snippet)| {
                let weak = weak.clone();
                ContextCard::new(
                    format!("{}-{}", if hook { "hook" } else { "tool" }, row_id.value()),
                    source,
                )
                .name(name)
                .hook(hook)
                .snippet(snippet)
                .on_event(move |event, _, cx| {
                    let ContextCardEvent::Opened { .. } = event;
                    let _ = weak.update(cx, |this, cx| {
                        if hook {
                            if let Some((title, markdown)) = this.hook_context_reader(row_id) {
                                this.open_overlay(Overlay::Reader(ReaderState::new(
                                    title, markdown,
                                )));
                            }
                        } else {
                            this.open_transcript_reader(ReaderRef::ToolOutput(row_id), cx);
                        }
                        cx.notify();
                    });
                })
                .into_any_element()
            })
            .collect();
        let context = ContextUsage::new(
            usage.total_tokens as u64,
            usage.context_window.unwrap_or(0) as u64,
        )
        .input(usage.prompt_tokens as u64)
        .output(usage.completion_tokens as u64)
        .cached(usage.cache_hit_tokens as u64)
        .reasoning(usage.reasoning_tokens as u64);
        let heading = match language {
            tact_catalog::CatalogLocale::En => "CONTEXT WINDOW",
            tact_catalog::CatalogLocale::Zh => "上下文窗口",
        };
        let window_label = match language {
            tact_catalog::CatalogLocale::En => "Context window",
            tact_catalog::CatalogLocale::Zh => "上下文窗口",
        };
        let help = match language {
            tact_catalog::CatalogLocale::En => "Evidence the run still holds in context.",
            tact_catalog::CatalogLocale::Zh => "本轮运行仍保留在上下文中的证据。",
        };
        let mut body = v_flex().w_full().min_w(px(0.)).gap(px(16.)).child(
            ContextMeter::new("inspector-context-meter", &context)
                .label(heading)
                .window_label(window_label)
                .stat_labels(
                    self.text(TextKey::Prompt),
                    self.text(TextKey::Completion),
                    self.text(TextKey::Cached),
                    self.text(TextKey::Reasoning),
                ),
        );
        if !cards.is_empty() {
            body = body.child(
                v_flex()
                    .w_full()
                    .min_w(px(0.))
                    .child(
                        h_flex()
                            .w_full()
                            .items_center()
                            .justify_between()
                            .gap(px(8.))
                            .child(Self::kicker(self.text(TextKey::RetainedEvidence), cx))
                            .child(
                                div()
                                    .flex_none()
                                    .font_family(theme::MONO_FONT_FAMILY)
                                    .text_size(px(10.))
                                    .font_semibold()
                                    .px(px(6.))
                                    .py(px(1.))
                                    .rounded_full()
                                    .bg(cx.theme().muted)
                                    .text_color(cx.theme().muted_foreground)
                                    .child(count.to_string()),
                            ),
                    )
                    .child(
                        div()
                            .w_full()
                            .mt(px(5.))
                            .text_size(px(11.))
                            .line_height(px(16.))
                            .text_color(cx.theme().muted_foreground)
                            .child(help),
                    )
                    .child(
                        v_flex()
                            .w_full()
                            .min_w(px(0.))
                            .gap(px(8.))
                            .mt(px(10.))
                            .children(cards),
                    ),
            );
        }
        body.into_any_element()
    }

    /// Hook contexts and tool outputs the run still carries, newest first.
    fn retained_evidence(&self) -> Vec<(RowId, bool, String, String, String)> {
        let mut evidence = Vec::new();
        for index in (0..self.snapshot.transcript.len()).rev() {
            let Some(row) = self.snapshot.transcript.get(index) else {
                continue;
            };
            match &row.body {
                RowBody::HookContext(hook) if !hook.markdown.trim().is_empty() => {
                    evidence.push((
                        row.id,
                        true,
                        "hook".to_string(),
                        hook.source
                            .as_deref()
                            .unwrap_or(self.text(TextKey::HookSources))
                            .to_string(),
                        evidence_snippet(&hook.markdown),
                    ));
                }
                RowBody::ToolGroup(group) => {
                    for item in group.items.iter().rev() {
                        let ToolGroupItem::Tool(tool) = item else {
                            continue;
                        };
                        let Some(detail) = tool.output.detail.as_deref() else {
                            continue;
                        };
                        if detail.trim().is_empty() {
                            continue;
                        }
                        evidence.push((
                            tool.id,
                            false,
                            tool.name.to_string(),
                            tool.arg_summary.to_string(),
                            evidence_snippet(detail),
                        ));
                    }
                }
                _ => {}
            }
            if evidence.len() >= 4 {
                break;
            }
        }
        evidence.truncate(4);
        evidence
    }

    fn hook_context_reader(&self, id: RowId) -> Option<(String, String)> {
        self.snapshot
            .transcript
            .iter()
            .find_map(|row| match &row.body {
                RowBody::HookContext(hook) if row.id == id => {
                    let source = hook
                        .source
                        .as_deref()
                        .unwrap_or(self.text(TextKey::HookSources));
                    let title = hook_context_title(&hook.markdown, source);
                    Some((
                        if title == source {
                            source.to_string()
                        } else {
                            format!("{source} · {title}")
                        },
                        hook.markdown.to_string(),
                    ))
                }
                _ => None,
            })
    }

    fn render_gate_banner(
        &self,
        gate: tact_desktop_core::GateCard,
        docked: bool,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        // A slim status line, not a second copy of the card: one dot, what is
        // being asked of the user, the pending question in muted ink, and the
        // Review jump. When the card scrolls out of view this is what keeps
        // the decision on screen.
        let label = match (self.snapshot.language, gate.purpose) {
            (tact_catalog::CatalogLocale::En, tact_desktop_core::UiRequestPurpose::Permission) => {
                "Permission needed"
            }
            (tact_catalog::CatalogLocale::En, _) => "Approval needed",
            (tact_catalog::CatalogLocale::Zh, tact_desktop_core::UiRequestPurpose::Permission) => {
                "需要授权"
            }
            (tact_catalog::CatalogLocale::Zh, _) => "需要确认",
        };
        h_flex()
            .debug_selector(|| "gate-banner".into())
            .w_full()
            // Shares the card's width, so the strip has one right edge instead
            // of two. Both fill the composer's column now.
            .min_w_0()
            .items_center()
            .gap(px(8.))
            // Docked onto the task card the strip is the top of one shell:
            // tightened top corners, square bottom, no gutter between them.
            .when(docked, |strip| {
                strip
                    .rounded_tl(px(6.))
                    .rounded_tr(px(6.))
                    .rounded_bl(px(0.))
                    .rounded_br(px(0.))
            })
            .when(!docked, |strip| strip.rounded(px(10.)))
            .border_1()
            .border_color(cx.theme().border)
            .bg(cx.theme().popover)
            .px(px(12.))
            .py(px(7.))
            .child(
                div()
                    .flex_none()
                    .size(px(6.))
                    .rounded_full()
                    .bg(cx.theme().warning),
            )
            .child(
                div()
                    .flex_none()
                    .text_size(px(11.5))
                    .font_semibold()
                    .text_color(cx.theme().foreground)
                    .child(label),
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .text_size(px(11.5))
                    .text_color(cx.theme().muted_foreground)
                    .child(gate_prompt_line(&gate.prompt).to_string()),
            )
            .child(
                div()
                    .id("review-gate")
                    .debug_selector(|| "review-gate".into())
                    .role(Role::Button)
                    .focusable()
                    .tab_stop(true)
                    .focus_visible(|style| style.bg(gpui::rgba(0x007aff22)))
                    .aria_label(self.text(TextKey::Review))
                    .cursor_pointer()
                    .flex_none()
                    .rounded(px(6.))
                    .px(px(8.))
                    .py(px(3.))
                    .text_size(px(11.))
                    .font_semibold()
                    .text_color(cx.theme().primary)
                    .hover(|style| style.bg(cx.theme().accent))
                    .child(self.text(TextKey::Review))
                    .on_click(cx.listener(move |this, _: &ClickEvent, window, cx| {
                        this.remember_focus(window, cx);
                        let group = this.snapshot.transcript.iter().find_map(|row| {
                            let RowBody::ToolGroup(group) = &row.body else {
                                return None;
                            };
                            group
                                .items
                                .iter()
                                .any(|item| {
                                    matches!(
                                        item,
                                        ToolGroupItem::Gate(candidate)
                                            if candidate.request_id == gate.request_id
                                    )
                                })
                                .then(|| {
                                    let tool_to_expand = match &gate.origin {
                                        tact_desktop_core::GateOrigin::Tool { tool_id }
                                        | tact_desktop_core::GateOrigin::Subagent {
                                            tool_id: Some(tool_id),
                                            ..
                                        } => group.items.iter().find_map(|item| {
                                            let ToolGroupItem::Tool(tool) = item else {
                                                return None;
                                            };
                                            (tool.tool_id == *tool_id && !tool.expanded)
                                                .then_some(tool.id)
                                        }),
                                        _ => None,
                                    };
                                    (row.id, group.collapsed, tool_to_expand)
                                })
                        });
                        if let Some(index) = this.snapshot.transcript.iter().position(|row| {
                            matches!(
                                &row.body,
                                RowBody::Gate(candidate)
                                    if candidate.request_id == gate.request_id
                            ) || matches!(
                                &row.body,
                                RowBody::ToolGroup(group)
                                    if group.items.iter().any(|item| matches!(
                                        item,
                                        ToolGroupItem::Gate(candidate)
                                            if candidate.request_id
                                                == gate.request_id
                                    ))
                            )
                        }) {
                            this.scroller.update(cx, |state, cx| {
                                state.scroll_to_item(index, cx);
                            });
                            // Review focuses the primary allow option without
                            // choosing it, the way the prototype's review
                            // action does. The row owns the handle so it
                            // survives the transcript's row virtualization.
                            if let Some(row) = this.snapshot.transcript.get(index) {
                                let session_id = this.transcript_session_id();
                                if let Some(view) =
                                    this.transcript_cache.row(&session_id, row.id).cloned()
                                {
                                    let focus = view.read(cx).gate_focus.clone();
                                    focus.focus(window, cx);
                                }
                            }
                        }
                        if let Some((group_id, collapsed, tool_to_expand)) = group {
                            if let Some(tool_id) = tool_to_expand {
                                this.dispatch(DesktopIntent::ToggleTool {
                                    group: group_id,
                                    tool: tool_id,
                                });
                            }
                            if collapsed {
                                this.dispatch(DesktopIntent::ToggleGroup { id: group_id });
                            }
                        }
                    })),
            )
            .into_any_element()
    }

    fn render_sticky(&self, cx: &mut Context<Self>) -> AnyElement {
        let palette = theme::current(cx);
        let pending = crate::ui::sticky::pending_gate(&self.snapshot.pending_gates).cloned();
        let all_tasks = &self.snapshot.inspector.tasks;
        let completed = all_tasks
            .iter()
            .filter(|task| {
                matches!(
                    task.status,
                    tact_desktop_core::TaskStatusSnapshot::Completed
                )
            })
            .count();
        let task_total = all_tasks.len();
        let current = crate::ui::sticky::active_task(&self.snapshot.inspector);
        let tasks: Vec<&tact_desktop_core::TaskView> = if self.sticky_tasks_collapsed {
            current.into_iter().collect()
        } else {
            all_tasks.iter().collect()
        };
        // One header per status change, then that group's rows. The number
        // counts painted rows, so a grouped strip still reads `01 … 27` top to
        // bottom instead of jumping to the original order.
        let now_ms = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap_or_default()
            .as_millis() as i64;
        let groups = crate::ui::sticky::group_tasks(&tasks, now_ms);
        let (window, more) = crate::ui::sticky::window_rows(&groups, self.sticky_tasks_scroll);
        // A group's count covers the whole list, not the painted window:
        // scrolling must not change a header's number. `groups` is already in
        // `GROUPS` order and has at most a couple of entries, so a match on
        // status reads better than a map keyed by it.
        let count_of = |status: GroupStatus| {
            groups
                .iter()
                .find(|group| group.status == status)
                .map_or(0, |group| group.tasks.len())
        };
        let mut grouped: Vec<AnyElement> = Vec::new();
        let mut heading: Option<GroupStatus> = None;
        let mut painted = 0usize;
        for (status, task) in window {
            // The window can start mid-group, so the header is emitted on the
            // first row of each status actually painted. A group with no rows
            // in the window gets no header, and the previous heading carries
            // across the boundary either way.
            if heading != Some(status) {
                if !grouped.is_empty() {
                    grouped.push(div().h(px(2.)).w_full().into_any_element());
                }
                let count = count_of(status);
                grouped.push(
                    h_flex()
                        .id(SharedString::from(format!("sticky-task-group-{status:?}")))
                        .debug_selector({
                            let selector = format!("sticky-task-group-{status:?}");
                            move || selector.clone()
                        })
                        .role(Role::Status)
                        .w_full()
                        .min_w(px(0.))
                        .items_center()
                        .gap(px(6.))
                        .px(px(6.))
                        .pt(px(4.))
                        .pb(px(2.))
                        .child(
                            div()
                                .flex_none()
                                .text_size(px(10.))
                                .font_semibold()
                                .text_color(palette.faint)
                                .child(self.text(Self::sticky_status_key(status)).to_uppercase()),
                        )
                        .child(
                            div()
                                .flex_none()
                                .text_size(px(10.))
                                .font_semibold()
                                .text_color(cx.theme().muted_foreground)
                                .child(count.to_string()),
                        )
                        .into_any_element(),
                );
                heading = Some(status);
            }
            painted += 1;
            grouped.push(
                h_flex()
                    .id(SharedString::from(format!("sticky-task-{}", task.id)))
                    .debug_selector({
                        let selector = format!("sticky-task-row-{}", task.id);
                        move || selector.clone()
                    })
                    .role(Role::Status)
                    .aria_label(task.subject.to_string())
                    .w_full()
                    .min_w(px(0.))
                    .items_center()
                    .gap(px(8.))
                    .px(px(6.))
                    .py(px(6.))
                    .rounded(px(6.))
                    .hover(|style| style.bg(cx.theme().secondary))
                    .child(Self::marker_for(status, cx))
                    .child(
                        div()
                            .flex_1()
                            .min_w(px(0.))
                            .truncate()
                            .text_size(px(12.5))
                            .child(task.subject.to_string()),
                    )
                    // The row's metadata, in the kit's order: owner, what it is
                    // waiting on, then how long it has been going. Each piece
                    // is dropped when the producer never recorded it, rather
                    // than printed as a zero.
                    .child(Self::task_meta(task, now_ms, cx))
                    .child(
                        div()
                            .flex_none()
                            .w(px(20.))
                            .text_right()
                            .font_family(theme::MONO_FONT_FAMILY)
                            .text_size(px(10.))
                            .text_color(palette.faint)
                            .child(format!("{painted:02}")),
                    )
                    .into_any_element(),
            );
        }
        // What the window cut off, reported in the row it displaced rather than
        // as an extra row — the kit's `scroll_window` does the same.
        if let Some(more) = more {
            grouped.push(
                div()
                    .id("sticky-tasks-more")
                    .debug_selector(|| "sticky-tasks-more".into())
                    .role(Role::Status)
                    .w_full()
                    .px(px(6.))
                    .text_size(px(10.))
                    .text_color(cx.theme().muted_foreground)
                    .child(more)
                    .into_any_element(),
            );
        }
        let progress = if task_total == 0 {
            0.0
        } else {
            completed as f32 / task_total as f32
        };
        let goals = self.snapshot.inspector.goals.len();
        let agents = self.snapshot.inspector.subagents.len();
        let background = self.snapshot.inspector.background.len();
        let running_background = self
            .snapshot
            .inspector
            .background
            .iter()
            .filter(|task| task.status == tact_desktop_core::BackgroundTaskStatusSnapshot::Running)
            .count();
        // The TUI host hides its sticky when every domain is quiet; the card
        // merges those domains, so it paints while any of them would keep the
        // TUI strip up. An all-completed task list on its own is not enough.
        let card_visible = crate::ui::sticky::card_visible(
            all_tasks,
            &self.snapshot.inspector.goals,
            &self.snapshot.inspector.subagents,
            &self.snapshot.inspector.background,
        );
        // A pending decision docks onto the task card the way the card docks
        // onto the composer: one shell, hairline seams, no gutter between.
        let gate_docked = pending.is_some() && card_visible;
        let all_complete = task_total > 0 && completed == task_total;
        let chevron = if self.sticky_tasks_collapsed {
            IconName::ChevronDown
        } else {
            IconName::ChevronUp
        };
        let current_label: Option<(String, bool)> = if all_complete {
            Some((
                match self.snapshot.language {
                    tact_catalog::CatalogLocale::En => "All tasks complete".to_string(),
                    tact_catalog::CatalogLocale::Zh => "全部任务已完成".to_string(),
                },
                false,
            ))
        } else {
            current.map(|task| {
                (
                    task.subject.to_string(),
                    task.status == tact_desktop_core::TaskStatusSnapshot::InProgress,
                )
            })
        };
        let has_current = current_label.is_some();
        let glyph = if all_complete {
            div()
                .flex_none()
                .size(px(22.))
                .rounded_full()
                .flex()
                .items_center()
                .justify_center()
                .bg(cx.theme().success.opacity(0.14))
                .child(
                    Icon::new(IconName::Check)
                        .size(px(12.))
                        .text_color(cx.theme().success),
                )
        } else {
            div()
                .flex_none()
                .size(px(22.))
                .rounded_full()
                .flex()
                .items_center()
                .justify_center()
                .bg(cx.theme().accent)
                .child(
                    Icon::new(IconName::LoaderCircle)
                        .size(px(13.))
                        .text_color(cx.theme().primary),
                )
        };

        v_flex()
            .id("sticky-strip")
            .debug_selector(|| "sticky-strip".into())
            .role(Role::Status)
            .aria_label(self.text(TextKey::RunStatus))
            .w_full()
            // The same gutter the composer area applies, so the strip's content
            // box is the composer's content box at every window width. The
            // column below then centers to the composer's own 900px, and the
            // card fills it, so the strip is the composer's header rather than
            // a narrower surface floating above it.
            .px(px(crate::ui::layout::COMPOSER_PADDING_X))
            .pt_2()
            .pb(px(if card_visible {
                0.
            } else {
                crate::ui::layout::ACCESSORY_GAP
            }))
            .child(
                v_flex()
                    .id("sticky-column")
                    .debug_selector(|| "sticky-column".into())
                    .w_full()
                    .max_w(px(crate::ui::layout::COMPOSER_WIDTH))
                    .mx_auto()
                    .items_start()
                    .gap(px(if gate_docked { 0. } else { 8. }))
                    .when_some(pending, |strip, gate| {
                        strip.child(self.render_gate_banner(gate, gate_docked, cx))
                    })
                    .when(card_visible, |strip| {
                        strip.child(
                            v_flex()
                                .id("sticky-task-card")
                                .debug_selector(|| "sticky-task-card".into())
                                // The card fills the composer's own column
                                // instead of being a narrower accessory
                                // pinned to its left gutter: the prototype's
                                // `.sticky-host` is the composer's 900px,
                                // centred, and a card that stopped 120px
                                // short of the frame above it read as a
                                // separate surface rather than its header.
                                .w_full()
                                .flex_none()
                                .min_w(px(0.))
                                // Docked header: tightened top corners, square
                                // bottom corners, and no bottom border — the
                                // composer below drops its top border so the
                                // two read as one shell.
                                .rounded_tl(px(if gate_docked { 0. } else { 6. }))
                                .rounded_tr(px(if gate_docked { 0. } else { 6. }))
                                .rounded_bl(px(0.))
                                .rounded_br(px(0.))
                                .border_1()
                                .border_b_0()
                                .when(gate_docked, |card| card.border_t_0())
                                .border_color(cx.theme().border)
                                .bg(cx.theme().popover)
                                .overflow_hidden()
                                .child(
                                    v_flex()
                                        .w_full()
                                        .min_w(px(0.))
                                        .px(px(12.))
                                        .pt(px(9.))
                                        .pb(px(12.))
                                        .gap(px(2.))
                                        .child(
                                            h_flex()
                                                .w_full()
                                                .min_w(px(0.))
                                                .items_center()
                                                .gap(px(10.))
                                                .child(glyph)
                                                .child(
                                                    h_flex()
                                                        .flex_none()
                                                        .items_baseline()
                                                        .gap(px(5.))
                                                        .child(
                                                            div()
                                                                .text_size(px(10.5))
                                                                .font_semibold()
                                                                .text_color(palette.faint)
                                                                .child("TASKS"),
                                                        )
                                                        .child(
                                                            div()
                                                                .text_size(px(13.))
                                                                .font_semibold()
                                                                .text_color(cx.theme().foreground)
                                                                .child(format!(
                                                                    "{completed}/{task_total}"
                                                                )),
                                                        ),
                                                )
                                                .when_some(current_label, |header, (label, strong)| {
                                                    header.child(
                                                        div()
                                                            .flex_1()
                                                            .min_w(px(0.))
                                                            .truncate()
                                                            .pl(px(8.))
                                                            .ml(px(2.))
                                                            .border_l_1()
                                                            .border_color(cx.theme().border)
                                                            .text_size(px(12.))
                                                            .when(strong, |text| {
                                                                text.font_semibold()
                                                                    .text_color(cx.theme().foreground)
                                                            })
                                                            .when(!strong, |text| {
                                                                text.text_color(
                                                                    cx.theme().muted_foreground,
                                                                )
                                                            })
                                                            .child(label),
                                                    )
                                                })
                                                .when(!has_current, |header| {
                                                    header.child(div().flex_1())
                                                })
                                                .child(
                                                    h_flex()
                                                        .flex_none()
                                                        .items_center()
                                                        .gap(px(4.))
                                                        .child(sticky_count(
                                                            self.text(TextKey::Goals),
                                                            goals,
                                                            InspectorTab::Goals,
                                                            cx.theme().warning,
                                                            false,
                                                            cx,
                                                        ))
                                                        .child(sticky_count(
                                                            self.text(TextKey::Subagents),
                                                            agents,
                                                            InspectorTab::Subagents,
                                                            cx.theme().primary,
                                                            false,
                                                            cx,
                                                        ))
                                                        .child(sticky_count(
                                                            self.text(TextKey::Background),
                                                            background,
                                                            InspectorTab::Background,
                                                            cx.theme().success,
                                                            running_background > 0,
                                                            cx,
                                                        )),
                                                )
                                                .child(
                                                    div()
                                                        .id("toggle-sticky-tasks")
                                                        .debug_selector(|| "toggle-sticky-tasks".into())
                                                        .role(Role::Button)
                                                        .focusable()
                                                        .tab_stop(true)
                                                        .focus_visible(|style| {
                                                            style.bg(cx.theme().accent)
                                                        })
                                                        .aria_label(if self.sticky_tasks_collapsed {
                                                            self.text(TextKey::ExpandStickyTasks)
                                                        } else {
                                                            self.text(TextKey::CollapseStickyTasks)
                                                        })
                                                        .cursor_pointer()
                                                        .flex_none()
                                                        .size(px(24.))
                                                        .rounded(px(6.))
                                                        .flex()
                                                        .items_center()
                                                        .justify_center()
                                                        .hover(|style| {
                                                            style.bg(cx.theme().secondary)
                                                        })
                                                        .child(
                                                            Icon::new(chevron)
                                                                .size(px(13.))
                                                                .text_color(cx.theme().muted_foreground),
                                                        )
                                                        .on_click(cx.listener(
                                                            |this, _: &ClickEvent, _, cx| {
                                                                this.sticky_tasks_collapsed =
                                                                    !this.sticky_tasks_collapsed;
                                                                // A collapsed strip shows one row, so
                                                                // a remembered offset would reopen
                                                                // mid-list with no way to see the
                                                                // rows above.
                                                                this.sticky_tasks_scroll = 0;
                                                                cx.notify();
                                                            },
                                                        )),
                                                ),
                                        )
                                        .when(!self.sticky_tasks_collapsed || task_total == 1, |card| {
                                            card.child(
                                                v_flex()
                                                    .w_full()
                                                    .min_w(px(0.))
                                                    .gap(px(2.))
                                                    .pt(px(4.))
                                                    .children(grouped)
                                                    // The strip is a summary, so its overflow
                                                    // scrolls inside it rather than growing the
                                                    // card over the transcript above.
                                                    .on_scroll_wheel(cx.listener(
                                                        |this, event: &gpui::ScrollWheelEvent, _, cx| {
                                                            let delta = f32::from(
                                                                event.delta.pixel_delta(px(20.)).y,
                                                            );
                                                            if delta == 0. {
                                                                return;
                                                            }
                                                            let step = delta.signum() as i64;
                                                            let next = (this.sticky_tasks_scroll as i64
                                                                - step)
                                                                .max(0)
                                                                as usize;
                                                            if next != this.sticky_tasks_scroll {
                                                                this.sticky_tasks_scroll = next;
                                                                cx.notify();
                                                            }
                                                        },
                                                    )),
                                            )
                                        }),
                                )
                                // The seam: a 3px progress line when there are
                                // tasks, otherwise a 1px hairline, so the docked
                                // card and composer always share a boundary.
                                .child(if task_total > 0 {
                                    div()
                                        .w_full()
                                        .h(px(3.))
                                        .bg(cx.theme().muted)
                                        .child(
                                            div()
                                                .h_full()
                                                .w(gpui::relative(progress))
                                                .bg(if all_complete {
                                                    cx.theme().success
                                                } else {
                                                    cx.theme().primary
                                                }),
                                        )
                                        .into_any_element()
                                } else {
                                    div()
                                        .w_full()
                                        .h(px(1.))
                                        .bg(cx.theme().border)
                                        .into_any_element()
                                }),
                        )
                    }),
            )
            .into_any_element()
    }

    /// The marker a task row carries for its status.
    fn marker_for(status: GroupStatus, cx: &Context<Self>) -> AnyElement {
        match status {
            GroupStatus::Pending => div()
                .flex_none()
                .size(px(16.))
                .rounded_full()
                .border_1()
                .border_color(cx.theme().input)
                .into_any_element(),
            GroupStatus::InProgress => div()
                .flex_none()
                .size(px(16.))
                .rounded_full()
                .border_1()
                .border_color(cx.theme().primary)
                .flex()
                .items_center()
                .justify_center()
                .child(div().size(px(6.)).rounded_full().bg(cx.theme().primary))
                .into_any_element(),
        }
    }

    /// A task row's metadata: owner, blocking dependency, elapsed time.
    ///
    /// Mirrors `agent_tui_kit::state::task_panel`'s row: the same three facts in
    /// the same order, each omitted when unreported so the row never claims a
    /// zero it has no evidence for.
    fn task_meta(
        task: &tact_desktop_core::TaskView,
        now_ms: i64,
        cx: &Context<Self>,
    ) -> AnyElement {
        let mut parts: Vec<String> = Vec::new();
        if !task.owner.is_empty() {
            parts.push(task.owner.to_string());
        }
        if !task.blocked_by.is_empty() {
            let ids: Vec<String> = task.blocked_by.iter().map(|id| format!("#{id}")).collect();
            parts.push(ids.join(", "));
        }
        if let Some(elapsed) =
            crate::ui::sticky::elapsed_label(task.started_at, task.completed_at, now_ms)
        {
            parts.push(elapsed);
        }
        div()
            .flex_none()
            .text_size(px(10.))
            .font_family(theme::MONO_FONT_FAMILY)
            .text_color(cx.theme().muted_foreground)
            .child(parts.join(" · "))
            .into_any_element()
    }

    /// The heading the strip paints above a status group.
    fn sticky_status_key(status: GroupStatus) -> TextKey {
        match status {
            GroupStatus::InProgress => TextKey::InProgress,
            GroupStatus::Pending => TextKey::Pending,
        }
    }

    fn render_failure(&self, cx: &mut Context<Self>) -> AnyElement {
        let Some(failure) = self.snapshot.failure.clone() else {
            return div().into_any_element();
        };
        h_flex()
            .id("failure-banner")
            .role(Role::Alert)
            .aria_label(failure.message.to_string())
            .justify_between()
            .gap_3()
            .px_3()
            .py_2()
            .border_t_1()
            .border_color(cx.theme().danger)
            .bg(cx.theme().danger.opacity(0.08))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .text_sm()
                    .child(failure.message.to_string()),
            )
            .child(
                div()
                    .id("failure-new-session")
                    .flex_none()
                    .role(Role::Button)
                    .focusable()
                    .tab_stop(true)
                    .focus_visible(|style| style.bg(gpui::rgba(0x007aff22)))
                    .aria_label(self.text(TextKey::NewSession))
                    .cursor_pointer()
                    .rounded_md()
                    .border_1()
                    .border_color(cx.theme().border)
                    .px_2()
                    .py_1()
                    .text_xs()
                    .child(self.text(TextKey::NewSession))
                    .on_click(cx.listener(|this, _: &ClickEvent, _, _| {
                        this.dispatch(DesktopIntent::NewSession);
                    })),
            )
            .child(
                div()
                    .id("failure-manage-sessions")
                    .flex_none()
                    .role(Role::Button)
                    .focusable()
                    .tab_stop(true)
                    .focus_visible(|style| style.bg(gpui::rgba(0x007aff22)))
                    .aria_label(self.text(TextKey::ManageSessions))
                    .cursor_pointer()
                    .rounded_md()
                    .border_1()
                    .border_color(cx.theme().border)
                    .px_2()
                    .py_1()
                    .text_xs()
                    .child(self.text(TextKey::ManageSessions))
                    .on_click(cx.listener(|this, _: &ClickEvent, window, cx| {
                        this.remember_focus(window, cx);
                        this.session_project_filter = this.snapshot.project.id.clone();
                        this.session_search.update(cx, |input, cx| {
                            input.focus(window, cx);
                        });
                        this.open_overlay(Overlay::SessionManager);
                    })),
            )
            .when(failure.retryable, |banner| {
                banner.child(
                    div()
                        .id("retry-failure")
                        .flex_none()
                        .role(Role::Button)
                        .focusable()
                        .tab_stop(true)
                        .focus_visible(|style| style.bg(gpui::rgba(0x007aff22)))
                        .aria_label(
                            failure
                                .retry_label
                                .as_deref()
                                .unwrap_or(self.text(TextKey::Retry)),
                        )
                        .cursor_pointer()
                        .rounded_md()
                        .border_1()
                        .border_color(cx.theme().border)
                        .px_2()
                        .py_1()
                        .text_xs()
                        .child(
                            failure
                                .retry_label
                                .as_deref()
                                .unwrap_or(self.text(TextKey::Retry))
                                .to_string(),
                        )
                        .on_click(cx.listener(|this, _: &ClickEvent, _, _| {
                            this.dispatch(DesktopIntent::RetryProvider);
                        })),
                )
            })
            .into_any_element()
    }

    /// The composer's live reasoning-effort picker.
    ///
    /// Effort belongs beside the model it applies to, not behind the settings
    /// pane: the same model can want a different tier per task.
    fn render_effort_picker(&self, cx: &mut Context<Self>) -> AnyElement {
        let locale = self.snapshot.language;
        let selected = self.snapshot.composer.effort.as_deref().map(str::to_string);
        let model = self.snapshot.composer.model.to_string();
        let choices = settings::choices(SettingId::ReasoningEffort, locale, Some(&model));
        let current_label = selected.as_ref().and_then(|value| {
            choices
                .iter()
                .find(|(_, choice)| choice == value)
                .map(|(label, _)| label.clone())
        });
        let label = i18n::text(locale, TextKey::Reasoning);
        let aria = match &current_label {
            Some(value) => format!("{label}: {value}"),
            None => label.to_string(),
        };
        let menu_selected = selected.clone();
        let weak = cx.weak_entity();
        let open_weak = weak.clone();
        Popover::new("effort-picker-popover")
            // The effort chip sits on the composer's bottom edge, beside the
            // permission chip; anchor its menu above like that one.
            .anchor(Anchor::BottomLeft)
            .open(self.effort_picker_open)
            .on_open_change(move |open, _, cx| {
                let _ = open_weak.update(cx, |this, cx| {
                    this.effort_picker_open = *open;
                    cx.notify();
                });
            })
            .trigger(
                gpui_base::Button::new("effort-picker-trigger")
                    .debug_selector(|| "effort-picker".into())
                    .role(Role::Button)
                    .tab_stop(true)
                    .aria_label(aria)
                    .selected(false)
                    .cursor_pointer()
                    .rounded(px(5.))
                    .px(px(4.))
                    .py(px(2.))
                    .text_size(px(11.))
                    .text_color(cx.theme().muted_foreground)
                    .hover(|style| style.bg(cx.theme().muted))
                    .child(
                        h_flex()
                            .items_center()
                            .gap(px(5.))
                            .child(label)
                            .when_some(current_label, |row, value| {
                                row.child(
                                    div()
                                        .flex_none()
                                        .text_color(cx.theme().foreground)
                                        .child(format!("· {value}")),
                                )
                            })
                            .child(
                                Icon::new(IconName::ChevronDown)
                                    .xsmall()
                                    .text_color(cx.theme().muted_foreground),
                            ),
                    ),
            )
            .content(move |_, _, _| {
                let weak = weak.clone();
                let rows = choices
                    .iter()
                    .map(|(choice_label, choice_value)| {
                        let weak = weak.clone();
                        let value = choice_value.clone();
                        let option_label = choice_label.clone();
                        let is_selected = menu_selected.as_deref() == Some(choice_value.as_str());
                        gpui_base::Button::new(SharedString::from(format!(
                            "effort-choice-{choice_value}"
                        )))
                        .debug_selector({
                            let value = choice_value.clone();
                            move || format!("effort-choice-{value}")
                        })
                        .role(Role::RadioButton)
                        .tab_stop(true)
                        .aria_label(option_label.clone())
                        .selected(is_selected)
                        .cursor_pointer()
                        .w_full()
                        .rounded_md()
                        .px_2()
                        .h(px(24.))
                        .py_0()
                        .text_xs()
                        .when(is_selected, |button| button.bg(gpui::rgba(0x007aff22)))
                        .child(div().w_full().min_w_0().truncate().child(option_label))
                        .on_click(move |_, _, cx| {
                            let value = value.clone();
                            let _ = weak.update(cx, |this, cx| {
                                this.effort_picker_open = false;
                                this.dispatch(DesktopIntent::SetSetting {
                                    id: SettingId::ReasoningEffort,
                                    value: SettingValue::Choice(value),
                                });
                                cx.notify();
                            });
                        })
                    })
                    .collect::<Vec<_>>();
                v_flex()
                    .id("effort-picker-menu")
                    .debug_selector(|| "effort-picker-menu".into())
                    .role(Role::Menu)
                    .aria_label(label)
                    .w(px(168.))
                    .gap(px(2.))
                    .children(rows)
                    .into_any_element()
            })
            .into_any_element()
    }

    fn render_permission_picker(&self, cx: &mut Context<Self>) -> AnyElement {
        let selected = self.snapshot.composer.permission_mode;
        let choices = [
            (
                PermissionModeView::Default,
                "default",
                self.text(TextKey::PermissionDefault),
            ),
            (
                PermissionModeView::Plan,
                "plan",
                self.text(TextKey::PermissionPlan),
            ),
            (
                PermissionModeView::Auto,
                "auto",
                self.text(TextKey::PermissionAuto),
            ),
        ];
        let current_label = choices
            .iter()
            .find_map(|(mode, _, label)| (*mode == selected).then_some(*label))
            .unwrap_or(self.text(TextKey::PermissionDefault));
        let weak = cx.weak_entity();
        let open_weak = weak.clone();
        Popover::new("permission-picker-popover")
            // The permission chip sits on the composer's bottom edge. Anchor
            // the menu above it so the third choice is not clipped by the
            // window.
            .anchor(Anchor::BottomLeft)
            .open(self.permission_picker_open)
            .on_open_change(move |open, _, cx| {
                let _ = open_weak.update(cx, |this, cx| {
                    this.permission_picker_open = *open;
                    cx.notify();
                });
            })
            .trigger(
                gpui_base::Button::new("permission-picker-trigger")
                    .debug_selector(|| "permission-picker".into())
                    .role(Role::Button)
                    .tab_stop(true)
                    .aria_label(format!(
                        "{}: {current_label}",
                        self.text(TextKey::PermissionMode)
                    ))
                    .selected(false)
                    .cursor_pointer()
                    .rounded(px(5.))
                    .px(px(4.))
                    .py(px(2.))
                    .text_size(px(11.))
                    .text_color(cx.theme().muted_foreground)
                    .hover(|style| style.bg(cx.theme().muted))
                    .child(
                        h_flex()
                            .items_center()
                            .gap(px(5.))
                            .child(
                                div()
                                    .flex_none()
                                    .size(px(6.))
                                    .rounded_full()
                                    .bg(cx.theme().warning),
                            )
                            .child(current_label)
                            .child(
                                Icon::new(IconName::ChevronDown)
                                    .xsmall()
                                    .text_color(cx.theme().muted_foreground),
                            ),
                    ),
            )
            .content(move |_, _, _| {
                let weak = weak.clone();
                v_flex()
                    .id("permission-picker-menu")
                    .debug_selector(|| "permission-picker-menu".into())
                    .role(Role::Menu)
                    .aria_label(current_label)
                    // Three one-word choices do not need the width or the row
                    // height a dialog would: the menu hugs its labels.
                    .w(px(168.))
                    .gap(px(2.))
                    .children(choices.into_iter().map(|(mode, value, label)| {
                        let weak = weak.clone();
                        gpui_base::Button::new(SharedString::from(format!(
                            "permission-choice-{value}"
                        )))
                        .role(Role::RadioButton)
                        .tab_stop(true)
                        .aria_label(label)
                        .selected(mode == selected)
                        .cursor_pointer()
                        .w_full()
                        .rounded_md()
                        .px_2()
                        .h(px(24.))
                        .py_0()
                        .text_xs()
                        .when(mode == selected, |button| button.bg(gpui::rgba(0x007aff22)))
                        .child(div().w_full().min_w_0().truncate().child(label))
                        .on_click(move |_, _, cx| {
                            let _ = weak.update(cx, |this, cx| {
                                this.permission_picker_open = false;
                                this.dispatch(DesktopIntent::SetSetting {
                                    id: SettingId::PermissionMode,
                                    value: SettingValue::Choice(value.into()),
                                });
                                cx.notify();
                            });
                        })
                    }))
                    .into_any_element()
            })
            .into_any_element()
    }

    fn render_slash_overlay(
        &self,
        overlay: &SlashOverlayState,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let rows = overlay
            .suggestions
            .iter()
            .enumerate()
            .map(|(index, suggestion)| {
                div()
                    .id(SharedString::from(format!(
                        "slash-suggestion-{}",
                        suggestion.insertion
                    )))
                    .role(Role::ListBoxOption)
                    .focusable()
                    .tab_stop(true)
                    .focus_visible(|style| style.bg(gpui::rgba(0x007aff22)))
                    .aria_label(suggestion.title.clone())
                    .aria_selected(index == overlay.active)
                    .when(index == overlay.active, |row| row.bg(cx.theme().accent))
                    .cursor_pointer()
                    .rounded_md()
                    .px_2()
                    .py_1()
                    .child(
                        h_flex()
                            .justify_between()
                            .gap_2()
                            .child(div().text_sm().child(suggestion.title.clone()))
                            .child(
                                div()
                                    .truncate()
                                    .text_xs()
                                    .text_color(cx.theme().muted_foreground)
                                    .child(suggestion.detail.clone()),
                            ),
                    )
                    .on_click(cx.listener(move |this, _: &ClickEvent, window, cx| {
                        if let Some(overlay) = this.slash_overlay.as_mut() {
                            overlay.active = index;
                        }
                        this.accept_slash_suggestion(false, window, cx);
                    }))
                    .into_any_element()
            })
            .collect::<Vec<_>>();
        v_flex()
            .id("slash-overlay")
            .debug_selector(|| "slash-overlay".into())
            .role(Role::ListBox)
            .aria_label(self.text(TextKey::Commands))
            .w_full()
            .max_h(px(260.))
            .gap_0p5()
            .rounded_lg()
            .border_1()
            .border_color(cx.theme().border)
            .bg(cx.theme().popover)
            .p_1()
            .shadow_lg()
            .overflow_y_scroll()
            .occlude()
            .child(
                h_flex()
                    .flex_none()
                    .items_center()
                    .justify_between()
                    .px_1()
                    .py_1()
                    .child(
                        div()
                            .text_xs()
                            .font_semibold()
                            .text_color(cx.theme().muted_foreground)
                            .child(self.text(TextKey::Commands).to_uppercase()),
                    )
                    .child(
                        div()
                            .text_xs()
                            .font_family(theme::MONO_FONT_FAMILY)
                            .text_color(cx.theme().muted_foreground)
                            .child(format!("{}", overlay.suggestions.len())),
                    ),
            )
            .children(rows)
            .child(
                h_flex()
                    .flex_none()
                    .gap_2()
                    .px_1()
                    .py_1()
                    .text_xs()
                    .text_color(cx.theme().muted_foreground)
                    .child("Tab")
                    .child("↵")
                    .child("Esc"),
            )
            .into_any_element()
    }

    /// Controls rendered inside the composer's own footer: mentions, slash
    /// commands and the permission mode chip. Keeping them here makes the
    /// composer one bar instead of three stacked rows.
    fn render_composer_leading(
        &mut self,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Vec<AnyElement> {
        let mut leading = vec![
            div()
                .id("composer-attach")
                .role(Role::Button)
                .focusable()
                .tab_stop(true)
                .focus_visible(|style| style.bg(gpui::rgba(0x007aff22)))
                .aria_label(self.text(TextKey::Attachment))
                .cursor_pointer()
                .rounded(px(8.))
                .size(px(24.))
                .flex()
                .items_center()
                .justify_center()
                .hover(|style| style.bg(cx.theme().secondary))
                .child(
                    Icon::new(IconName::File)
                        .size(px(14.))
                        .text_color(cx.theme().muted_foreground),
                )
                .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                    this.pick_attachments(cx);
                }))
                .into_any_element(),
            composer_insert_button(
                "composer-mention",
                "@",
                self.text(TextKey::MentionFile),
                "@",
                cx,
            )
            .into_any_element(),
            composer_insert_button(
                "composer-slash",
                "/",
                self.text(TextKey::InsertCommand),
                "/",
                cx,
            )
            .into_any_element(),
        ];
        // A microphone with no voice worker behind it is a dead control.
        if voice_button_visible(self.voice) {
            leading.push(
                composer_voice_button(self.voice, self.text(TextKey::VoiceInput), cx)
                    .into_any_element(),
            );
        }
        leading
    }

    fn render_composer_trailing(
        &mut self,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Vec<AnyElement> {
        vec![
            self.render_effort_picker(cx),
            self.render_permission_picker(cx),
        ]
    }

    fn render_voice_status(&self, cx: &mut Context<Self>) -> AnyElement {
        let listening = self.voice.listening;
        let label = if listening {
            self.text(TextKey::Listening)
        } else {
            self.text(TextKey::Transcribing)
        };
        h_flex()
            .id("voice-status")
            .debug_selector(|| "voice-status".into())
            .role(Role::Status)
            .aria_label(label)
            .w_full()
            .items_center()
            .gap(px(10.))
            .rounded(px(8.))
            .border_1()
            .border_color(cx.theme().border)
            .bg(cx.theme().accent)
            .px(px(12.))
            .py(px(8.))
            .child(if listening {
                div()
                    .flex_none()
                    .size(px(8.))
                    .rounded_full()
                    .bg(cx.theme().danger)
                    .into_any_element()
            } else {
                Icon::new(IconName::LoaderCircle)
                    .size(px(14.))
                    .text_color(cx.theme().link)
                    .into_any_element()
            })
            .child(div().flex_1().text_size(px(12.)).child(label))
            .child(
                gpui_base::Button::new("voice-cancel")
                    .role(Role::Button)
                    .tab_stop(true)
                    .aria_label(self.text(TextKey::Cancel))
                    .px_2()
                    .py_1()
                    .text_size(px(11.))
                    .text_color(cx.theme().muted_foreground)
                    .child(self.text(TextKey::Cancel))
                    .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                        this.dispatch(DesktopIntent::Voice(
                            tact_desktop_core::VoiceCommand::Cancel,
                        ));
                        this.voice.listening = false;
                        this.voice.transcribing = false;
                        cx.notify();
                    })),
            )
            .when(listening, |row| {
                row.child(
                    gpui_base::Button::new("voice-stop")
                        .role(Role::Button)
                        .tab_stop(true)
                        .aria_label(self.text(TextKey::Stop))
                        .rounded(px(5.))
                        .bg(cx.theme().primary)
                        .text_color(cx.theme().primary_foreground)
                        .px(px(10.))
                        .h(px(24.))
                        .text_size(px(11.))
                        .child(self.text(TextKey::Stop))
                        .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                            this.dispatch(DesktopIntent::Voice(
                                tact_desktop_core::VoiceCommand::Stop,
                            ));
                            this.voice.listening = false;
                            this.voice.transcribing = true;
                            cx.notify();
                        })),
                )
            })
            .into_any_element()
    }

    /// Whether a run is active, so the transcript summary shows its clock.
    fn live_activity_visible(&self) -> bool {
        matches!(
            self.snapshot.session.phase,
            SessionPhase::Running | SessionPhase::Starting | SessionPhase::Opening
        )
    }

    /// Repaints the run header once a second while its elapsed clock is live.
    ///
    /// The transcript's process-clock timer repaints only its own entity. The
    /// header belongs to `DesktopRoot`, so without this timer it freezes after
    /// the last host event even though the run is still in flight.
    fn ensure_run_clock_timer(&mut self, cx: &mut Context<Self>) {
        if !self.live_activity_visible() {
            self.run_clock_timer = None;
            return;
        }
        if self.run_clock_timer.is_some() {
            return;
        }
        self.run_clock_timer = Some(cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor().timer(Duration::from_secs(1)).await;
                let keep = this
                    .update(cx, |this, cx| {
                        cx.notify();
                        this.live_activity_visible()
                    })
                    .unwrap_or(false);
                if !keep {
                    break;
                }
            }
        }));
    }

    /// The current activity label for the process summary.
    fn live_activity_label(&self) -> Option<String> {
        if !self.live_activity_visible() {
            return None;
        }
        let tool = self
            .snapshot
            .runtime
            .latest_tool_detail
            .clone()
            .filter(|tool| matches!(tool.status, RowStatus::Running | RowStatus::Pending));
        Some(match tool {
            Some(tool) => format!(
                "{} · {}",
                self.text(TextKey::Running),
                truncate_display_text(&tool.label, 60)
            ),
            None => match self.snapshot.runtime.current_phase {
                tact_desktop_core::RunPhase::Thinking => {
                    format!("{}…", self.text(TextKey::Thinking))
                }
                _ => self.text(TextKey::Running).to_string(),
            },
        })
    }

    fn render_composer(&mut self, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let docked = crate::ui::sticky::card_visible(
            &self.snapshot.inspector.tasks,
            &self.snapshot.inspector.goals,
            &self.snapshot.inspector.subagents,
            &self.snapshot.inspector.background,
        );
        self.prompt
            .update(cx, |prompt, cx| prompt.set_docked(docked, cx));
        let mut labels = prompt_bar_labels(self.snapshot.language);
        // While a run is live in steering mode, Enter steers instead of
        // queueing; the placeholder says so before the reader types.
        let running = matches!(
            self.snapshot.session.phase,
            SessionPhase::Running | SessionPhase::Starting | SessionPhase::Opening
        );
        if running && self.snapshot.prompt_queue == tact_desktop_core::PromptQueueMode::Steer {
            labels.placeholder = SharedString::from(self.text(TextKey::SteerPlaceholder));
        }
        self.prompt.update(cx, |prompt, cx| {
            prompt.set_labels(labels, window, cx);
        });
        let queue = self
            .snapshot
            .composer
            .queue
            .iter()
            .enumerate()
            .map(|(index, item)| {
                let message = QueuedMessage::new(index.to_string(), item.text.to_string())
                    // The queue row must show what the prompt carries: an
                    // image that disappears on its way through the queue is an
                    // image the reader cannot see they are about to send.
                    .attachments(
                        item.attachments.iter().cloned(),
                        i18n::text(self.snapshot.language, TextKey::Attachment),
                    );
                if index == self.queue_cursor {
                    message.note(
                        if self.snapshot.language == tact_catalog::CatalogLocale::Zh {
                            "已选择"
                        } else {
                            "Selected"
                        },
                    )
                } else {
                    message
                }
            })
            .collect::<Vec<_>>();
        let queue_len = queue.len();
        let weak = cx.weak_entity();
        let queue_view = MessageQueue::new("composer-queue")
            .items(queue)
            .editable(true)
            .labels(message_queue_labels(self.snapshot.language))
            .on_event(move |event, window, cx| match event {
                QueueEvent::Removed { id } => {
                    if let Ok(index) = id.parse::<usize>() {
                        let _ = weak.update(cx, |this, _| {
                            this.dispatch(DesktopIntent::RemoveQueued { index });
                        });
                    }
                }
                QueueEvent::SentNow { id } => {
                    if let Ok(index) = id.parse::<usize>() {
                        let _ = weak.update(cx, |this, _| {
                            this.dispatch(DesktopIntent::SendQueuedNow { index });
                        });
                    }
                }
                QueueEvent::EditRequested { id } => {
                    if let Ok(index) = id.parse::<usize>() {
                        let _ = weak.update(cx, |this, cx| {
                            if let Some(item) = this.snapshot.composer.queue.get(index).cloned() {
                                this.prompt.update(cx, |prompt, cx| {
                                    prompt.set_draft(item.text.to_string(), window, cx);
                                    prompt.focus(window, cx);
                                });
                                // Editing a queued prompt puts it back in the
                                // composer, so the composer has to hold the
                                // same files: dropping them here loses the
                                // image on a path that looks like a plain edit.
                                this.attachments = item.attachments.to_vec();
                                this.sync_prompt_attachments(cx);
                                this.dispatch(DesktopIntent::RemoveQueued { index });
                            }
                        });
                    }
                }
                QueueEvent::Cleared => {
                    let _ = weak.update(cx, |this, _| {
                        for index in (0..this.snapshot.composer.queue.len()).rev() {
                            this.dispatch(DesktopIntent::RemoveQueued { index });
                        }
                    });
                }
                QueueEvent::MovedUp { id } | QueueEvent::MovedDown { id } => {
                    if let Ok(index) = id.parse::<usize>() {
                        let to = if matches!(event, QueueEvent::MovedUp { .. }) {
                            index.saturating_sub(1)
                        } else {
                            (index + 1).min(queue_len.saturating_sub(1))
                        };
                        let _ = weak.update(cx, |this, _| {
                            this.dispatch(DesktopIntent::MoveQueued { from: index, to });
                        });
                    }
                }
            });

        v_flex()
            .id("composer-area")
            .debug_selector(|| "composer-area".into())
            .w_full()
            .px(px(crate::ui::layout::COMPOSER_PADDING_X))
            .pb(px(18.))
            // The gap separates the voice banner and the slash overlay from the
            // composer. The queue is *inside* the stack and uses the tighter
            // `ACCESSORY_GAP`, so this no longer widens the badge's gap.
            .gap_2()
            .when(self.voice.listening || self.voice.transcribing, |area| {
                area.child(self.render_voice_status(cx))
            })
            .when_some(self.slash_overlay.clone(), |area, overlay| {
                area.key_context("SlashOverlay")
                    .child(self.render_slash_overlay(&overlay, cx))
            })
            // One column owns the composer and everything stacked above it, so
            // an accessory shares the composer's left gutter instead of
            // centering itself into a second axis. `items_start` is what pins
            // the narrower accessories to that gutter.
            .child(
                v_flex()
                    .id("composer-stack")
                    .debug_selector(|| "composer-stack".into())
                    .w_full()
                    .max_w(px(crate::ui::layout::COMPOSER_WIDTH))
                    .mx_auto()
                    .items_start()
                    .gap(px(crate::ui::layout::ACCESSORY_GAP))
                    .when(!self.snapshot.composer.queue.is_empty(), |stack| {
                        stack.child(self.render_queue_accessory(queue_view, cx))
                    })
                    .child(
                        div()
                            .id("composer-frame")
                            .debug_selector(|| "composer-frame".into())
                            // The stack already caps and centers the column;
                            // re-centering the frame here would give it a
                            // second axis inside it.
                            .w_full()
                            .child(self.prompt.clone()),
                    ),
            )
            .into_any_element()
    }

    /// The queued-prompt badge and, when expanded, its list.
    ///
    /// A composer accessory rather than a second input: it is narrower than the
    /// composer frame and shares its left gutter, and its last row sits one
    /// tight gap above the frame so it reads as attached to the input.
    fn render_queue_accessory(
        &self,
        queue_view: MessageQueue,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let queue_len = self.snapshot.composer.queue.len();
        v_flex()
            .id("composer-queue-accessory")
            .debug_selector(|| "composer-queue-accessory".into())
            .w_full()
            .max_w(px(crate::ui::layout::ACCESSORY_WIDTH))
            // `items_start` is what keeps the badge at its own text width; a
            // stretched child would make a two-word badge as wide as the
            // composer.
            .items_start()
            .gap(px(crate::ui::layout::ACCESSORY_GAP))
            .child(
                div()
                    .id("composer-queue-toggle")
                    .debug_selector(|| "composer-queue-toggle".into())
                    .role(Role::Button)
                    .focusable()
                    .tab_stop(true)
                    .focus_visible(|style| style.bg(gpui::rgba(0x007aff22)))
                    .aria_label(format!(
                        "{} {} {queue_len}",
                        self.text(TextKey::Queue),
                        self.text(TextKey::Expand)
                    ))
                    .cursor_pointer()
                    .rounded_full()
                    .border_1()
                    .border_color(cx.theme().border)
                    .px_2()
                    .py_1()
                    .text_xs()
                    .text_color(cx.theme().link)
                    .bg(cx.theme().accent)
                    .child(format!(
                        "{} {queue_len}",
                        self.text(TextKey::Queued).to_uppercase()
                    ))
                    .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                        this.queue_expanded = !this.queue_expanded;
                        cx.notify();
                    })),
            )
            .when(self.queue_expanded, |accessory| {
                accessory.child(
                    div()
                        .track_focus(&self.queue_focus)
                        .key_context("Queue")
                        .w_full()
                        // Never taller than a few rows: a long queue scrolls
                        // instead of pushing the transcript off screen. The cap
                        // belongs on this wrapper — on the scroll content it
                        // would clamp the content itself and nothing past the
                        // first screenful could be reached.
                        .max_h(px(240.))
                        .child(div().w_full().overflow_y_scrollbar().child(queue_view)),
                )
            })
            .into_any_element()
    }

    fn render_overlay(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        if matches!(self.overlay, Some(Overlay::Reader(_))) {
            return self.render_reader_overlay(window, cx);
        }
        let overlay = self.overlay.clone()?;
        match overlay {
            Overlay::CommandCenter => {
                let compact = command_center::is_compact(f32::from(window.viewport_size().height));
                // The caption is the palette's group label; it is only built
                // when the dialog is tall enough to show it, which is also the
                // only case that pays for counting the catalog.
                // The catalog count is what both the caption and the spoken
                // summary report, so it is computed once.
                let total = tact_desktop_core::catalog_entries(tact_catalog::builtins()).count();
                let caption: Option<String> = (!compact).then(|| {
                    command_center::caption(
                        self.snapshot.language,
                        &self.command_query,
                        self.command_hit_count,
                        total,
                    )
                });
                let description = command_center::summary(
                    self.snapshot.language,
                    &self.command_query,
                    self.command_hit_count,
                    total,
                );
                self.command_search.update(cx, |search, cx| {
                    search.set_caption(caption.clone().map(Into::into), cx)
                });
                Some(command_center::render(
                    command_center::CommandCenterScene {
                        search: self.command_search.clone(),
                        aria_label: self.text(TextKey::CommandCenter).into(),
                        aria_description: description.into(),
                        viewport_width: f32::from(window.viewport_size().width),
                        max_height: overlay_height(window, 620.),
                        hints: (!compact).then(|| command_center::hints(self.snapshot.language)),
                    },
                    cx,
                ))
            }
            Overlay::Settings => Some(self.render_settings_overlay(window, cx)),
            Overlay::Form(form) => {
                let entered = self.form_input.read(cx).value();
                let can_submit =
                    form.choice.is_none() && (!form.required || !entered.trim().is_empty());
                let input_label = form.field.clone().unwrap_or_else(|| form.title.to_string());
                let show_field = form
                    .field
                    .as_deref()
                    .is_some_and(|field| field != form.title.as_ref());
                Some(
                    v_flex()
                        .id("command-form-overlay")
                        .debug_selector(|| "command-form-overlay".into())
                        .role(Role::Dialog)
                        .aria_label(form.title.clone())
                        .w(overlay_width(window, 480.))
                        .p_4()
                        .gap_2()
                        .rounded_lg()
                        .border_1()
                        .border_color(cx.theme().border)
                        .bg(cx.theme().popover)
                        .shadow_lg()
                        .child(
                            div()
                                .text_size(px(16.))
                                .font_semibold()
                                .child(form.title.clone()),
                        )
                        .when(show_field, |panel| {
                            panel.child(
                                div()
                                    .text_sm()
                                    .text_color(cx.theme().muted_foreground)
                                    .child(form.field.clone().unwrap_or_default()),
                            )
                        })
                        .when(form.choice.is_none(), |panel| {
                            panel.child(Input::new(&self.form_input).aria_label(input_label))
                        })
                        .when(matches!(&form.action, FormAction::CreateGoal), |panel| {
                            let criteria_label = self.text(TextKey::Criteria);
                            panel
                                .child(
                                    div()
                                        .text_sm()
                                        .text_color(cx.theme().muted_foreground)
                                        .child(criteria_label),
                                )
                                .child(Input::new(&self.criteria_input).aria_label(criteria_label))
                        })
                        .when_some(form.choice.clone(), |panel, choices| {
                            panel.child(v_flex().gap_1().children(choices.into_iter().map(
                                |(label, value)| {
                                    gpui_base::Button::new(SharedString::from(format!(
                                        "form-choice-{value}"
                                    )))
                                    .debug_selector({
                                        let selector = format!("form-choice-{value}");
                                        move || selector.clone()
                                    })
                                    .aria_label(label.clone())
                                    .rounded_md()
                                    .border_1()
                                    .border_color(cx.theme().border)
                                    .px_2()
                                    .py_1()
                                    .child(label)
                                    .on_click(cx.listener(
                                        move |this, _: &ClickEvent, window, cx| {
                                            this.choose_form_option(value.clone(), window, cx);
                                        },
                                    ))
                                },
                            )))
                        })
                        .child(
                            h_flex()
                                .justify_end()
                                .gap_2()
                                .child(
                                    gpui_base::Button::new("cancel-form")
                                        .aria_label(self.text(TextKey::Cancel))
                                        .px_2()
                                        .py_1()
                                        .child(self.text(TextKey::Cancel))
                                        .on_click(cx.listener(
                                            |this, _: &ClickEvent, window, cx| {
                                                this.close_overlay();
                                                this.restore_focus(window, cx);
                                                cx.notify();
                                            },
                                        )),
                                )
                                .child(
                                    gpui_base::Button::new("submit-form")
                                        .aria_label(self.text(TextKey::Confirm))
                                        .rounded_md()
                                        .bg(cx.theme().primary)
                                        .text_color(cx.theme().primary_foreground)
                                        .px_2()
                                        .py_1()
                                        .child(self.text(TextKey::Confirm))
                                        .when(!can_submit, |button| {
                                            button
                                                .bg(cx.theme().muted)
                                                .text_color(cx.theme().muted_foreground)
                                        })
                                        .when(can_submit, |button| {
                                            button.on_click(cx.listener(
                                                |this, _: &ClickEvent, window, cx| {
                                                    this.submit_form(window, cx);
                                                },
                                            ))
                                        }),
                                ),
                        )
                        .into_any_element(),
                )
            }
            // Readers are rendered before this match, because mounting their
            // typed surface (a diff table) needs `&mut self`.
            Overlay::Reader(_) => None,
            Overlay::ModelPicker(id) => Some(self.render_model_picker(id, window, cx)),
            Overlay::Subagent(child_id) => Some(self.render_subagent_overlay(child_id, window, cx)),
            Overlay::Hooks => Some(self.render_hooks_overlay(window, cx)),
            Overlay::Extensions(tab) => Some(self.render_extensions_overlay(tab, window, cx)),
            Overlay::SessionManager => Some(self.render_session_manager_overlay(window, cx)),
        }
    }

    fn render_reader_overlay(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let mut reader = match self.overlay.as_ref() {
            Some(Overlay::Reader(reader)) => reader.clone(),
            _ => return None,
        };
        if let Some(ReaderRef::Background(id)) = reader.reference.clone()
            && let Some(task) = self
                .snapshot
                .inspector
                .background
                .iter()
                .find(|task| task.id.as_ref() == id)
                .cloned()
        {
            return Some(self.render_background_reader_overlay(&task, window, cx));
        }
        if let Some(ReaderRef::ToolOutput(row)) = reader.reference.clone()
            && let Some(tool) = self
                .tool_row(row)
                .filter(|tool| is_runner_tool_row(tool))
                .cloned()
        {
            let truncated = tool.output.truncated;
            if let Some(Overlay::Reader(stored)) = &mut self.overlay {
                stored.artifact_view = reader.artifact_view;
                stored.selection = reader.selection.take();
                stored.markdown_view = reader.markdown_view.take();
                stored.diff_table = reader.diff_table.take();
                stored.decisions = std::mem::take(&mut reader.decisions);
                stored.diff_epoch = reader.diff_epoch;
                stored.diff_applied = reader.diff_applied;
            }
            return Some(self.render_tool_reader_overlay(&tool, truncated, window, cx));
        }
        let body = self.reader_body(&mut reader, window, cx);
        let truncated = match reader.reference.as_ref() {
            Some(ReaderRef::ToolOutput(row)) => self
                .tool_row(*row)
                .is_some_and(|tool| tool.output.truncated),
            _ => false,
        };
        if let Some(Overlay::Reader(stored)) = &mut self.overlay {
            stored.artifact_view = reader.artifact_view;
            stored.selection = reader.selection.take();
            stored.markdown_view = reader.markdown_view.take();
            stored.diff_table = reader.diff_table.take();
            stored.decisions = std::mem::take(&mut reader.decisions);
            stored.diff_epoch = reader.diff_epoch;
            stored.diff_applied = reader.diff_applied;
        }
        let title = reader.title.clone();
        let help = matches!(title.as_ref(), "Keyboard Shortcuts" | "键盘快捷键");
        let balance = reader.typed == Some(ReaderKind::Balance);
        let contents = reader.markdown.lines().count().max(1) as f32;
        let content_height = (180.0 + contents * 22.0).clamp(340.0, 640.0);
        let balance_height = (180.0 + contents * 22.0).clamp(300.0, 480.0);
        Some(
            v_flex()
                .id("reader-overlay")
                .debug_selector(|| "reader-overlay".into())
                .role(Role::Dialog)
                .aria_label(title.clone())
                .w(overlay_width(
                    window,
                    if help {
                        560.
                    } else if balance {
                        520.
                    } else {
                        760.
                    },
                ))
                .h(overlay_height(
                    window,
                    if help {
                        520.
                    } else if balance {
                        balance_height
                    } else {
                        content_height
                    },
                ))
                .p_4()
                .gap_3()
                .overflow_hidden()
                .rounded_lg()
                .border_1()
                .border_color(cx.theme().border)
                .bg(cx.theme().popover)
                .shadow_lg()
                .child(
                    h_flex()
                        .debug_selector(|| "reader-header".into())
                        .justify_between()
                        .child(div().font_semibold().child(title))
                        .child(
                            div()
                                .id("close-reader")
                                .role(Role::Button)
                                .focusable()
                                .tab_stop(true)
                                .focus_visible(|style| style.bg(gpui::rgba(0x007aff22)))
                                .aria_label(self.text(TextKey::Close))
                                .cursor_pointer()
                                .on_click(cx.listener(|this, _: &ClickEvent, window, cx| {
                                    this.close_overlay();
                                    this.restore_focus(window, cx);
                                    cx.notify();
                                }))
                                .child(self.text(TextKey::Close)),
                        ),
                )
                .when(truncated, |panel| {
                    panel.child(
                        div()
                            .text_xs()
                            .text_color(cx.theme().warning)
                            .child(self.text(TextKey::ToolOutputTruncated)),
                    )
                })
                .child(div().flex_1().min_h_0().child(body))
                .into_any_element(),
        )
    }

    /// The dedicated tool-output modal (bash / shell and friends): header with
    /// the tool glyph, status pill and elapsed time; the invoked command; a
    /// result-dot strip; and the output panel with Copy.
    ///
    /// Replaces the generic Markdown reader for runner-style tool rows so the
    /// command, exit status and (often ANSI-coloured) output each get a proper
    /// surface instead of a title and a raw paragraph.
    fn render_tool_reader_overlay(
        &self,
        tool: &ToolRow,
        truncated: bool,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let palette = theme::current(cx);
        let language = self.snapshot.language;
        let dark = self.snapshot.appearance == Appearance::Dark;
        let (status_label, status_tone) = match tool.status {
            RowStatus::Pending => (self.text(TextKey::Pending), StatusTone::Muted),
            RowStatus::Running => (self.text(TextKey::Running), StatusTone::Run),
            RowStatus::Success | RowStatus::Resolved => {
                (self.text(TextKey::Completed), StatusTone::Ok)
            }
            RowStatus::Failed => (self.text(TextKey::Failed), StatusTone::Bad),
            RowStatus::Cancelled => (self.text(TextKey::Cancelled), StatusTone::Warn),
            RowStatus::Unknown => (self.text(TextKey::Unknown), StatusTone::Muted),
        };
        let title = tool.name.to_string();
        let summary = tool.arg_summary.to_string();
        let command = self.tool_command_text(&tool.arg_full, &tool.arg_summary);
        let output = tool
            .output
            .detail
            .as_deref()
            .or_else(|| {
                (!tool.output.preview.trim().is_empty()).then(|| tool.output.preview.as_ref())
            })
            .unwrap_or_default()
            .to_string();
        let has_output = !output.trim().is_empty();
        let ansi_output = ansi::contains_ansi(&output);
        let line_count = output.lines().count();
        let elapsed = tool
            .duration_ms
            .map(crate::ui::background::format_duration_ms);
        let kicker = |text: &'static str| {
            div()
                .text_size(px(10.5))
                .font_semibold()
                .text_color(palette.faint)
                .child(text)
        };
        let copy_header_click = {
            let command = command.clone();
            cx.listener(move |_: &mut Self, _: &ClickEvent, _, cx| {
                cx.write_to_clipboard(gpui::ClipboardItem::new_string(command.clone()));
            })
        };
        let copy_footer_click = {
            let command = command.clone();
            cx.listener(move |_: &mut Self, _: &ClickEvent, _, cx| {
                cx.write_to_clipboard(gpui::ClipboardItem::new_string(command.clone()));
            })
        };
        let copy_output_header_click = {
            let output = output.clone();
            cx.listener(move |_: &mut Self, _: &ClickEvent, _, cx| {
                cx.write_to_clipboard(gpui::ClipboardItem::new_string(output.clone()));
            })
        };
        let copy_output_footer_click = {
            let output = output.clone();
            cx.listener(move |_: &mut Self, _: &ClickEvent, _, cx| {
                cx.write_to_clipboard(gpui::ClipboardItem::new_string(output.clone()));
            })
        };

        // The result-dot strip: one dot per output line, coloured by what the
        // line says, so a long run's shape reads at a glance.
        let dots: Vec<gpui::Hsla> = output
            .lines()
            .take(32)
            .map(|line| {
                let trimmed = line.trim();
                if trimmed.is_empty() {
                    palette.faint
                } else if trimmed.contains("FAILED")
                    || trimmed.starts_with('✗')
                    || trimmed.starts_with('x')
                    || trimmed.to_lowercase().contains("error")
                {
                    cx.theme().danger
                } else if trimmed.to_lowercase().starts_with("warning") || trimmed.starts_with('!')
                {
                    cx.theme().warning
                } else if trimmed.starts_with('✓')
                    || trimmed.starts_with('✔')
                    || trimmed.contains("passed")
                    || trimmed.contains(" ok")
                {
                    cx.theme().success
                } else {
                    cx.theme().muted_foreground
                }
            })
            .collect();
        let dot_strip = if dots.is_empty() {
            None
        } else {
            Some(
                h_flex()
                    .w_full()
                    .items_center()
                    .gap(px(4.))
                    .flex_wrap()
                    .children(dots.into_iter().map(|color| {
                        div()
                            .flex_none()
                            .size(px(6.))
                            .rounded_full()
                            .bg(color)
                            .into_any_element()
                    })),
            )
        };

        let output_panel = if !has_output {
            div()
                .w_full()
                .flex()
                .flex_col()
                .items_center()
                .justify_center()
                .gap(px(6.))
                .px(px(16.))
                .py(px(26.))
                .child(
                    div()
                        .flex_none()
                        .size(px(30.))
                        .rounded(px(10.))
                        .bg(cx.theme().muted)
                        .flex()
                        .items_center()
                        .justify_center()
                        .font_family(theme::MONO_FONT_FAMILY)
                        .text_size(px(12.))
                        .text_color(cx.theme().muted_foreground)
                        .child("···"),
                )
                .child(
                    div()
                        .text_size(px(12.5))
                        .font_weight(gpui::FontWeight::MEDIUM)
                        .text_color(cx.theme().foreground)
                        .child(match language {
                            tact_catalog::CatalogLocale::En => "No output",
                            tact_catalog::CatalogLocale::Zh => "暂无输出",
                        }),
                )
                .child(
                    div()
                        .text_size(px(11.5))
                        .text_color(cx.theme().muted_foreground)
                        .child(match language {
                            tact_catalog::CatalogLocale::En => "This command produced no output.",
                            tact_catalog::CatalogLocale::Zh => "该命令没有产生输出。",
                        }),
                )
                .into_any_element()
        } else if ansi_output {
            div()
                .id("tool-output-ansi")
                .debug_selector(|| "tool-reader-ansi".into())
                .w_full()
                .min_w(px(0.))
                .child(ansi::element("reader-ansi", &ansi::parse(&output), dark))
                .into_any_element()
        } else {
            div()
                .id("tool-output-scroll")
                .debug_selector(|| "tool-output-scroll".into())
                .w_full()
                .min_w(px(0.))
                .px(px(12.))
                .py(px(12.))
                .font_family(theme::MONO_FONT_FAMILY)
                .text_size(px(11.5))
                .line_height(px(19.))
                .text_color(cx.theme().foreground)
                .child(output.clone())
                .into_any_element()
        };
        let output_summary = match language {
            tact_catalog::CatalogLocale::En => format!("output · {line_count} lines"),
            tact_catalog::CatalogLocale::Zh => format!("输出 · {line_count} 行"),
        };
        // The modal is capped, the header and footer keep their height, so
        // the body gets what is left and scrolls inside it. A cap on the
        // column itself (rather than a flex fill) because the root only has a
        // max height: without a bound here the column grows to its content and
        // the modal clips it mid-line.
        let body_max = (overlay_height(window, 660.) - px(140.)).max(px(120.));

        v_flex()
            .id("reader-overlay")
            .debug_selector(|| "reader-overlay".into())
            .role(Role::Dialog)
            .aria_label(title.clone())
            .w(overlay_width(window, 620.))
            .max_h(overlay_height(window, 660.))
            .overflow_hidden()
            .rounded(px(20.))
            .border_1()
            .border_color(cx.theme().border)
            .bg(cx.theme().popover)
            .shadow_lg()
            .child(
                h_flex()
                    .debug_selector(|| "reader-header".into())
                    .w_full()
                    .min_w(px(0.))
                    .items_center()
                    .gap(px(12.))
                    .px(px(20.))
                    .pt(px(18.))
                    .pb(px(14.))
                    .child(
                        div()
                            .flex_none()
                            .size(px(36.))
                            .rounded(px(10.))
                            .bg(cx.theme().muted)
                            .flex()
                            .items_center()
                            .justify_center()
                            .font_family(theme::MONO_FONT_FAMILY)
                            .text_size(px(13.))
                            .font_weight(gpui::FontWeight::BOLD)
                            .text_color(cx.theme().foreground)
                            .child(">_"),
                    )
                    .child(
                        v_flex()
                            .flex_1()
                            .min_w(px(0.))
                            .gap(px(2.))
                            .child(
                                div()
                                    .text_size(px(15.))
                                    .font_semibold()
                                    .line_height(px(20.))
                                    .child(title.clone()),
                            )
                            .child(
                                div()
                                    .truncate()
                                    .font_family(theme::MONO_FONT_FAMILY)
                                    .text_size(px(11.))
                                    .text_color(cx.theme().muted_foreground)
                                    .child(summary.clone()),
                            ),
                    )
                    .child(status_pill(status_label, status_tone, cx))
                    .when_some(elapsed, |header, elapsed| {
                        header.child(
                            div()
                                .flex_none()
                                .font_family(theme::MONO_FONT_FAMILY)
                                .text_size(px(10.))
                                .text_color(cx.theme().muted_foreground)
                                .child(elapsed),
                        )
                    })
                    .child(
                        div()
                            .id("close-reader")
                            .role(Role::Button)
                            .focusable()
                            .tab_stop(true)
                            .focus_visible(|style| style.bg(cx.theme().accent))
                            .aria_label(self.text(TextKey::Close))
                            .cursor_pointer()
                            .flex_none()
                            .size(px(30.))
                            .rounded_full()
                            .flex()
                            .items_center()
                            .justify_center()
                            .text_size(px(15.))
                            .text_color(cx.theme().muted_foreground)
                            .hover(|style| style.bg(cx.theme().secondary))
                            .child("✕")
                            .on_click(cx.listener(|this, _: &ClickEvent, window, cx| {
                                this.close_overlay();
                                this.restore_focus(window, cx);
                                cx.notify();
                            })),
                    ),
            )
            .child(
                // The body is the scroll: header and footer stay put while a
                // long command, a full output tail or the result strip runs
                // past the modal's height. Without this the column could not
                // shrink, pushed the footer out and the modal clipped the
                // output mid-line.
                div()
                    .w_full()
                    .min_w(px(0.))
                    // The cap sits on this wrapper, not on the scroll content:
                    // `overflow_y_scrollbar` copies the element's size onto its
                    // root and keeps the same cap on the content, which would
                    // clamp the content to the viewport and leave nothing to
                    // scroll.
                    .max_h(body_max)
                    .child(
                        v_flex()
                            .id("tool-reader-body")
                            .debug_selector(|| "tool-reader-body".into())
                            .w_full()
                            .min_w(px(0.))
                            .overflow_y_scrollbar()
                            .gap(px(14.))
                            .px(px(20.))
                            .pb(px(16.))
                            .child(
                                v_flex()
                                    .w_full()
                                    .min_w(px(0.))
                                    .child(
                                        h_flex()
                                            .w_full()
                                            .items_center()
                                            .justify_between()
                                            .mb(px(6.))
                                            .child(kicker(match language {
                                                tact_catalog::CatalogLocale::En => "COMMAND",
                                                tact_catalog::CatalogLocale::Zh => "命令",
                                            }))
                                            .child(
                                                div()
                                                    .id("tool-copy-command")
                                                    .role(Role::Button)
                                                    .focusable()
                                                    .tab_stop(true)
                                                    .focus_visible(|style| {
                                                        style.bg(cx.theme().accent)
                                                    })
                                                    .aria_label(match language {
                                                        tact_catalog::CatalogLocale::En => {
                                                            "Copy command"
                                                        }
                                                        tact_catalog::CatalogLocale::Zh => {
                                                            "复制命令"
                                                        }
                                                    })
                                                    .cursor_pointer()
                                                    .text_size(px(11.))
                                                    .text_color(cx.theme().muted_foreground)
                                                    .hover(|style| {
                                                        style.text_color(cx.theme().foreground)
                                                    })
                                                    .child(match language {
                                                        tact_catalog::CatalogLocale::En => "Copy",
                                                        tact_catalog::CatalogLocale::Zh => "复制",
                                                    })
                                                    .on_click(copy_header_click),
                                            ),
                                    )
                                    .child(
                                        div()
                                            .w_full()
                                            .min_w(px(0.))
                                            .rounded(px(12.))
                                            .border_1()
                                            .border_color(cx.theme().border)
                                            .bg(palette.code_bg)
                                            .px(px(12.))
                                            .py(px(11.))
                                            .font_family(theme::MONO_FONT_FAMILY)
                                            .text_size(px(11.5))
                                            .line_height(px(18.))
                                            .text_color(cx.theme().foreground)
                                            .child(command.clone()),
                                    ),
                            )
                            .when_some(dot_strip, |body, dots| {
                                body.child(
                                    v_flex()
                                        .w_full()
                                        .min_w(px(0.))
                                        .gap(px(6.))
                                        .child(kicker(match language {
                                            tact_catalog::CatalogLocale::En => "RESULT",
                                            tact_catalog::CatalogLocale::Zh => "结果",
                                        }))
                                        .child(dots),
                                )
                            })
                            .when(truncated, |body| {
                                body.child(
                                    div()
                                        .text_size(px(11.))
                                        .text_color(cx.theme().warning)
                                        .child(self.text(TextKey::ToolOutputTruncated)),
                                )
                            })
                            .child(
                                v_flex()
                                    .w_full()
                                    .min_w(px(0.))
                                    .child(kicker(match language {
                                        tact_catalog::CatalogLocale::En => "OUTPUT",
                                        tact_catalog::CatalogLocale::Zh => "输出",
                                    }))
                                    .child(
                                        v_flex()
                                            .w_full()
                                            .min_w(px(0.))
                                            .mt(px(6.))
                                            .rounded(px(12.))
                                            .border_1()
                                            .border_color(cx.theme().border)
                                            .bg(palette.code_bg)
                                            .overflow_hidden()
                                            .child(
                                                h_flex()
                                                    .w_full()
                                                    .items_center()
                                                    .justify_between()
                                                    .px(px(12.))
                                                    .py(px(8.))
                                                    .border_b_1()
                                                    .border_color(cx.theme().border)
                                                    .child(
                                                        h_flex()
                                                            .items_center()
                                                            .gap(px(6.))
                                                            .text_size(px(11.))
                                                            .text_color(cx.theme().muted_foreground)
                                                            .child(
                                                                div()
                                                                    .size(px(6.))
                                                                    .rounded_full()
                                                                    .bg(if has_output {
                                                                        cx.theme().primary
                                                                    } else {
                                                                        cx.theme().muted_foreground
                                                                    }),
                                                            )
                                                            .child(output_summary),
                                                    )
                                                    .when(has_output, |bar| {
                                                        bar.child(
                                                    div()
                                                        .id("tool-copy-output")
                                                        .role(Role::Button)
                                                        .focusable()
                                                        .tab_stop(true)
                                                        .focus_visible(|style| {
                                                            style.bg(cx.theme().accent)
                                                        })
                                                        .cursor_pointer()
                                                        .text_size(px(11.))
                                                        .text_color(cx.theme().muted_foreground)
                                                        .hover(|style| {
                                                            style.text_color(cx.theme().foreground)
                                                        })
                                                        .child(match language {
                                                            tact_catalog::CatalogLocale::En => {
                                                                "Copy output"
                                                            }
                                                            tact_catalog::CatalogLocale::Zh => {
                                                                "复制输出"
                                                            }
                                                        })
                                                        .on_click(copy_output_header_click),
                                                )
                                                    }),
                                            )
                                            .child(output_panel),
                                    ),
                            ),
                    ),
            )
            .child(
                h_flex()
                    .debug_selector(|| "tool-reader-footer".into())
                    .flex_none()
                    .w_full()
                    .items_center()
                    .justify_end()
                    .gap(px(8.))
                    .px(px(20.))
                    .pt(px(14.))
                    .pb(px(18.))
                    .child(
                        modal_button(
                            "tool-copy-command-button",
                            match language {
                                tact_catalog::CatalogLocale::En => "Copy command",
                                tact_catalog::CatalogLocale::Zh => "复制命令",
                            },
                            ModalButtonTone::Secondary,
                            cx,
                        )
                        .on_click(copy_footer_click),
                    )
                    .when(has_output, |footer| {
                        footer.child(
                            modal_button(
                                "tool-copy-output-button",
                                match language {
                                    tact_catalog::CatalogLocale::En => "Copy output",
                                    tact_catalog::CatalogLocale::Zh => "复制输出",
                                },
                                ModalButtonTone::Primary,
                                cx,
                            )
                            .on_click(copy_output_footer_click),
                        )
                    }),
            )
            .into_any_element()
    }

    /// The command line a runner tool row invoked: prefer the full argument
    /// payload when it looks like a single command string, else the summary.
    fn tool_command_text(&self, arg_full: &Option<Arc<str>>, arg_summary: &Arc<str>) -> String {
        let raw = arg_full
            .as_deref()
            .filter(|value| !value.trim().is_empty())
            .unwrap_or(arg_summary.as_ref());
        let trimmed = raw.trim();
        if trimmed.starts_with('{')
            && let Ok(value) = serde_json::from_str::<serde_json::Value>(trimmed)
            && let Some(command) = value
                .get("command")
                .or_else(|| value.get("cmd"))
                .and_then(|value| value.as_str())
        {
            return command.to_string();
        }
        if trimmed.is_empty() {
            "—".to_string()
        } else {
            trimmed.to_string()
        }
    }

    /// The dedicated Background task modal: header, command block, meta cards,
    /// output panel, and footer actions.
    ///
    /// Replaces the generic Markdown reader for `ReaderRef::Background` so the
    /// task's status, command, timestamps, output and actions each have a
    /// proper surface instead of a bulleted list.
    fn render_background_reader_overlay(
        &self,
        task: &tact_desktop_core::BackgroundTaskView,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let palette = theme::current(cx);
        let language = self.snapshot.language;
        let dark = self.snapshot.appearance == Appearance::Dark;
        let now_ms = chrono::Utc::now().timestamp_millis();
        let running = task.status == tact_desktop_core::BackgroundTaskStatusSnapshot::Running;
        let status_label = background_status_label(task.status, language);
        let status_tone = match task.status {
            tact_desktop_core::BackgroundTaskStatusSnapshot::Running => StatusTone::Run,
            tact_desktop_core::BackgroundTaskStatusSnapshot::Completed => StatusTone::Ok,
            tact_desktop_core::BackgroundTaskStatusSnapshot::Error => StatusTone::Bad,
        };
        let elapsed = crate::ui::background::elapsed_label(task, now_ms);
        let command = task.command.to_string();
        let output = task.output_tail.to_string();
        let has_output = !output.trim().is_empty();
        let ansi_output = ansi::contains_ansi(&output);
        let line_count = output.lines().count();
        let started = format_timestamp_ms(task.started_at);
        let finished = task
            .finished_at
            .map(format_timestamp_ms)
            .unwrap_or_else(|| "—".into());
        let output_path = task.output_path.as_ref().map(|path| path.to_string());
        let title = match language {
            tact_catalog::CatalogLocale::En => "Background task",
            tact_catalog::CatalogLocale::Zh => "后台任务",
        };
        let command_label = match language {
            tact_catalog::CatalogLocale::En => "COMMAND",
            tact_catalog::CatalogLocale::Zh => "命令",
        };
        let output_label = match language {
            tact_catalog::CatalogLocale::En => "OUTPUT",
            tact_catalog::CatalogLocale::Zh => "输出",
        };
        let started_label = self.text(TextKey::DetailStarted);
        let finished_label = match language {
            tact_catalog::CatalogLocale::En => "Finished",
            tact_catalog::CatalogLocale::Zh => "结束",
        };
        let output_path_label = match language {
            tact_catalog::CatalogLocale::En => "Output path",
            tact_catalog::CatalogLocale::Zh => "输出路径",
        };
        let kicker = |text: &'static str| {
            div()
                .text_size(px(10.5))
                .font_semibold()
                .text_color(palette.faint)
                .child(text)
        };
        let field = |label: &'static str, value: String, path: bool, cx: &mut Context<Self>| {
            v_flex()
                .min_w(px(0.))
                .gap(px(3.))
                .rounded(px(12.))
                .border_1()
                .border_color(cx.theme().border)
                .bg(palette.tile)
                .px(px(12.))
                .py(px(9.))
                .child(
                    div()
                        .text_size(px(10.5))
                        .text_color(cx.theme().muted_foreground)
                        .child(label),
                )
                .child(
                    div()
                        .w_full()
                        .min_w(px(0.))
                        .truncate()
                        .when(path, |value| {
                            value
                                .font_family(theme::MONO_FONT_FAMILY)
                                .text_size(px(11.))
                        })
                        .when(!path, |value| {
                            value
                                .text_size(px(12.5))
                                .font_weight(gpui::FontWeight::MEDIUM)
                        })
                        .text_color(cx.theme().foreground)
                        .child(value),
                )
        };
        let copy_header_click = {
            let command = command.clone();
            cx.listener(move |_: &mut Self, _: &ClickEvent, _, cx| {
                cx.write_to_clipboard(gpui::ClipboardItem::new_string(command.clone()));
            })
        };
        let copy_footer_click = {
            let command = command.clone();
            cx.listener(move |_: &mut Self, _: &ClickEvent, _, cx| {
                cx.write_to_clipboard(gpui::ClipboardItem::new_string(command.clone()));
            })
        };
        let open_log_header = output_path.clone().map(|path| {
            cx.listener(move |_: &mut Self, _: &ClickEvent, _, cx| {
                let url = format!("file://{path}");
                cx.open_url(url.as_str());
            })
        });
        let open_log_footer = output_path.clone().map(|path| {
            cx.listener(move |_: &mut Self, _: &ClickEvent, _, cx| {
                let url = format!("file://{path}");
                cx.open_url(url.as_str());
            })
        });
        let output_panel = if !has_output {
            div()
                .w_full()
                .flex()
                .flex_col()
                .items_center()
                .justify_center()
                .gap(px(6.))
                .px(px(16.))
                .py(px(26.))
                .child(
                    div()
                        .flex_none()
                        .size(px(30.))
                        .rounded(px(10.))
                        .bg(cx.theme().muted)
                        .flex()
                        .items_center()
                        .justify_center()
                        .font_family(theme::MONO_FONT_FAMILY)
                        .text_size(px(12.))
                        .text_color(cx.theme().muted_foreground)
                        .child("···"),
                )
                .child(
                    div()
                        .text_size(px(12.5))
                        .font_weight(gpui::FontWeight::MEDIUM)
                        .text_color(cx.theme().foreground)
                        .child(match language {
                            tact_catalog::CatalogLocale::En => "No output yet",
                            tact_catalog::CatalogLocale::Zh => "暂无输出",
                        }),
                )
                .child(
                    div()
                        .text_size(px(11.5))
                        .text_color(cx.theme().muted_foreground)
                        .child(match language {
                            tact_catalog::CatalogLocale::En => {
                                "The task is still running — output will appear here."
                            }
                            tact_catalog::CatalogLocale::Zh => "任务仍在运行，输出会显示在这里。",
                        }),
                )
                .into_any_element()
        } else if ansi_output {
            div()
                .id("background-output-ansi")
                .debug_selector(|| "reader-background-ansi".into())
                .w_full()
                .min_w(px(0.))
                .child(ansi::element("reader-ansi", &ansi::parse(&output), dark))
                .into_any_element()
        } else {
            div()
                .id("background-output-scroll")
                .debug_selector(|| "background-output-scroll".into())
                .w_full()
                .min_w(px(0.))
                .px(px(12.))
                .py(px(12.))
                .font_family(theme::MONO_FONT_FAMILY)
                .text_size(px(11.5))
                .line_height(px(19.))
                .text_color(cx.theme().foreground)
                .child(output.clone())
                .into_any_element()
        };
        let output_summary = if running {
            match language {
                tact_catalog::CatalogLocale::En => "live tail".to_string(),
                tact_catalog::CatalogLocale::Zh => "实时输出".to_string(),
            }
        } else {
            match language {
                tact_catalog::CatalogLocale::En => format!("output tail · {line_count} lines"),
                tact_catalog::CatalogLocale::Zh => format!("输出尾部 · {line_count} 行"),
            }
        };
        // Same rule as the tool reader: the body takes the height left under
        // the modal's cap and scrolls there.
        let body_max = (overlay_height(window, 660.) - px(140.)).max(px(120.));

        v_flex()
            .id("reader-overlay")
            .debug_selector(|| "reader-overlay".into())
            .role(Role::Dialog)
            .aria_label(title)
            .w(overlay_width(window, 620.))
            .max_h(overlay_height(window, 660.))
            .overflow_hidden()
            .rounded(px(20.))
            .border_1()
            .border_color(cx.theme().border)
            .bg(cx.theme().popover)
            .shadow_lg()
            .child(
                h_flex()
                    .debug_selector(|| "reader-header".into())
                    .w_full()
                    .min_w(px(0.))
                    .items_center()
                    .gap(px(12.))
                    .px(px(20.))
                    .pt(px(18.))
                    .pb(px(14.))
                    .child(
                        div()
                            .flex_none()
                            .size(px(36.))
                            .rounded(px(10.))
                            .bg(cx.theme().muted)
                            .flex()
                            .items_center()
                            .justify_center()
                            .font_family(theme::MONO_FONT_FAMILY)
                            .text_size(px(13.))
                            .font_weight(gpui::FontWeight::BOLD)
                            .text_color(cx.theme().foreground)
                            .child(">_"),
                    )
                    .child(
                        v_flex()
                            .flex_1()
                            .min_w(px(0.))
                            .gap(px(2.))
                            .child(
                                div()
                                    .text_size(px(15.))
                                    .font_semibold()
                                    .line_height(px(20.))
                                    .child(title),
                            )
                            .child(
                                div()
                                    .truncate()
                                    .font_family(theme::MONO_FONT_FAMILY)
                                    .text_size(px(11.))
                                    .text_color(cx.theme().muted_foreground)
                                    .child(task.id.to_string()),
                            ),
                    )
                    .child(status_pill(status_label, status_tone, cx))
                    .when_some(elapsed, |header, elapsed| {
                        header.child(
                            div()
                                .flex_none()
                                .font_family(theme::MONO_FONT_FAMILY)
                                .text_size(px(10.))
                                .text_color(cx.theme().muted_foreground)
                                .child(elapsed),
                        )
                    })
                    .child(
                        div()
                            .id("close-reader")
                            .role(Role::Button)
                            .focusable()
                            .tab_stop(true)
                            .focus_visible(|style| style.bg(cx.theme().accent))
                            .aria_label(self.text(TextKey::Close))
                            .cursor_pointer()
                            .flex_none()
                            .size(px(30.))
                            .rounded_full()
                            .flex()
                            .items_center()
                            .justify_center()
                            .text_size(px(15.))
                            .text_color(cx.theme().muted_foreground)
                            .hover(|style| style.bg(cx.theme().secondary))
                            .child("✕")
                            .on_click(cx.listener(|this, _: &ClickEvent, window, cx| {
                                this.close_overlay();
                                this.restore_focus(window, cx);
                                cx.notify();
                            })),
                    ),
            )
            .child(
                // Same scroll rule as the tool reader: the body scrolls inside
                // the modal so the full output tail is reachable and the
                // footer never gets pushed past the rounded frame.
                div()
                    .w_full()
                    .min_w(px(0.))
                    // The cap sits on this wrapper, not on the scroll content:
                    // `overflow_y_scrollbar` copies the element's size onto its
                    // root and keeps the same cap on the content, which would
                    // clamp the content to the viewport and leave nothing to
                    // scroll.
                    .max_h(body_max)
                    .child(
                        v_flex()
                            .id("background-reader-body")
                            .debug_selector(|| "background-reader-body".into())
                            .w_full()
                            .min_w(px(0.))
                            .overflow_y_scrollbar()
                            .gap(px(14.))
                            .px(px(20.))
                            .pb(px(16.))
                            .child(
                                v_flex()
                                    .w_full()
                                    .min_w(px(0.))
                                    .child(
                                        h_flex()
                                            .w_full()
                                            .items_center()
                                            .justify_between()
                                            .mb(px(6.))
                                            .child(kicker(command_label))
                                            .child(
                                                div()
                                                    .id("background-copy-command")
                                                    .role(Role::Button)
                                                    .focusable()
                                                    .tab_stop(true)
                                                    .focus_visible(|style| {
                                                        style.bg(cx.theme().accent)
                                                    })
                                                    .aria_label(match language {
                                                        tact_catalog::CatalogLocale::En => {
                                                            "Copy command"
                                                        }
                                                        tact_catalog::CatalogLocale::Zh => {
                                                            "复制命令"
                                                        }
                                                    })
                                                    .cursor_pointer()
                                                    .text_size(px(11.))
                                                    .text_color(cx.theme().muted_foreground)
                                                    .hover(|style| {
                                                        style.text_color(cx.theme().foreground)
                                                    })
                                                    .child(match language {
                                                        tact_catalog::CatalogLocale::En => "Copy",
                                                        tact_catalog::CatalogLocale::Zh => "复制",
                                                    })
                                                    .on_click(copy_header_click),
                                            ),
                                    )
                                    .child(
                                        div()
                                            .w_full()
                                            .min_w(px(0.))
                                            .rounded(px(12.))
                                            .border_1()
                                            .border_color(cx.theme().border)
                                            .bg(palette.code_bg)
                                            .px(px(12.))
                                            .py(px(11.))
                                            .font_family(theme::MONO_FONT_FAMILY)
                                            .text_size(px(11.5))
                                            .line_height(px(18.))
                                            .text_color(cx.theme().foreground)
                                            .child(command.clone()),
                                    ),
                            )
                            .child(
                                div()
                                    .w_full()
                                    .grid()
                                    .grid_cols(2)
                                    .gap(px(8.))
                                    .child(field(started_label, started, false, cx))
                                    .child(field(finished_label, finished, false, cx))
                                    .child(
                                        v_flex()
                                            .col_span(2)
                                            .min_w(px(0.))
                                            .gap(px(3.))
                                            .rounded(px(12.))
                                            .border_1()
                                            .border_color(cx.theme().border)
                                            .bg(palette.tile)
                                            .px(px(12.))
                                            .py(px(9.))
                                            .child(
                                                div()
                                                    .text_size(px(10.5))
                                                    .text_color(cx.theme().muted_foreground)
                                                    .child(output_path_label),
                                            )
                                            .child(
                                                div()
                                                    .w_full()
                                                    .min_w(px(0.))
                                                    .truncate()
                                                    .font_family(theme::MONO_FONT_FAMILY)
                                                    .text_size(px(11.))
                                                    .text_color(cx.theme().foreground)
                                                    .child(
                                                        output_path
                                                            .clone()
                                                            .unwrap_or_else(|| "—".into()),
                                                    ),
                                            ),
                                    ),
                            )
                            .child(
                                v_flex()
                                    .w_full()
                                    .min_w(px(0.))
                                    .child(kicker(output_label))
                                    .child(
                                        v_flex()
                                            .w_full()
                                            .min_w(px(0.))
                                            .mt(px(6.))
                                            .rounded(px(12.))
                                            .border_1()
                                            .border_color(cx.theme().border)
                                            .bg(palette.code_bg)
                                            .overflow_hidden()
                                            .child(
                                                h_flex()
                                                    .w_full()
                                                    .items_center()
                                                    .justify_between()
                                                    .px(px(12.))
                                                    .py(px(8.))
                                                    .border_b_1()
                                                    .border_color(cx.theme().border)
                                                    .text_size(px(11.))
                                                    .text_color(cx.theme().muted_foreground)
                                                    .child(
                                                        h_flex()
                                                            .items_center()
                                                            .gap(px(6.))
                                                            .child(
                                                                div()
                                                                    .size(px(6.))
                                                                    .rounded_full()
                                                                    .bg(if running {
                                                                        cx.theme().primary
                                                                    } else {
                                                                        cx.theme().muted_foreground
                                                                    }),
                                                            )
                                                            .child(output_summary),
                                                    )
                                                    .when_some(open_log_header, |bar, handler| {
                                                        bar.child(
                                                    div()
                                                        .id("background-open-log")
                                                        .role(Role::Button)
                                                        .focusable()
                                                        .tab_stop(true)
                                                        .focus_visible(|style| {
                                                            style.bg(cx.theme().accent)
                                                        })
                                                        .cursor_pointer()
                                                        .text_size(px(11.))
                                                        .text_color(cx.theme().muted_foreground)
                                                        .hover(|style| {
                                                            style.text_color(cx.theme().foreground)
                                                        })
                                                        .child(match language {
                                                            tact_catalog::CatalogLocale::En => {
                                                                "Open log file ↗"
                                                            }
                                                            tact_catalog::CatalogLocale::Zh => {
                                                                "打开日志 ↗"
                                                            }
                                                        })
                                                        .on_click(handler),
                                                )
                                                    }),
                                            )
                                            .child(output_panel),
                                    ),
                            ),
                    ),
            )
            .child(
                h_flex()
                    .debug_selector(|| "background-reader-footer".into())
                    .flex_none()
                    .w_full()
                    .items_center()
                    .justify_end()
                    .gap(px(8.))
                    .px(px(20.))
                    .pt(px(14.))
                    .pb(px(18.))
                    .when(running, |footer| {
                        let id = task.id.to_string();
                        footer.child(
                            modal_button(
                                "background-stop-task",
                                match language {
                                    tact_catalog::CatalogLocale::En => "Stop task",
                                    tact_catalog::CatalogLocale::Zh => "停止任务",
                                },
                                ModalButtonTone::Danger,
                                cx,
                            )
                            .on_click(cx.listener(
                                move |this, _: &ClickEvent, _, _| {
                                    this.dispatch(DesktopIntent::CancelBackgroundTask {
                                        task_id: id.clone(),
                                    });
                                },
                            )),
                        )
                    })
                    .child(
                        modal_button(
                            "background-copy-command-button",
                            match language {
                                tact_catalog::CatalogLocale::En => "Copy command",
                                tact_catalog::CatalogLocale::Zh => "复制命令",
                            },
                            ModalButtonTone::Secondary,
                            cx,
                        )
                        .on_click(copy_footer_click),
                    )
                    .when_some(open_log_footer, |footer, handler| {
                        footer.child(
                            modal_button(
                                "background-open-output",
                                match language {
                                    tact_catalog::CatalogLocale::En => "Open output file",
                                    tact_catalog::CatalogLocale::Zh => "打开输出文件",
                                },
                                ModalButtonTone::Primary,
                                cx,
                            )
                            .on_click(handler),
                        )
                    }),
            )
            .into_any_element()
    }

    /// Picks the typed surface for the row behind a reader.
    ///
    /// A tool's terminal output is painted with its ANSI colours, a web
    /// search becomes `SearchResults`, a written file becomes an
    /// `ArtifactPanel`, and a patch that touches several files becomes a
    /// `DiffTable`. Everything else stays Markdown.
    fn reader_body(
        &mut self,
        reader: &mut ReaderState,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        if reader.typed == Some(ReaderKind::Balance) {
            return InsightCard::untitled("balance-reader-card")
                .body(reader.markdown.to_string())
                .into_any_element();
        }
        let dark = self.snapshot.appearance == Appearance::Dark;
        match reader.reference.clone() {
            Some(ReaderRef::ToolOutput(row)) => {
                if let Some(tool) = self.tool_row(row).cloned() {
                    let detail = tool
                        .output
                        .detail
                        .as_deref()
                        .unwrap_or(reader.markdown.as_ref());
                    if web_search::is_search_tool(&tool.name) {
                        let hits = web_search::parse(detail);
                        if !hits.is_empty() {
                            let query = web_search::query(&tool.name, &tool.arg_summary);
                            return div()
                                .debug_selector(|| "reader-search".into())
                                .w_full()
                                .child(
                                    SearchResults::new("reader-search", query)
                                        .results(hits.iter().map(|hit| {
                                            SearchResult::new(hit.url.clone(), hit.title.clone())
                                                .domain(hit.domain.clone())
                                        }))
                                        .on_event(|event, _, cx| {
                                            let SearchResultsEvent::Opened { id } = event;
                                            cx.open_url(id.as_ref());
                                        }),
                                )
                                .into_any_element();
                        }
                    }
                    if let tact_desktop_core::ToolBody::Code { language, text } = &tool.body
                        && !text.trim().is_empty()
                    {
                        let kind = match language.as_deref() {
                            Some("markdown" | "md") => ArtifactKind::Markdown,
                            _ => ArtifactKind::Code,
                        };
                        let mut artifact = Artifact::new(
                            format!("reader-artifact-{:?}", tool.id),
                            if tool.arg_summary.is_empty() {
                                tool.name.to_string()
                            } else {
                                tool.arg_summary.to_string()
                            },
                            text.to_string(),
                        )
                        .kind(kind);
                        if let Some(language) = language {
                            artifact = artifact.language(language.to_string());
                        }
                        let weak = cx.weak_entity();
                        return div()
                            .h(px(420.))
                            .w_full()
                            .debug_selector(|| "reader-artifact-panel".into())
                            .child(
                                ArtifactPanel::new("reader-artifact", &artifact)
                                    .view(reader.artifact_view)
                                    .on_event(move |event, _, cx| {
                                        let ArtifactPanelEvent::ViewSelected { view, .. } = event
                                        else {
                                            return;
                                        };
                                        let _ = weak.update(cx, |this, cx| {
                                            if let Some(Overlay::Reader(reader)) = &mut this.overlay
                                            {
                                                reader.artifact_view = *view;
                                            }
                                            cx.notify();
                                        });
                                    }),
                            )
                            .into_any_element();
                    }
                    if ansi::contains_ansi(detail) {
                        return ansi::element("reader-ansi", &ansi::parse(detail), dark);
                    }
                }
                reader_markdown_element(reader, window, cx)
            }
            Some(ReaderRef::Background(id)) if !id.is_empty() => {
                if let Some(task) = self
                    .snapshot
                    .inspector
                    .background
                    .iter()
                    .find(|task| task.id.as_ref() == id)
                    && ansi::contains_ansi(&task.output_tail)
                {
                    let elapsed = task
                        .finished_at
                        .unwrap_or_else(|| chrono::Utc::now().timestamp_millis())
                        .saturating_sub(task.started_at)
                        .max(0) as u64;
                    let elapsed = crate::ui::background::format_duration_ms(elapsed);
                    return v_flex()
                        .debug_selector(|| "reader-background-ansi".into())
                        .w_full()
                        .min_w_0()
                        .gap_2()
                        .child(
                            h_flex()
                                .min_w_0()
                                .gap_2()
                                .child(
                                    div()
                                        .min_w_0()
                                        .truncate()
                                        .text_sm()
                                        .child(task.command.to_string()),
                                )
                                .child(
                                    div()
                                        .text_xs()
                                        .text_color(cx.theme().muted_foreground)
                                        .child(format!(
                                            "{} · {elapsed}",
                                            background_status_label(
                                                task.status,
                                                self.snapshot.language
                                            )
                                        )),
                                ),
                        )
                        .child(ansi::element(
                            "reader-ansi",
                            &ansi::parse(&task.output_tail),
                            dark,
                        ))
                        .into_any_element();
                }
                reader_markdown_element(reader, window, cx)
            }
            Some(ReaderRef::Diff(row)) => {
                if let Some(patch) = self.diff_row_patch(row).cloned()
                    && diff_review::is_multi_file(&patch)
                {
                    let files = diff_review::files(&patch);
                    return self.diff_table_body(reader, &files, window, cx);
                }
                reader_markdown_element(reader, window, cx)
            }
            _ => reader_markdown_element(reader, window, cx),
        }
    }

    fn tool_row(&self, id: RowId) -> Option<&ToolRow> {
        self.snapshot.transcript.iter().find_map(|row| {
            let RowBody::ToolGroup(group) = &row.body else {
                return None;
            };
            group.items.iter().find_map(|item| match item {
                ToolGroupItem::Tool(tool) if tool.id == id => Some(tool),
                _ => None,
            })
        })
    }

    fn diff_row_patch(&self, id: RowId) -> Option<&Arc<str>> {
        self.snapshot
            .transcript
            .iter()
            .find_map(|row| match &row.body {
                RowBody::Diff(diff) if row.id == id => Some(&diff.patch),
                _ => None,
            })
    }

    fn diff_table_body(
        &mut self,
        reader: &mut ReaderState,
        files: &[diff_review::FileDiff],
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        if reader.decisions.len() != files.len() {
            reader.decisions = vec![DiffProposalState::Pending; files.len()];
            reader.diff_table = None;
        }
        if reader.diff_table.is_none() {
            let label = self.text(TextKey::ChangedFiles);
            let table = cx.new(|cx| DiffTable::new("reader-diff", label, window, cx));
            table.update(cx, |table, cx| {
                table.set_labels(
                    DiffTableLabels {
                        accept: self.text(TextKey::Accept).into(),
                        reject: self.text(TextKey::Reject).into(),
                    },
                    cx,
                );
                table.set_columns(
                    [
                        DiffColumn::new("file", self.text(TextKey::File)).width_in_rems(20.),
                        DiffColumn::new("added", "+").fixed(true).width_in_rems(3.5),
                        DiffColumn::new("removed", "−")
                            .fixed(true)
                            .width_in_rems(3.5),
                    ],
                    window,
                    cx,
                );
                table.set_rows(diff_rows(files, &reader.decisions), window, cx);
                if !files.is_empty() {
                    // Review is a decision surface: start on the first file
                    // so its accept/reject actions are visible.
                    table.set_selected_row("file-0", window, cx);
                }
            });
            let subscription = cx.subscribe(&table, |this, _, event, cx| {
                if let DiffTableEvent::DecisionRequested { row_id, action, .. } = event
                    && let Some(index) = row_id
                        .as_ref()
                        .strip_prefix("file-")
                        .and_then(|index| index.parse::<usize>().ok())
                    && let Some(Overlay::Reader(reader)) = &mut this.overlay
                    && index < reader.decisions.len()
                {
                    reader.decisions[index] = match action {
                        DiffProposalAction::Accept => DiffProposalState::Accepted,
                        DiffProposalAction::Reject => DiffProposalState::Rejected,
                    };
                    reader.diff_epoch = reader.diff_epoch.wrapping_add(1);
                }
                cx.notify();
            });
            self._subscriptions.push(subscription);
            reader.diff_table = Some(table);
            reader.diff_applied = reader.diff_epoch;
        } else if let Some(table) = &reader.diff_table {
            table.update(cx, |table, cx| {
                table.set_labels(
                    DiffTableLabels {
                        accept: self.text(TextKey::Accept).into(),
                        reject: self.text(TextKey::Reject).into(),
                    },
                    cx,
                );
                table.set_columns(
                    [
                        DiffColumn::new("file", self.text(TextKey::File)).width_in_rems(20.),
                        DiffColumn::new("added", "+").fixed(true).width_in_rems(3.5),
                        DiffColumn::new("removed", "−")
                            .fixed(true)
                            .width_in_rems(3.5),
                    ],
                    window,
                    cx,
                );
            });
            if reader.diff_epoch != reader.diff_applied {
                table.update(cx, |table, cx| {
                    table.set_rows(diff_rows(files, &reader.decisions), window, cx);
                });
                reader.diff_applied = reader.diff_epoch;
            }
        }
        div()
            .h(px(260.))
            .w_full()
            .debug_selector(|| "reader-diff-table".into())
            .child(reader.diff_table.clone().unwrap())
            .into_any_element()
    }

    fn render_model_picker(
        &mut self,
        target: SettingId,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let models = self.model_picker_models();
        let selected = if target == SettingId::SubagentModel {
            self.snapshot.composer.subagent_model.clone()
        } else {
            self.snapshot.composer.model.clone()
        };
        let title = if target == SettingId::SubagentModel {
            self.text(TextKey::SubagentModel)
        } else {
            self.text(TextKey::Model)
        };
        let model_count = models.len();
        let model_start = self
            .model_picker_scroll
            .start(model_count, MODEL_PICKER_VISIBLE_ROWS);
        let visible_rows = model_count.min(MODEL_PICKER_VISIBLE_ROWS);
        let rows = models
            .iter()
            .enumerate()
            .skip(model_start)
            .take(MODEL_PICKER_VISIBLE_ROWS)
            .map(|(index, model)| {
                let value = model.to_string();
                let active = index == self.model_picker_cursor;
                let chosen = model.as_ref() == selected.as_ref();
                gpui_base::Button::new(SharedString::from(format!(
                    "model-choice-{target:?}-{value}"
                )))
                .role(Role::RadioButton)
                .tab_stop(true)
                .aria_label(value.clone())
                .aria_selected(chosen)
                .selected(chosen)
                .cursor_pointer()
                .w_full()
                .rounded_md()
                .px_2()
                // A fixed row height is what lets the keyboard keep its
                // cursor on screen without measuring: the visible band is
                // arithmetic.
                .h(px(MODEL_PICKER_ROW_HEIGHT))
                .py_0()
                .bg(surface::selection_fill(chosen, active, false, cx))
                .hover(|style| style.bg(surface::selection_hover_fill(chosen, false, cx)))
                .child(
                    h_flex()
                        .w_full()
                        .min_w_0()
                        .items_center()
                        .gap_2()
                        .child(
                            div()
                                .flex_none()
                                .size(px(14.))
                                .flex()
                                .items_center()
                                .justify_center()
                                .when(chosen, |slot| {
                                    slot.child(
                                        div().size(px(5.)).rounded_full().bg(cx.theme().primary),
                                    )
                                }),
                        )
                        .child(div().min_w_0().flex_1().truncate().child(value.clone())),
                )
                .on_click(cx.listener(move |this, _: &ClickEvent, window, cx| {
                    this.model_picker_cursor = index;
                    this.activate_model_picker(window, cx);
                }))
                .into_any_element()
            })
            .collect::<Vec<_>>();
        let list_height = MODEL_PICKER_ROW_HEIGHT * visible_rows as f32;
        let list_scroll = self.model_picker_scroll.clone();
        let weak_for_list = cx.weak_entity();
        v_flex()
            .id("model-picker-overlay")
            .role(Role::Dialog)
            .aria_label(title)
            .w(overlay_width(window, 460.))
            .max_h(px(520.))
            .p_4()
            .gap_2()
            .rounded_lg()
            .border_1()
            .border_color(cx.theme().border)
            .bg(cx.theme().popover)
            .shadow_lg()
            .child(
                h_flex()
                    .justify_between()
                    .child(div().text_size(px(18.)).font_semibold().child(title))
                    .child(
                        div()
                            .id("close-model-picker")
                            .role(Role::Button)
                            .focusable()
                            .tab_stop(true)
                            .focus_visible(|style| style.bg(gpui::rgba(0x007aff22)))
                            .aria_label(self.text(TextKey::Close))
                            .cursor_pointer()
                            .on_click(cx.listener(|this, _: &ClickEvent, window, cx| {
                                this.close_overlay();
                                this.restore_focus(window, cx);
                                cx.notify();
                            }))
                            .child(self.text(TextKey::Close)),
                    ),
            )
            .child(surface::quiet_search_input(&self.model_search, window, cx))
            .when(rows.is_empty(), |dialog| {
                dialog.child(
                    div()
                        .text_sm()
                        .text_color(cx.theme().muted_foreground)
                        .child(if self.model_picker_query.trim().is_empty() {
                            self.text(TextKey::NoModels)
                        } else {
                            self.text(TextKey::NoMatchingModels)
                        }),
                )
            })
            .child(
                div()
                    .id("model-picker-list")
                    .relative()
                    .w_full()
                    .h(px(list_height))
                    .child(
                        div()
                            .id("model-picker-scroll")
                            .size_full()
                            .overflow_hidden()
                            .on_scroll_wheel(move |event, _, cx| {
                                let delta: f32 = event.delta.pixel_delta(px(20.)).y.into();
                                if list_scroll.wheel(
                                    delta,
                                    model_count,
                                    MODEL_PICKER_VISIBLE_ROWS,
                                    MODEL_PICKER_ROW_HEIGHT,
                                ) {
                                    let weak = weak_for_list.clone();
                                    let _ = weak.update(cx, |_, cx| cx.notify());
                                }
                                cx.stop_propagation();
                            })
                            .child(v_flex().w_full().gap_0().children(rows)),
                    ),
            )
            .into_any_element()
    }

    fn render_subagent_overlay(
        &mut self,
        child_id: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let weak = cx.weak_entity();
        let transcript = self.snapshot.transcript.iter().find_map(|row| {
            let RowBody::ToolGroup(group) = &row.body else {
                return None;
            };
            group.items.iter().find_map(|item| {
                let ToolGroupItem::Tool(tool) = item else {
                    return None;
                };
                (tool.meta.subagent_id.as_deref() == Some(child_id.as_str()))
                    .then(|| tool.subagent.clone())
                    .flatten()
            })
        });
        let session_id = self.transcript_session_id();
        let yielded_plans = transcript
            .as_ref()
            .map(yielded_plans_of)
            .unwrap_or_default();
        if let Some(transcript) = transcript.as_ref() {
            self.sync_assistant_selections(transcript, &child_id, &session_id, window, cx);
        }
        let rows = transcript
            .as_ref()
            .map(|transcript| {
                transcript
                    .iter()
                    .map(|row| {
                        let selection = self
                            .transcript_cache
                            .selection(&child_id, &session_id, row.id)
                            .map(|entry| entry.selection.clone());
                        transcript_row_element(
                            row,
                            &self.snapshot,
                            weak.clone(),
                            selection,
                            RowViewState {
                                read_only: true,
                                gate_focus: None,
                                thinking_open: false,
                                plan_yields: yielded_plans.contains(&row.id),
                                copied: false,
                                feedback: None,
                                row_view: None,
                            },
                        )
                    })
                    .collect::<Vec<_>>()
            })
            .unwrap_or_default();
        let empty = transcript.is_none();
        let phase = run_phase_label(self.snapshot.runtime.current_phase, self.snapshot.language);
        v_flex()
            .id("subagent-overlay")
            .debug_selector(|| "subagent-overlay".into())
            .role(Role::Dialog)
            .aria_label(format!(
                "{} {child_id}",
                self.text(TextKey::SubagentTranscript)
            ))
            .h_full()
            .w(px(520.))
            .gap(px(0.))
            .border_l_1()
            .border_color(cx.theme().border)
            .bg(cx.theme().background)
            .shadow_lg()
            .child(
                v_flex()
                    .gap(px(8.))
                    .p(px(20.))
                    .border_b_1()
                    .border_color(cx.theme().border)
                    .child(
                        h_flex()
                            .justify_between()
                            .items_start()
                            .child(
                                v_flex()
                                    .gap(px(2.))
                                    .child(
                                        div()
                                            .text_size(px(10.))
                                            .font_family(theme::MONO_FONT_FAMILY)
                                            .text_color(cx.theme().muted_foreground)
                                            .child(match self.snapshot.language {
                                                tact_catalog::CatalogLocale::En => "SUBAGENT",
                                                tact_catalog::CatalogLocale::Zh => "子代理",
                                            }),
                                    )
                                    .child(
                                        div()
                                            .text_size(px(20.))
                                            .font_semibold()
                                            .child(child_id.clone()),
                                    )
                                    .child(
                                        div()
                                            .text_size(px(12.))
                                            .text_color(cx.theme().muted_foreground)
                                            .child(self.text(TextKey::SubagentTranscript)),
                                    ),
                            )
                            .child(
                                div()
                                    .id("close-subagent")
                                    .role(Role::Button)
                                    .focusable()
                                    .tab_stop(true)
                                    .focus_visible(|style| style.bg(gpui::rgba(0x007aff22)))
                                    .aria_label(self.text(TextKey::Close))
                                    .cursor_pointer()
                                    .text_size(px(12.))
                                    .text_color(cx.theme().muted_foreground)
                                    .child(self.text(TextKey::Close))
                                    .on_click(cx.listener(|this, _: &ClickEvent, window, cx| {
                                        this.close_overlay();
                                        this.restore_focus(window, cx);
                                        cx.notify();
                                    })),
                            ),
                    )
                    .child(
                        h_flex()
                            .gap(px(10.))
                            .items_center()
                            .child(
                                h_flex()
                                    .gap(px(5.))
                                    .items_center()
                                    .rounded_full()
                                    .bg(cx.theme().success.opacity(0.14))
                                    .px(px(7.))
                                    .py(px(2.))
                                    .child(div().size(px(5.)).rounded_full().bg(cx.theme().success))
                                    .child(
                                        div()
                                            .text_size(px(10.))
                                            .font_family(theme::MONO_FONT_FAMILY)
                                            .text_color(cx.theme().success)
                                            .child(phase),
                                    ),
                            )
                            .child(
                                div()
                                    .text_size(px(10.))
                                    .font_family(theme::MONO_FONT_FAMILY)
                                    .text_color(cx.theme().muted_foreground)
                                    .child(format!(
                                        "{} {}",
                                        self.snapshot.runtime.turns_taken,
                                        self.text(TextKey::TurnsUnit)
                                    )),
                            ),
                    ),
            )
            .child(if empty {
                v_flex()
                    .id("subagent-transcript")
                    .flex_1()
                    .min_h_0()
                    .items_center()
                    .justify_center()
                    .p(px(20.))
                    .child(
                        div()
                            .text_sm()
                            .text_color(cx.theme().muted_foreground)
                            .child(self.text(TextKey::NoLiveTranscript)),
                    )
                    .into_any_element()
            } else {
                v_flex()
                    .id("subagent-transcript")
                    .flex_1()
                    .min_h_0()
                    .gap_2()
                    .p(px(20.))
                    .overflow_y_scroll()
                    .children(rows)
                    .into_any_element()
            })
            .into_any_element()
    }

    fn render_settings_overlay(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let setting_rows = crate::ui::settings::rows("")
            .map(|setting| {
                let descriptor = tact_catalog::builtins()
                    .get(&CommandId::Setting(setting))
                    .expect("every setting has a catalog descriptor");
                let label = descriptor.label.get(self.snapshot.language);
                let description = descriptor.description.get(self.snapshot.language);
                div()
                    .id(SharedString::from(format!("setting-{}", setting.as_str())))
                    .debug_selector(move || format!("setting-row-{}", setting.as_str()))
                    .role(Role::Button)
                    .focusable()
                    .tab_stop(true)
                    .focus_visible(|style| style.bg(gpui::rgba(0x007aff22)))
                    .aria_label(label)
                    .cursor_pointer()
                    .rounded_md()
                    .px_2()
                    .py(px(6.))
                    .hover(|style| style.bg(cx.theme().muted))
                    .child(
                        h_flex()
                            .justify_between()
                            .child(
                                v_flex()
                                    .min_w_0()
                                    .flex_1()
                                    .gap_0p5()
                                    .child(div().text_sm().child(label))
                                    .child(
                                        div()
                                            .text_xs()
                                            .text_color(cx.theme().muted_foreground)
                                            .child(description),
                                    ),
                            )
                            .child(
                                h_flex()
                                    .flex_none()
                                    .items_center()
                                    .gap(px(8.))
                                    .child(
                                        div()
                                            .max_w(px(140.))
                                            .truncate()
                                            .text_xs()
                                            .font_semibold()
                                            .child(settings::display_value(
                                                setting,
                                                &self.snapshot,
                                            )),
                                    )
                                    .child(
                                        div()
                                            .text_size(px(10.))
                                            .text_color(cx.theme().muted_foreground)
                                            .child(settings::mode_label(
                                                setting,
                                                self.snapshot.language,
                                            )),
                                    ),
                            ),
                    )
                    .on_click(cx.listener(move |this, _: &ClickEvent, window, cx| {
                        this.remember_focus(window, cx);
                        if matches!(setting, SettingId::Model | SettingId::SubagentModel) {
                            this.open_model_picker(setting, cx);
                        } else {
                            this.open_setting_form(setting, window, cx);
                        }
                    }))
            })
            .collect::<Vec<_>>();

        v_flex()
            .id("settings-overlay")
            .role(Role::Dialog)
            .aria_label(self.text(TextKey::Settings))
            .w(overlay_width(window, 680.))
            .max_h(px(620.))
            .p_4()
            .gap_2()
            .rounded_lg()
            .border_1()
            .border_color(cx.theme().border)
            .bg(cx.theme().popover)
            .shadow_lg()
            .child(
                h_flex()
                    .justify_between()
                    .child(
                        div()
                            .text_size(px(20.))
                            .font_semibold()
                            .child(self.text(TextKey::Settings)),
                    )
                    .child(
                        div()
                            .id("close-settings")
                            .role(Role::Button)
                            .focusable()
                            .tab_stop(true)
                            .focus_visible(|style| style.bg(gpui::rgba(0x007aff22)))
                            .aria_label(self.text(TextKey::Close))
                            .cursor_pointer()
                            .on_click(cx.listener(|this, _: &ClickEvent, window, cx| {
                                this.close_overlay();
                                this.restore_focus(window, cx);
                                cx.notify();
                            }))
                            .child(self.text(TextKey::Close)),
                    ),
            )
            .child(
                div()
                    .text_xs()
                    .text_color(cx.theme().muted_foreground)
                    .child(self.text(TextKey::StartupSettingsHelp)),
            )
            .child(
                v_flex()
                    .id("settings-list")
                    .debug_selector(|| "settings-list".into())
                    .gap_1()
                    // Bound the list itself: a plain scroll column does not
                    // shrink inside a capped dialog, so without this the rows
                    // past the first screenful painted outside the frame.
                    .max_h((overlay_height(window, 620.) - px(150.)).max(px(160.)))
                    .overflow_y_scroll()
                    .children(setting_rows),
            )
            .into_any_element()
    }

    fn render_hooks_overlay(&mut self, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let (trusted, pending) = match &self.snapshot.surface {
            Some(SurfaceSnapshot::Hooks(snapshot)) => {
                (snapshot.trusted.clone(), snapshot.pending.clone())
            }
            _ => (Vec::new(), Vec::new()),
        };
        let sources = group_hook_sources(&trusted, &pending);
        let pending_sources = sources.iter().filter(|(_, _, trusted)| !trusted).count();
        let height = (210.0 + sources.len() as f32 * 66.0).clamp(360.0, 620.0);
        let rows = sources
            .iter()
            .map(|(source, items, trusted)| {
                let detail = items
                    .iter()
                    .map(|item| match &item.matcher {
                        Some(matcher) => format!("{} · {} {}", item.event, matcher, item.command),
                        None => format!("{} · {}", item.event, item.command),
                    })
                    .collect::<Vec<_>>()
                    .join(" · ");
                let source_for_click = source.clone();
                let trusted = *trusted;
                let source_id = SharedString::from(format!("hook-source-{source}"));
                let debug_source = source_id.clone();
                h_flex()
                    .id(source_id)
                    .debug_selector(move || debug_source.to_string())
                    .justify_between()
                    .items_center()
                    .gap(px(12.))
                    .p(px(10.))
                    .border_b_1()
                    .border_color(cx.theme().border)
                    .child(
                        h_flex()
                            .flex_1()
                            .min_w_0()
                            .gap(px(10.))
                            .items_center()
                            .child(
                                div()
                                    .flex_none()
                                    .size(px(28.))
                                    .rounded(px(7.))
                                    .bg(cx.theme().muted)
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .child(
                                        Icon::new(IconName::SquareTerminal)
                                            .size(px(14.))
                                            .text_color(cx.theme().muted_foreground),
                                    ),
                            )
                            .child(
                                v_flex()
                                    .min_w_0()
                                    .gap(px(2.))
                                    .child(
                                        div()
                                            .text_size(px(12.))
                                            .font_semibold()
                                            .truncate()
                                            .child(source.clone()),
                                    )
                                    .child(
                                        div()
                                            .text_size(px(11.))
                                            .text_color(cx.theme().muted_foreground)
                                            .truncate()
                                            .child(detail),
                                    ),
                            ),
                    )
                    .when(!trusted, |row| {
                        row.child(
                            gpui_base::Button::new(SharedString::from(format!(
                                "hook-action-{source}"
                            )))
                            .aria_label(self.text(TextKey::Trust))
                            .rounded(px(6.))
                            .border_1()
                            .border_color(cx.theme().border)
                            .px(px(10.))
                            .py(px(4.))
                            .text_size(px(11.))
                            .child(self.text(TextKey::Trust))
                            .on_click(cx.listener(
                                move |this, _: &ClickEvent, _, _| {
                                    this.dispatch(DesktopIntent::InvokeCommand {
                                        id: CommandId::Cli(tact_catalog::CliEntry::HooksTrust),
                                        args: CommandArguments {
                                            tokens: vec![
                                                "--source".into(),
                                                source_for_click.clone(),
                                            ],
                                        },
                                    });
                                    // The driver answers with a fresh surface; ask
                                    // for it explicitly so the sheet cannot go stale.
                                    this.dispatch(DesktopIntent::InvokeCommand {
                                        id: CommandId::BuiltinPath {
                                            root: BuiltinCommand::Hooks,
                                            path: vec!["hooks", "list"],
                                        },
                                        args: CommandArguments::default(),
                                    });
                                },
                            )),
                        )
                    })
            })
            .collect::<Vec<_>>();

        v_flex()
            .id("hooks-overlay")
            .debug_selector(|| "hooks-overlay".into())
            .role(Role::Dialog)
            .aria_label(self.text(TextKey::Hooks))
            .w(overlay_width(window, 780.))
            .h(px(height))
            .rounded(px(14.))
            .border_1()
            .border_color(cx.theme().border)
            .bg(cx.theme().popover)
            .shadow_lg()
            .overflow_hidden()
            .child(
                h_flex()
                    .justify_between()
                    .items_start()
                    .gap(px(16.))
                    .px(px(20.))
                    .pt(px(19.))
                    .pb(px(16.))
                    .border_b_1()
                    .border_color(cx.theme().border)
                    .child(
                        v_flex()
                    .gap(px(6.))
                    .child(
                        div()
                            .text_size(px(10.))
                            .font_family(theme::MONO_FONT_FAMILY)
                            .text_color(cx.theme().muted_foreground)
                            .child(self.text(TextKey::SlashCommand)),
                    )
                    .child(
                        div()
                            .font_family(theme::DISPLAY_FONT_FAMILY)
                            .text_size(px(26.))
                            .font_semibold()
                            .child(match self.snapshot.language {
                                tact_catalog::CatalogLocale::En => "Command hooks",
                                tact_catalog::CatalogLocale::Zh => "命令钩子",
                            }),
                    )
                    .child(
                        div()
                            .text_size(px(12.))
                            .text_color(cx.theme().muted_foreground)
                            .child(match self.snapshot.language {
                                tact_catalog::CatalogLocale::En => {
                                    "Review the exact hook sources Tact would execute. Nothing runs until its source is trusted."
                                }
                                tact_catalog::CatalogLocale::Zh => {
                                    "检查 Tact 会执行的钩子来源；未受信任前不会运行。"
                                }
                            }),
                    ),
                    )
                    .child(
                        div()
                            .id("close-hooks")
                            .role(Role::Button)
                            .focusable()
                            .tab_stop(true)
                            .focus_visible(|style| style.bg(gpui::rgba(0x007aff22)))
                            .aria_label(self.text(TextKey::Close))
                            .cursor_pointer()
                            .text_size(px(14.))
                            .text_color(cx.theme().muted_foreground)
                            .child("×")
                            .on_click(cx.listener(|this, _: &ClickEvent, window, cx| {
                                this.close_overlay();
                                this.restore_focus(window, cx);
                                cx.notify();
                            })),
                    ),
            )
            .child(
                h_flex()
                    .justify_between()
                    .px(px(20.))
                    .pt(px(14.))
                    .pb(px(6.))
                    .child(
                        div()
                            .text_size(px(10.))
                            .font_family(theme::MONO_FONT_FAMILY)
                            .text_color(cx.theme().muted_foreground)
                            .child(self.text(TextKey::HookSources)),
                    )
                    .child(
                        div()
                            .text_size(px(10.))
                            .font_family(theme::MONO_FONT_FAMILY)
                            .text_color(cx.theme().muted_foreground)
                            .child(format!(
                                "{pending_sources} {}",
                                self.text(TextKey::NeedsReview)
                            )),
                    ),
            )
            .child(
                div()
                    .mx(px(20.))
                    .flex_none()
                    // The cap sits on this wrapper, not on the scroll
                    // content, so a long hook list can scroll instead of
                    // being clamped to its first screenful.
                    .max_h(px(320.))
                    .rounded(px(10.))
                    .border_1()
                    .border_color(cx.theme().border)
                    .child(
                        div()
                            .w_full()
                            .overflow_y_scrollbar()
                            .when(rows.is_empty(), |list| {
                                list.child(
                                    div()
                                        .p(px(16.))
                                        .text_size(px(12.))
                                        .text_color(cx.theme().muted_foreground)
                                        .child(match self.snapshot.language {
                                            tact_catalog::CatalogLocale::En => {
                                                "No hooks configured."
                                            }
                                            tact_catalog::CatalogLocale::Zh => "未配置钩子。",
                                        }),
                                )
                            })
                            .children(rows),
                    ),
            )
            .child(div().flex_1())
            .child(
                h_flex()
                    .justify_between()
                    .items_center()
                    .px(px(20.))
                    .py(px(14.))
                    .border_t_1()
                    .border_color(cx.theme().border)
                    .child(
                        div()
                            .text_size(px(11.))
                            .text_color(cx.theme().muted_foreground)
                            .child(match self.snapshot.language {
                                tact_catalog::CatalogLocale::En => format!(
                                    "{pending_sources} sources need review"
                                ),
                                tact_catalog::CatalogLocale::Zh => {
                                    format!("{pending_sources} 个来源待审阅")
                                }
                            }),
                    )
                    .child(
                        h_flex()
                            .gap(px(8.))
                            .child(
                                gpui_base::Button::new("hooks-forget-all")
                                    .aria_label(self.text(TextKey::ForgetAll))
                                    .rounded(px(6.))
                                    .border_1()
                                    .border_color(cx.theme().border)
                                    .px(px(12.))
                                    .py(px(6.))
                                    .text_size(px(12.))
                                    .child(self.text(TextKey::ForgetAll))
                                    .on_click(cx.listener(|this, _: &ClickEvent, _, _| {
                                        this.dispatch(DesktopIntent::InvokeCommand {
                                            id: CommandId::Cli(
                                                tact_catalog::CliEntry::HooksForget,
                                            ),
                                            args: CommandArguments {
                                                tokens: vec!["--all".into()],
                                            },
                                        });
                                        this.refresh_hooks_surface();
                                    })),
                            )
                            .child(
                                gpui_base::Button::new("hooks-trust-all")
                                    .aria_label(self.text(TextKey::TrustAll))
                                    .rounded(px(6.))
                                    .bg(cx.theme().primary)
                                    .text_color(cx.theme().primary_foreground)
                                    .px(px(12.))
                                    .py(px(6.))
                                    .text_size(px(12.))
                                    .child(self.text(TextKey::TrustAll))
                                    .on_click(cx.listener(|this, _: &ClickEvent, _, _| {
                                        this.dispatch(DesktopIntent::InvokeCommand {
                                            id: CommandId::Cli(
                                                tact_catalog::CliEntry::HooksTrust,
                                            ),
                                            args: CommandArguments {
                                                tokens: vec!["--all".into()],
                                            },
                                        });
                                        this.refresh_hooks_surface();
                                    })),
                            ),
                    ),
            )
            .into_any_element()
    }

    fn render_extensions_overlay(
        &mut self,
        tab: ExtensionsTab,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let manage = self.extension_manage;
        let enabled_count = extensions::enabled_count(
            tab,
            self.snapshot.surface.as_ref(),
            &self.snapshot.extensions.snapshot,
        );
        let has_table_rows = if manage {
            self.sync_extensions_table(tab, window, cx)
        } else {
            true
        };
        let query = self.extension_query.trim();
        // Hooks has its own sheet and is not a tab in the design's
        // Extensions popover/manager.
        let tabs = extensions::TABS
            .into_iter()
            .map(|candidate| {
                (
                    candidate,
                    extensions::tab_label(candidate, self.snapshot.language),
                )
            })
            .map(|(candidate, label)| {
                div()
                    .id(SharedString::from(format!("extensions-tab-{label}")))
                    .role(Role::Tab)
                    .focusable()
                    .tab_stop(true)
                    .focus_visible(|style| style.bg(gpui::rgba(0x007aff22)))
                    .aria_label(label)
                    .aria_selected(candidate == tab)
                    .cursor_pointer()
                    .rounded(px(0.))
                    .px(px(10.))
                    .pt(px(8.))
                    .pb(px(7.))
                    .text_size(px(12.))
                    .when(candidate == tab, |button| {
                        button
                            .text_color(cx.theme().foreground)
                            .border_b_2()
                            .border_color(cx.theme().primary)
                    })
                    .when(candidate != tab, |button| {
                        button.text_color(cx.theme().muted_foreground)
                    })
                    .child(label)
                    .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                        if let Some(Overlay::Extensions(current)) = &mut this.overlay {
                            *current = candidate;
                        } else {
                            this.open_overlay(Overlay::Extensions(candidate));
                        }
                        let id = match candidate {
                            ExtensionsTab::Mcp => CommandId::Builtin(BuiltinCommand::Mcp),
                            ExtensionsTab::Skills => CommandId::Builtin(BuiltinCommand::Skill),
                            ExtensionsTab::Plugins => CommandId::Builtin(BuiltinCommand::Plugin),
                            ExtensionsTab::Hooks => CommandId::Builtin(BuiltinCommand::Hooks),
                        };
                        this.dispatch(DesktopIntent::InvokeCommand {
                            id,
                            args: CommandArguments::default(),
                        });
                        cx.notify();
                    }))
            })
            .collect::<Vec<_>>();

        let mut rows = Vec::new();
        match tab {
            ExtensionsTab::Mcp => {
                if let Some(surface) = &self.snapshot.surface {
                    match surface {
                        SurfaceSnapshot::McpServers(servers) => {
                            for server in ranked_mcp_servers(query, servers) {
                                let name = server.name.clone();
                                let auth_name = name.clone();
                                let remove_name = name.clone();
                                let logout_name = name.clone();
                                rows.push(
                                    h_flex()
                                        .justify_between()
                                        .rounded_md()
                                        .border_1()
                                        .border_color(cx.theme().border)
                                        .p_2()
                                        .child(div().text_sm().child(name.clone()))
                                        .child(div().text_xs().child(format!(
                                            "{} · {}",
                                            mcp_status_label(
                                                &server.status,
                                                self.snapshot.language
                                            ),
                                            server.transport
                                        )))
                                        .child(
                                            h_flex()
                                                .gap_1()
                                                .when(
                                                    matches!(
                                                        server.status,
                                                        tact_desktop_core::McpServerStatusSnapshot::NeedsAuthorization
                                                    ),
                                                    |actions| {
                                                        actions.child(
                                                            extension_action(
                                                                format!("mcp-auth-{name}"),
                                                                self.text(TextKey::Authorize),
                                                                DesktopIntent::InvokeCommand {
                                                                    id: CommandId::BuiltinPath {
                                                                        root: BuiltinCommand::Mcp,
                                                                        path: vec!["mcp", "auth"],
                                                                    },
                                                                    args: CommandArguments {
                                                                        tokens: vec![auth_name.clone()],
                                                                    },
                                                                },
                                                                cx,
                                                            ),
                                                        )
                                                    },
                                                )
                                                .child(extension_action(
                                                    format!("mcp-remove-{name}"),
                                                    self.text(TextKey::Remove),
                                                    DesktopIntent::InvokeCommand {
                                                        id: CommandId::Cli(
                                                            tact_catalog::CliEntry::McpRemove,
                                                        ),
                                                        args: CommandArguments {
                                                            tokens: vec![remove_name.clone()],
                                                        },
                                                    },
                                                    cx,
                                                ))
                                                .child(extension_action(
                                                    format!("mcp-remove-user-{name}"),
                                                    self.text(TextKey::RemoveUser),
                                                    DesktopIntent::InvokeCommand {
                                                        id: CommandId::Cli(
                                                            tact_catalog::CliEntry::McpRemove,
                                                        ),
                                                        args: CommandArguments {
                                                            tokens: vec![
                                                                remove_name,
                                                                "--user".into(),
                                                            ],
                                                        },
                                                    },
                                                    cx,
                                                ))
                                                .child(extension_action(
                                                    format!("mcp-logout-{name}"),
                                                    self.text(TextKey::Logout),
                                                    DesktopIntent::InvokeCommand {
                                                        id: CommandId::Cli(
                                                            tact_catalog::CliEntry::McpLogout,
                                                        ),
                                                        args: CommandArguments {
                                                            tokens: vec![logout_name],
                                                        },
                                                    },
                                                    cx,
                                                )),
                                        )
                                        .into_any_element(),
                                );
                            }
                        }
                        SurfaceSnapshot::McpPrompts(prompts) => {
                            for prompt in ranked_mcp_prompts(query, prompts) {
                                if let Some(error) = &prompt.error {
                                    rows.push(
                                        div()
                                            .id(SharedString::from(format!(
                                                "mcp-prompt-error-{}-{}",
                                                prompt.server, prompt.name
                                            )))
                                            .aria_label(error.to_string())
                                            .rounded_md()
                                            .border_1()
                                            .border_color(cx.theme().danger)
                                            .p_2()
                                            .text_xs()
                                            .child(format!("{}: {error}", prompt.server))
                                            .into_any_element(),
                                    );
                                    continue;
                                }
                                rows.push(
                                    v_flex()
                                        .gap_0p5()
                                        .rounded_md()
                                        .border_1()
                                        .border_color(cx.theme().border)
                                        .p_2()
                                        .child(
                                            div().text_sm().child(format!(
                                                "{}/{}",
                                                prompt.server, prompt.name
                                            )),
                                        )
                                        .child(
                                            div()
                                                .text_xs()
                                                .text_color(cx.theme().muted_foreground)
                                                .child(
                                                    prompt.description.clone().unwrap_or_default(),
                                                ),
                                        )
                                        .when(!prompt.arguments.is_empty(), |row| {
                                            row.child(
                                                div()
                                                    .text_xs()
                                                    .text_color(cx.theme().muted_foreground)
                                                    .child(format!(
                                                        "{}: {}",
                                                        match self.snapshot.language {
                                                            tact_catalog::CatalogLocale::En => {
                                                                "Arguments"
                                                            }
                                                            tact_catalog::CatalogLocale::Zh => {
                                                                "参数"
                                                            }
                                                        },
                                                        prompt
                                                            .arguments
                                                            .iter()
                                                            .map(|argument| {
                                                                if argument.required {
                                                                    format!("{}*", argument.name)
                                                                } else {
                                                                    argument.name.clone()
                                                                }
                                                            })
                                                            .collect::<Vec<_>>()
                                                            .join(", ")
                                                    )),
                                            )
                                        })
                                        .child(if prompt.arguments.is_empty() {
                                            extension_action(
                                                format!(
                                                    "run-mcp-prompt-{}/{}",
                                                    prompt.server, prompt.name
                                                ),
                                                self.text(TextKey::Run),
                                                DesktopIntent::InvokeCommand {
                                                    id: CommandId::BuiltinPath {
                                                        root: BuiltinCommand::Mcp,
                                                        path: vec!["mcp", "prompt"],
                                                    },
                                                    args: CommandArguments {
                                                        tokens: vec![
                                                            prompt.server.clone(),
                                                            prompt.name.clone(),
                                                        ],
                                                    },
                                                },
                                                cx,
                                            )
                                            .into_any_element()
                                        } else {
                                            form_action_button(
                                                format!(
                                                    "run-mcp-prompt-{}/{}",
                                                    prompt.server, prompt.name
                                                ),
                                                self.text(TextKey::Run),
                                                FormAction::McpPrompt {
                                                    server: prompt.server.clone(),
                                                    name: prompt.name.clone(),
                                                },
                                                cx,
                                            )
                                            .into_any_element()
                                        })
                                        .into_any_element(),
                                );
                            }
                        }
                        _ => {}
                    }
                }
                let mcp_empty = !matches!(
                    &self.snapshot.surface,
                    Some(SurfaceSnapshot::McpServers(servers)) if !servers.is_empty()
                );
                if mcp_empty {
                    rows.push(
                        div()
                            .id("extensions-empty-mcp")
                            .role(Role::Status)
                            .py_3()
                            .text_sm()
                            .text_color(cx.theme().muted_foreground)
                            .child(match self.snapshot.language {
                                tact_catalog::CatalogLocale::En => "No MCP servers yet",
                                tact_catalog::CatalogLocale::Zh => "还没有 MCP 服务器",
                            })
                            .into_any_element(),
                    );
                }
                rows.push(
                    h_flex()
                        .gap_2()
                        .child(
                            div()
                                .id("refresh-mcp")
                                .role(Role::Button)
                                .focusable()
                                .tab_stop(true)
                                .focus_visible(|style| style.bg(gpui::rgba(0x007aff22)))
                                .aria_label(self.text(TextKey::RefreshMcp))
                                .cursor_pointer()
                                .text_xs()
                                .text_color(cx.theme().link)
                                .child(self.text(TextKey::RefreshMcp))
                                .on_click(cx.listener(|this, _: &ClickEvent, _, _| {
                                    this.dispatch(DesktopIntent::InvokeCommand {
                                        id: CommandId::BuiltinPath {
                                            root: BuiltinCommand::Mcp,
                                            path: vec!["mcp", "list"],
                                        },
                                        args: CommandArguments::default(),
                                    });
                                })),
                        )
                        .into_any_element(),
                );
            }
            ExtensionsTab::Skills => {
                for skill in self.visible_skills() {
                    let name = skill.name.clone();
                    let enabled = skill.enabled;
                    let row_selector = format!("skill-row-{name}");
                    let row_name = name.clone();
                    let row_key_name = name.clone();
                    let toggle_name = name.clone();
                    let toggle_key_name = name.clone();
                    let toggle_selector = format!("skill-toggle-{name}");
                    rows.push(
                        h_flex()
                            .id(SharedString::from(row_selector.clone()))
                            .debug_selector(move || row_selector.clone())
                            .role(Role::ListItem)
                            .aria_label(name.clone())
                            .focusable()
                            .tab_stop(true)
                            .focus_visible(|style| style.bg(gpui::rgba(0x007aff22)))
                            .cursor_pointer()
                            .hover(|style| style.bg(cx.theme().muted))
                            .justify_between()
                            .w_full()
                            .rounded_md()
                            .border_1()
                            .border_color(cx.theme().border)
                            .p_2()
                            .on_click(cx.listener(move |this, _: &ClickEvent, window, cx| {
                                this.insert_skill(&row_name, window, cx);
                                cx.stop_propagation();
                            }))
                            .on_key_down(cx.listener(
                                move |this, event: &KeyDownEvent, window, cx| {
                                    if event.keystroke.key.as_str() != "enter" {
                                        return;
                                    }
                                    this.insert_skill(&row_key_name, window, cx);
                                    cx.stop_propagation();
                                },
                            ))
                            .child(
                                v_flex()
                                    .flex_1()
                                    .min_w_0()
                                    .gap_0p5()
                                    .child(div().truncate().text_sm().child(skill.name.clone()))
                                    .child(
                                        div()
                                            .truncate()
                                            .text_xs()
                                            .text_color(cx.theme().muted_foreground)
                                            .child(skill.description.clone()),
                                    ),
                            )
                            .child(
                                div()
                                    .id(SharedString::from(toggle_selector.clone()))
                                    .debug_selector(move || toggle_selector.clone())
                                    .role(Role::Switch)
                                    .aria_toggled(enabled.into())
                                    .focusable()
                                    .tab_stop(true)
                                    .focus_visible(|style| style.bg(gpui::rgba(0x007aff22)))
                                    .flex_none()
                                    .pl_2()
                                    .aria_label(if enabled {
                                        self.text(TextKey::DisableSkill)
                                    } else {
                                        self.text(TextKey::EnableSkill)
                                    })
                                    .cursor_pointer()
                                    .text_xs()
                                    .child(if enabled {
                                        self.text(TextKey::Disable)
                                    } else {
                                        self.text(TextKey::Enable)
                                    })
                                    .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                                        this.toggle_skill(&toggle_name);
                                        cx.stop_propagation();
                                    }))
                                    .on_key_down(cx.listener(
                                        move |this, event: &KeyDownEvent, _, cx| {
                                            if matches!(
                                                event.keystroke.key.as_str(),
                                                "enter" | "space"
                                            ) {
                                                this.toggle_skill(&toggle_key_name);
                                                cx.stop_propagation();
                                            }
                                        },
                                    )),
                            )
                            .into_any_element(),
                    );
                }
            }
            ExtensionsTab::Plugins => {
                for plugin in ranked_plugins(query, &self.snapshot.extensions.snapshot.plugins) {
                    rows.push(
                        h_flex()
                            .justify_between()
                            .rounded_md()
                            .border_1()
                            .border_color(cx.theme().border)
                            .p_2()
                            .child(
                                v_flex()
                                    .gap_0p5()
                                    .child(div().text_sm().child(plugin.name.clone()))
                                    .child(
                                        div()
                                            .text_xs()
                                            .text_color(cx.theme().muted_foreground)
                                            .child(format!(
                                                "{} · {}",
                                                plugin.marketplace,
                                                plugin.version.as_deref().unwrap_or(
                                                    match self.snapshot.language {
                                                        tact_catalog::CatalogLocale::En => "local",
                                                        tact_catalog::CatalogLocale::Zh => "本地",
                                                    }
                                                )
                                            )),
                                    ),
                            )
                            .child(
                                h_flex()
                                    .gap_2()
                                    .child(extension_action(
                                        format!("plugin-update-{}", plugin.name),
                                        self.text(TextKey::Update),
                                        DesktopIntent::InvokeCommand {
                                            id: CommandId::BuiltinPath {
                                                root: BuiltinCommand::Plugin,
                                                path: vec!["plugin", "update"],
                                            },
                                            args: CommandArguments {
                                                tokens: vec![plugin.name.clone()],
                                            },
                                        },
                                        cx,
                                    ))
                                    .child(extension_action(
                                        format!("plugin-uninstall-{}", plugin.name),
                                        self.text(TextKey::Uninstall),
                                        DesktopIntent::InvokeCommand {
                                            id: CommandId::BuiltinPath {
                                                root: BuiltinCommand::Plugin,
                                                path: vec!["plugin", "uninstall"],
                                            },
                                            args: CommandArguments {
                                                tokens: vec![plugin.name.clone()],
                                            },
                                        },
                                        cx,
                                    )),
                            )
                            .into_any_element(),
                    );
                }
                rows.push(
                    extension_action(
                        "plugin-reload".into(),
                        self.text(TextKey::ReloadPlugins),
                        DesktopIntent::InvokeCommand {
                            id: CommandId::BuiltinPath {
                                root: BuiltinCommand::Plugin,
                                path: vec!["plugin", "reload"],
                            },
                            args: CommandArguments::default(),
                        },
                        cx,
                    )
                    .into_any_element(),
                );
                rows.push(
                    form_action_button(
                        "plugin-install".into(),
                        match self.snapshot.language {
                            tact_catalog::CatalogLocale::En => "Install plugin",
                            tact_catalog::CatalogLocale::Zh => "安装插件",
                        },
                        FormAction::Command(CommandId::Cli(tact_catalog::CliEntry::PluginInstall)),
                        cx,
                    )
                    .into_any_element(),
                );
                rows.push(
                    form_action_button(
                        "marketplace-add".into(),
                        match self.snapshot.language {
                            tact_catalog::CatalogLocale::En => "Add marketplace",
                            tact_catalog::CatalogLocale::Zh => "添加市场",
                        },
                        FormAction::Command(CommandId::Cli(tact_catalog::CliEntry::MarketplaceAdd)),
                        cx,
                    )
                    .into_any_element(),
                );
                for marketplace in
                    ranked_marketplaces(query, &self.snapshot.extensions.snapshot.marketplaces)
                {
                    let name = marketplace.name.clone();
                    rows.push(
                        h_flex()
                            .justify_between()
                            .rounded_md()
                            .border_1()
                            .border_color(cx.theme().border)
                            .p_2()
                            .text_xs()
                            .child(format!(
                                "{} · {} · {}",
                                self.text(TextKey::Marketplace),
                                marketplace.name,
                                marketplace.source
                            ))
                            .child(
                                h_flex()
                                    .gap_1()
                                    .child(extension_action(
                                        format!("marketplace-update-{}", name),
                                        self.text(TextKey::Update),
                                        DesktopIntent::InvokeCommand {
                                            id: CommandId::BuiltinPath {
                                                root: BuiltinCommand::Plugin,
                                                path: vec!["plugin", "marketplace", "update"],
                                            },
                                            args: CommandArguments {
                                                tokens: vec![name.clone()],
                                            },
                                        },
                                        cx,
                                    ))
                                    .child(extension_action(
                                        format!("marketplace-remove-{}", name),
                                        self.text(TextKey::Remove),
                                        DesktopIntent::InvokeCommand {
                                            id: CommandId::BuiltinPath {
                                                root: BuiltinCommand::Plugin,
                                                path: vec!["plugin", "marketplace", "remove"],
                                            },
                                            args: CommandArguments {
                                                tokens: vec![name.clone()],
                                            },
                                        },
                                        cx,
                                    )),
                            )
                            .into_any_element(),
                    );
                }
            }
            ExtensionsTab::Hooks => {
                if let Some(SurfaceSnapshot::Hooks(hooks)) = &self.snapshot.surface {
                    for (hook, pending) in ranked_hooks(query, hooks) {
                        let source = hook.source.clone();
                        let mut row = v_flex()
                            .gap_0p5()
                            .rounded_md()
                            .border_1()
                            .border_color(cx.theme().border)
                            .p_2()
                            .child(div().text_sm().child(hook.source.clone()))
                            .child(
                                div()
                                    .text_xs()
                                    .text_color(cx.theme().muted_foreground)
                                    .child(format!("{} · {}", hook.event, hook.command)),
                            );
                        if pending {
                            row = row.child(extension_action(
                                format!("hook-trust-{source}"),
                                self.text(TextKey::Authorize),
                                DesktopIntent::InvokeCommand {
                                    id: CommandId::BuiltinPath {
                                        root: BuiltinCommand::Hooks,
                                        path: vec!["hooks", "trust", "--source"],
                                    },
                                    args: CommandArguments {
                                        tokens: vec![source],
                                    },
                                },
                                cx,
                            ));
                        }
                        rows.push(row.into_any_element());
                    }
                }
                rows.push(
                    h_flex()
                        .gap_2()
                        .child(extension_action(
                            "hooks-list".into(),
                            self.text(TextKey::ListHooks),
                            DesktopIntent::InvokeCommand {
                                id: CommandId::BuiltinPath {
                                    root: BuiltinCommand::Hooks,
                                    path: vec!["hooks", "list"],
                                },
                                args: CommandArguments::default(),
                            },
                            cx,
                        ))
                        .child(extension_action(
                            "hooks-trust-all".into(),
                            self.text(TextKey::TrustAll),
                            DesktopIntent::InvokeCommand {
                                id: CommandId::BuiltinPath {
                                    root: BuiltinCommand::Hooks,
                                    path: vec!["hooks", "trust", "--all"],
                                },
                                args: CommandArguments::default(),
                            },
                            cx,
                        ))
                        .child(extension_action(
                            "hooks-forget-all".into(),
                            self.text(TextKey::ForgetAll),
                            DesktopIntent::InvokeCommand {
                                id: CommandId::BuiltinPath {
                                    root: BuiltinCommand::Hooks,
                                    path: vec!["hooks", "forget", "--all"],
                                },
                                args: CommandArguments::default(),
                            },
                            cx,
                        ))
                        .into_any_element(),
                );
            }
        }

        let visible_rows = if manage {
            self.extensions_table.read(cx).row_count()
        } else {
            0
        };
        let manager_height = (210.0 + visible_rows as f32 * 40.0).clamp(360.0, 620.0);
        v_flex()
            .id("extensions-overlay")
            .debug_selector(|| "extensions-overlay".into())
            .role(Role::Dialog)
            .aria_label(self.text(TextKey::Extensions))
            .w(overlay_width(window, if manage { 780. } else { 520. }))
            .when(manage, |dialog| dialog.h(px(manager_height)))
            .when(!manage, |dialog| dialog.max_h(px(560.)))
            .p(if manage { px(20.) } else { px(15.) })
            .gap(if manage { px(14.) } else { px(10.) })
            .rounded(if manage { px(14.) } else { px(13.) })
            .border_1()
            .border_color(cx.theme().border)
            .bg(cx.theme().popover)
            .shadow_lg()
            .child(
                h_flex()
                    .justify_between()
                    .items_center()
                    .child(
                        v_flex()
                            .gap(px(4.))
                            .child(
                                div()
                                    .text_size(px(10.))
                                    .font_family(theme::MONO_FONT_FAMILY)
                                    .text_color(cx.theme().muted_foreground)
                                    .child(extensions::kicker(manage, self.snapshot.language)),
                            )
                            .child(
                                div()
                                    .font_family(theme::DISPLAY_FONT_FAMILY)
                                    .when(manage, |title| title.text_size(px(26.)))
                                    .when(!manage, |title| title.text_size(px(22.)))
                                    .font_semibold()
                                    .child(self.text(extensions::title(manage, tab))),
                            ),
                    )
                    .child(
                        div()
                            .id("close-extensions")
                            .role(Role::Button)
                            .focusable()
                            .tab_stop(true)
                            .focus_visible(|style| style.bg(gpui::rgba(0x007aff22)))
                            .aria_label(self.text(TextKey::Close))
                            .cursor_pointer()
                            .rounded(px(6.))
                            .p(px(4.))
                            .hover(|style| style.bg(cx.theme().muted))
                            .child(
                                Icon::new(IconName::Close)
                                    .size(px(16.))
                                    .text_color(cx.theme().muted_foreground),
                            )
                            .on_click(cx.listener(|this, _: &ClickEvent, window, cx| {
                                this.close_overlay();
                                this.restore_focus(window, cx);
                                cx.notify();
                            })),
                    ),
            )
            .child(
                h_flex()
                    .gap_1()
                    .when(manage, |row| {
                        row.w_full().border_b_1().border_color(cx.theme().border)
                    })
                    .children(tabs),
            )
            .child(
                h_flex()
                    .w_full()
                    .items_center()
                    .gap(px(10.))
                    .when(self.extension_manage, |row| {
                        row.child(div().w(px(360.)).child(surface::quiet_search_input(
                            &self.extension_search,
                            window,
                            cx,
                        )))
                        .child(div().flex_1())
                    })
                    .when(!self.extension_manage, |row| {
                        row.child(div().flex_1().child(surface::quiet_search_input(
                            &self.extension_search,
                            window,
                            cx,
                        )))
                    }),
            )
            .child(if self.extension_manage {
                if has_table_rows {
                    div()
                        .id("extensions-table-host")
                        .min_h(px(240.))
                        .flex_1()
                        .child(self.extensions_table.clone())
                        .into_any_element()
                } else {
                    div()
                        .id("extensions-empty")
                        .debug_selector(|| "extensions-empty".into())
                        .role(Role::Status)
                        .min_h(px(120.))
                        .items_center()
                        .justify_center()
                        .text_sm()
                        .text_color(cx.theme().muted_foreground)
                        .child(extensions::empty_label(tab, true, self.snapshot.language))
                        .into_any_element()
                }
            } else if rows.is_empty() {
                div()
                    .id("extensions-empty")
                    .debug_selector(|| "extensions-empty".into())
                    .role(Role::Status)
                    .min_h(px(96.))
                    .flex()
                    .items_center()
                    .justify_center()
                    .text_sm()
                    .text_color(cx.theme().muted_foreground)
                    .child(extensions::empty_label(tab, false, self.snapshot.language))
                    .into_any_element()
            } else {
                v_flex()
                    .id("extensions-list")
                    .gap_1()
                    // The dialog is only capped (`max_h`), so the list needs
                    // its own bound or the rows spill past the frame instead
                    // of scrolling.
                    .max_h((overlay_height(window, 560.) - px(230.)).max(px(180.)))
                    .overflow_y_scroll()
                    .children(rows)
                    .into_any_element()
            })
            .child(
                h_flex()
                    .w_full()
                    .justify_between()
                    .items_center()
                    .pt(px(8.))
                    .border_t_1()
                    .border_color(cx.theme().border)
                    .child(
                        div()
                            .text_size(px(10.))
                            .font_family(theme::MONO_FONT_FAMILY)
                            .text_color(cx.theme().muted_foreground)
                            .child(extensions::footer_hint(
                                tab,
                                manage,
                                self.snapshot.language,
                                enabled_count,
                            )),
                    )
                    .when(manage, |row| {
                        row.child(
                            gpui_base::Button::new("extensions-done")
                                .rounded(px(6.))
                                .bg(cx.theme().primary)
                                .text_color(cx.theme().primary_foreground)
                                .px(px(12.))
                                .py(px(5.))
                                .text_size(px(12.))
                                .child(self.text(TextKey::Done))
                                .on_click(cx.listener(|this, _: &ClickEvent, window, cx| {
                                    this.close_overlay();
                                    this.restore_focus(window, cx);
                                    cx.notify();
                                })),
                        )
                    })
                    .when(!manage, |row| {
                        row.child(
                            div()
                                .id("manage-extensions-footer")
                                .role(Role::Button)
                                .focusable()
                                .tab_stop(true)
                                .focus_visible(|style| style.bg(gpui::rgba(0x007aff22)))
                                .aria_label(self.text(TextKey::ManageExtensions))
                                .cursor_pointer()
                                .text_size(px(11.))
                                .text_color(cx.theme().link)
                                .child(self.text(TextKey::Manage))
                                .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                                    let mut view = this.snapshot.extensions.clone();
                                    view.query = this.extension_query.clone();
                                    let dialog = crate::ui::extensions::manage(&view);
                                    this.extension_query = dialog.query;
                                    this.extension_manage = true;
                                    cx.notify();
                                })),
                        )
                    }),
            )
            .into_any_element()
    }

    fn render_session_manager_overlay(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let rename_label = self.text(TextKey::Rename);
        let archive_label = self.text(TextKey::Archive);
        let restore_label = self.text(TextKey::Restore);
        // While the controller is moving between hosts, another switch has
        // nothing to act on: it would tear down a host that is still being
        // built. The rows keep their position but stop accepting the click, so
        // a burst of clicks cannot queue a burst of starts. Teardown is
        // excluded on purpose — closing is retryable, and a click during it is
        // how a close that is taking too long is retried.
        //
        // `Starting` is excluded for the same reason as in the controller: it
        // spans `bootstrap_session`, which connects every MCP server (60s init
        // plus 30s tool list each) before the first `HostEvent::Ready`. During
        // that window the transcript is empty, so a click that switched away
        // is the only useful thing the list can offer.
        let switching = matches!(
            self.snapshot.session.phase,
            SessionPhase::Opening | SessionPhase::Switching
        );
        let manager_view = crate::ui::session_manager::SessionManagerView {
            project_filter: self
                .session_project_filter
                .as_ref()
                .map(|project| project.0.clone()),
            filter: self.snapshot.sessions.filter,
            query: self.snapshot.sessions.query.clone(),
        };
        let filtered = crate::ui::session_manager::filter_sessions(
            &self.snapshot.sessions.items,
            &manager_view,
        );
        let visible_count = filtered.len();
        let query_active = !self.snapshot.sessions.query.trim().is_empty();
        let session_rows = session_manager::session_rows(
            session_manager::ManagerListView {
                projects: &self.snapshot.projects,
                current_project: &self.snapshot.project,
                current_session: self.snapshot.session.id.as_ref(),
                collapsed: &self.collapsed_session_projects,
                query_active,
                switching,
                locale: self.snapshot.language,
                now: chrono::Utc::now(),
            },
            &filtered,
        );
        let rows = session_rows
            .into_iter()
            .map(|row| match row {
                session_manager::ManagerRow::Group {
                    project_id,
                    name,
                    initials,
                    count,
                    collapsed,
                } => {
                    let group_label =
                        session_manager::group_label(self.snapshot.language, &name, count);
                    let toggle_project = project_id.clone();
                    let toggle_key_project = toggle_project.clone();
                    h_flex()
                        .id(SharedString::from(format!(
                            "manager-project-group-{}",
                            project_id.0
                        )))
                        .debug_selector({
                            let id = project_id.0.clone();
                            move || format!("manager-project-group-{id}")
                        })
                        .role(Role::Button)
                        .aria_label(group_label)
                        .aria_expanded(!collapsed)
                        .focusable()
                        .tab_stop(true)
                        .w_full()
                        .items_center()
                        .gap(px(7.))
                        .rounded(px(6.))
                        .px(px(12.))
                        .pt(px(12.))
                        .pb(px(4.))
                        .cursor_pointer()
                        .hover(|style| style.bg(cx.theme().muted))
                        .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                            this.toggle_session_project(toggle_project.clone());
                            cx.notify();
                        }))
                        .on_key_down(cx.listener(move |this, event: &KeyDownEvent, _, cx| {
                            if event.keystroke.key == "enter" || event.keystroke.key == "space" {
                                this.toggle_session_project(toggle_key_project.clone());
                                cx.stop_propagation();
                                cx.notify();
                            }
                        }))
                        .child(
                            div()
                                .debug_selector({
                                    let id = project_id.0.clone();
                                    move || format!("manager-project-group-chevron-{id}")
                                })
                                .flex_none()
                                .child(
                                    Icon::new(if collapsed {
                                        IconName::ChevronRight
                                    } else {
                                        IconName::ChevronDown
                                    })
                                    .size(px(12.))
                                    .text_color(cx.theme().muted_foreground),
                                ),
                        )
                        .child(
                            div()
                                .debug_selector({
                                    let id = project_id.0.clone();
                                    move || format!("manager-project-group-leading-{id}")
                                })
                                .flex_none()
                                .size(px(20.))
                                .rounded(px(5.))
                                .bg(cx.theme().secondary)
                                .font_family(cx.theme().mono_font_family.clone())
                                .text_size(px(8.))
                                .font_semibold()
                                .flex()
                                .items_center()
                                .justify_center()
                                .child(initials),
                        )
                        .child(
                            div()
                                .min_w_0()
                                .flex_1()
                                .truncate()
                                .text_size(px(11.))
                                .font_semibold()
                                .child(name),
                        )
                        .child(
                            div()
                                .debug_selector({
                                    let id = project_id.0.clone();
                                    move || format!("manager-project-group-count-{id}")
                                })
                                .flex_none()
                                .font_family(cx.theme().mono_font_family.clone())
                                .text_size(px(9.))
                                .text_color(cx.theme().muted_foreground)
                                .child(count.to_string()),
                        )
                        .into_any_element()
                }
                session_manager::ManagerRow::Session(session) => {
                    let session_id = SessionId(session.id.clone());
                    let rename_id = session_id.clone();
                    let archive_id = session_id.clone();
                    let archived = session.archived;
                    let title = session.title.clone();
                    let locked = session.locked;
                    let current = session.current;
                    let resume_id = session_id.clone();
                    let dot = if locked {
                        cx.theme().warning
                    } else if archived {
                        cx.theme().muted_foreground
                    } else {
                        cx.theme().success
                    };
                    let row_label = if locked {
                        format!("{title} · {}", self.text(TextKey::Locked))
                    } else {
                        title.clone()
                    };
                    let rename_button = gpui_base::Button::new(SharedString::from(format!(
                        "rename-session-{}",
                        session.id
                    )))
                    .role(Role::Button)
                    .tab_stop(true)
                    .aria_label(rename_label)
                    .rounded(px(5.))
                    .p(px(3.))
                    .hover(|style| style.bg(cx.theme().muted))
                    .child(
                        div()
                            .text_size(px(11.))
                            .text_color(cx.theme().muted_foreground)
                            .child("✎"),
                    )
                    .on_click(cx.listener(
                        move |this, _: &ClickEvent, window, cx| {
                            this.open_rename_session(rename_id.clone(), window, cx);
                        },
                    ));
                    let archive_button = gpui_base::Button::new(SharedString::from(format!(
                        "archive-session-{}",
                        session.id
                    )))
                    .debug_selector({
                        let selector = format!("archive-session-{}", session.id);
                        move || selector.clone()
                    })
                    .role(Role::Button)
                    .tab_stop(true)
                    .aria_label(if archived {
                        restore_label
                    } else {
                        archive_label
                    })
                    .rounded(px(5.))
                    .p(px(3.))
                    .hover(|style| style.bg(cx.theme().muted))
                    .child(
                        Icon::new(IconName::Inbox)
                            .size(px(13.))
                            .text_color(cx.theme().muted_foreground),
                    )
                    .on_click(cx.listener(
                        move |this, _: &ClickEvent, _, _| {
                            this.dispatch(DesktopIntent::SetSessionArchived {
                                session_id: archive_id.clone(),
                                archived: !archived,
                            });
                        },
                    ));
                    div()
                        .w_full()
                        .pl(px(14.))
                        .child(
                            div()
                                .w_full()
                                .pl(px(10.))
                                .border_l(px(1.))
                                .border_color(cx.theme().border)
                                .child(
                                    h_flex()
                                        .id(SharedString::from(format!(
                                            "manager-session-{}",
                                            session.id
                                        )))
                                        .debug_selector({
                                            let selector =
                                                format!("manager-session-{}", session.id);
                                            move || selector.clone()
                                        })
                                        .w_full()
                                        .min_w_0()
                                        .items_center()
                                        .gap(px(10.))
                                        .h(px(44.))
                                        .px(px(12.))
                                        .border_b_1()
                                        .border_color(cx.theme().border)
                                        .when(current, |row| row.bg(cx.theme().accent))
                                        .child(
                                            div().flex_none().size(px(6.)).rounded_full().bg(dot),
                                        )
                                        .child(
                                            v_flex()
                                                .id(SharedString::from(format!(
                                                    "resume-session-{}",
                                                    session.id
                                                )))
                                                .role(Role::Button)
                                                .focusable()
                                                .tab_stop(!locked)
                                                .aria_label(row_label.clone())
                                                .flex_1()
                                                .min_w_0()
                                                .gap(px(1.))
                                                .when(session.resumable, |area| {
                                                    area.cursor_pointer().on_click(cx.listener({
                                                        let resume_id = resume_id.clone();
                                                        move |this, _: &ClickEvent, window, cx| {
                                                            this.dispatch(
                                                                DesktopIntent::ResumeSession {
                                                                    session_id: resume_id.clone(),
                                                                },
                                                            );
                                                            this.close_overlay();
                                                            this.restore_focus(window, cx);
                                                            cx.notify();
                                                        }
                                                    }))
                                                })
                                                .child(
                                                    h_flex()
                                                        .items_center()
                                                        .gap(px(6.))
                                                        .child(
                                                            div()
                                                                .min_w_0()
                                                                .truncate()
                                                                .text_size(px(13.))
                                                                .font_semibold()
                                                                .child(title.clone()),
                                                        )
                                                        .when(archived, |row| {
                                                            row.child(
                                                                div()
                                                                    .flex_none()
                                                                    .rounded_full()
                                                                    .bg(cx.theme().muted)
                                                                    .px(px(6.))
                                                                    .py(px(1.))
                                                                    .text_size(px(9.))
                                                                    .text_color(
                                                                        cx.theme().muted_foreground,
                                                                    )
                                                                    .child(
                                                                        self.text(
                                                                            TextKey::Archived,
                                                                        ),
                                                                    ),
                                                            )
                                                        }),
                                                )
                                                .child(
                                                    div()
                                                        .truncate()
                                                        .text_size(px(10.))
                                                        .font_family(theme::MONO_FONT_FAMILY)
                                                        .text_color(cx.theme().muted_foreground)
                                                        .child(session.subtitle.clone()),
                                                ),
                                        )
                                        .child(
                                            div()
                                                .flex_none()
                                                .w(px(72.))
                                                .text_right()
                                                .text_size(px(10.))
                                                .font_family(theme::MONO_FONT_FAMILY)
                                                .text_color(cx.theme().muted_foreground)
                                                .child(session.when.clone()),
                                        )
                                        .child(
                                            div()
                                                .flex_none()
                                                .w(px(56.))
                                                .text_right()
                                                .text_size(px(10.))
                                                .font_family(theme::MONO_FONT_FAMILY)
                                                .text_color(cx.theme().muted_foreground)
                                                .child(session.messages.clone()),
                                        )
                                        .child(rename_button)
                                        .child(archive_button),
                                ),
                        )
                        .into_any_element()
                }
            })
            .collect::<Vec<_>>();
        let project_rows: Vec<AnyElement> =
            session_manager::project_filters(session_manager::ProjectFilterListView {
                projects: &self.snapshot.projects,
                filter: self.session_project_filter.as_ref(),
                sessions: &self.snapshot.sessions.items,
                locale: self.snapshot.language,
            })
            .into_iter()
            .map(|row| match row {
                session_manager::ProjectFilterRow::All {
                    label,
                    detail,
                    selected,
                } => gpui_base::Button::new("manager-project-all")
                    .selected(selected)
                    .aria_label(label.clone())
                    .w_full()
                    .justify_start()
                    .rounded(px(8.))
                    .bg(if selected {
                        cx.theme().accent
                    } else {
                        cx.theme().transparent
                    })
                    .px(px(8.))
                    .py(px(6.))
                    .child(
                        h_flex()
                            .w_full()
                            .items_center()
                            .gap(px(9.))
                            .child(
                                div()
                                    .flex_none()
                                    .size(px(29.))
                                    .rounded(px(8.))
                                    .bg(cx.theme().muted)
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .child(
                                        Icon::new(IconName::Folder)
                                            .size(px(14.))
                                            .text_color(cx.theme().muted_foreground),
                                    ),
                            )
                            .child(
                                v_flex()
                                    .flex_1()
                                    .min_w_0()
                                    .gap(px(1.))
                                    .child(
                                        div()
                                            .truncate()
                                            .text_size(px(12.))
                                            .font_semibold()
                                            .child(label),
                                    )
                                    .child(
                                        div()
                                            .truncate()
                                            .text_size(px(10.))
                                            .text_color(cx.theme().muted_foreground)
                                            .child(detail),
                                    ),
                            ),
                    )
                    .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                        this.session_project_filter = None;
                        cx.notify();
                    }))
                    .into_any_element(),
                session_manager::ProjectFilterRow::Project {
                    id,
                    key,
                    label,
                    initials,
                    detail,
                    count,
                    selected,
                    removable,
                } => {
                    let filter_id = id.clone();
                    let project_button = gpui_base::Button::new(SharedString::from(format!(
                        "manager-project-{key}"
                    )))
                    .debug_selector({
                        let key = key.clone();
                        move || format!("manager-project-{key}")
                    })
                    .selected(selected)
                    .aria_label(label.clone())
                    .flex_1()
                    .min_w_0()
                    .justify_start()
                    .rounded(px(8.))
                    .bg(if selected {
                        cx.theme().accent
                    } else {
                        cx.theme().transparent
                    })
                    .px(px(8.))
                    .py(px(6.))
                    .child(
                        h_flex()
                            .w_full()
                            .items_center()
                            .gap(px(9.))
                            .child(
                                div()
                                    .flex_none()
                                    .size(px(29.))
                                    .rounded(px(8.))
                                    .bg(cx.theme().secondary)
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .text_size(px(10.))
                                    .font_semibold()
                                    .child(initials),
                            )
                            .child(
                                v_flex()
                                    .flex_1()
                                    .min_w_0()
                                    .gap(px(1.))
                                    .child(
                                        div()
                                            .truncate()
                                            .text_size(px(12.))
                                            .font_semibold()
                                            .child(label),
                                    )
                                    .child(
                                        div()
                                            .truncate()
                                            .text_size(px(10.))
                                            .text_color(cx.theme().muted_foreground)
                                            .child(detail),
                                    ),
                            )
                            .when_some(count, |row, count| {
                                row.child(
                                    div()
                                        .flex_none()
                                        .font_family(theme::MONO_FONT_FAMILY)
                                        .text_size(px(10.))
                                        .text_color(cx.theme().muted_foreground)
                                        .child(count.to_string()),
                                )
                            }),
                    )
                    .on_click(cx.listener(
                        move |this, _: &ClickEvent, _, cx| {
                            this.session_project_filter = filter_id.clone();
                            cx.notify();
                        },
                    ));
                    let remove = removable.then(|| {
                        let remove_project_id = id.expect("registered project has an id");
                        div()
                            .id(SharedString::from(format!("manager-remove-project-{key}")))
                            .debug_selector({
                                let key = key.clone();
                                move || format!("manager-remove-project-{key}")
                            })
                            .role(Role::Button)
                            .focusable()
                            .tab_stop(true)
                            .aria_label(self.text(TextKey::RemoveProject))
                            .cursor_pointer()
                            .size(px(28.))
                            .rounded(px(6.))
                            .flex()
                            .items_center()
                            .justify_center()
                            .hover(|style| style.bg(cx.theme().muted))
                            .child(
                                Icon::new(IconName::Close)
                                    .xsmall()
                                    .text_color(cx.theme().muted_foreground),
                            )
                            .on_click(cx.listener(move |this, _: &ClickEvent, window, cx| {
                                this.open_remove_project(remove_project_id.clone(), window, cx);
                            }))
                    });
                    h_flex()
                        .w_full()
                        .items_center()
                        .gap(px(2.))
                        .child(project_button)
                        .when_some(remove, |row, remove| row.child(remove))
                        .into_any_element()
                }
                session_manager::ProjectFilterRow::Add { label, detail } => {
                    gpui_base::Button::new("manager-add-project")
                        .aria_label(label.clone())
                        .w_full()
                        .justify_start()
                        .rounded(px(8.))
                        .px(px(8.))
                        .py(px(6.))
                        .hover(|style| style.bg(cx.theme().muted))
                        .child(
                            h_flex()
                                .w_full()
                                .items_center()
                                .gap(px(9.))
                                .child(
                                    div()
                                        .flex_none()
                                        .size(px(29.))
                                        .rounded(px(8.))
                                        .border_1()
                                        .border_color(cx.theme().border)
                                        .flex()
                                        .items_center()
                                        .justify_center()
                                        .child(
                                            Icon::new(IconName::Plus)
                                                .size(px(14.))
                                                .text_color(cx.theme().muted_foreground),
                                        ),
                                )
                                .child(
                                    v_flex()
                                        .flex_1()
                                        .min_w_0()
                                        .gap(px(1.))
                                        .child(
                                            div().text_size(px(12.)).font_semibold().child(label),
                                        )
                                        .child(
                                            div()
                                                .text_size(px(10.))
                                                .text_color(cx.theme().muted_foreground)
                                                .child(detail),
                                        ),
                                ),
                        )
                        .on_click(cx.listener(|this, _: &ClickEvent, window, cx| {
                            this.close_overlay();
                            this.restore_focus(window, cx);
                            this.open_project_picker(cx);
                        }))
                        .into_any_element()
                }
            })
            .collect();

        let height = (f32::from(window.viewport_size().height) - 100.0).clamp(320.0, 720.0);
        v_flex()
            .id("session-manager-overlay")
            .debug_selector(|| "session-manager-overlay".into())
            .role(Role::Dialog)
            .aria_label(self.text(TextKey::SessionManager))
            .w(overlay_width(window, 1040.))
            .h(px(height))
            .rounded(px(14.))
            .border_1()
            .border_color(cx.theme().border)
            .bg(cx.theme().popover)
            .shadow_lg()
            .overflow_hidden()
            .child(
                h_flex()
                    .w_full()
                    .justify_between()
                    .items_start()
                    .px(px(19.))
                    .pt(px(17.))
                    .pb(px(14.))
                    .border_b_1()
                    .border_color(cx.theme().border)
                    .child(
                        v_flex()
                            .gap(px(4.))
                            .child(
                                div()
                                    .text_size(px(10.))
                                    .font_family(theme::MONO_FONT_FAMILY)
                                    .text_color(cx.theme().muted_foreground)
                                    .child(match self.snapshot.language {
                                        tact_catalog::CatalogLocale::En => "SESSION MANAGER",
                                        tact_catalog::CatalogLocale::Zh => "会话管理",
                                    }),
                            )
                            .child(
                                div()
                                    .font_family(theme::DISPLAY_FONT_FAMILY)
                                    .text_size(px(24.))
                                    .font_semibold()
                                    .child(match self.snapshot.language {
                                        tact_catalog::CatalogLocale::En => "Sessions by project",
                                        tact_catalog::CatalogLocale::Zh => "按项目查看会话",
                                    }),
                            ),
                    )
                    .child(
                        div()
                            .id("close-session-manager")
                            .role(Role::Button)
                            .focusable()
                            .tab_stop(true)
                            .focus_visible(|style| style.bg(gpui::rgba(0x007aff22)))
                            .aria_label(self.text(TextKey::Close))
                            .cursor_pointer()
                            .rounded(px(6.))
                            .p(px(4.))
                            .hover(|style| style.bg(cx.theme().muted))
                            .child(
                                Icon::new(IconName::Close)
                                    .size(px(16.))
                                    .text_color(cx.theme().muted_foreground),
                            )
                            .on_click(cx.listener(|this, _: &ClickEvent, window, cx| {
                                this.close_overlay();
                                this.restore_focus(window, cx);
                                cx.notify();
                            })),
                    ),
            )
            .child(
                h_flex()
                    .flex_1()
                    .min_h_0()
                    .child(
                        v_flex()
                            .w(px(232.))
                            .h_full()
                            .min_h_0()
                            .gap(px(4.))
                            .p(px(10.))
                            .border_r_1()
                            .border_color(cx.theme().border)
                            .bg(cx.theme().muted)
                            .overflow_y_scrollbar()
                            .child(
                                div()
                                    .px(px(8.))
                                    .py(px(6.))
                                    .text_size(px(10.))
                                    .font_family(theme::MONO_FONT_FAMILY)
                                    .text_color(cx.theme().muted_foreground)
                                    .child(self.text(TextKey::Projects).to_uppercase()),
                            )
                            .children(project_rows),
                    )
                    .child(
                        v_flex()
                            .flex_1()
                            .min_w_0()
                            .h_full()
                            .gap(px(0.))
                            .p(px(18.))
                            .child(
                                h_flex()
                                    .w_full()
                                    .items_center()
                                    .gap(px(10.))
                                    .child(div().flex_1().min_w_0().child(
                                        surface::quiet_search_input(
                                            &self.session_search,
                                            window,
                                            cx,
                                        ),
                                    ))
                                    .child(
                                        h_flex()
                                            .flex_none()
                                            .gap(px(2.))
                                            .rounded(px(7.))
                                            .border_1()
                                            .border_color(cx.theme().border)
                                            .p(px(2.))
                                            .child(filter_button(
                                                self.text(TextKey::Active),
                                                self.snapshot.sessions.filter
                                                    == ArchiveFilter::Active,
                                                ArchiveFilter::Active,
                                                cx,
                                            ))
                                            .child(filter_button(
                                                self.text(TextKey::Archived),
                                                self.snapshot.sessions.filter
                                                    == ArchiveFilter::Archived,
                                                ArchiveFilter::Archived,
                                                cx,
                                            ))
                                            .child(filter_button(
                                                self.text(TextKey::All),
                                                self.snapshot.sessions.filter == ArchiveFilter::All,
                                                ArchiveFilter::All,
                                                cx,
                                            )),
                                    ),
                            )
                            .child({
                                let group_label = if self.session_project_filter.is_none() {
                                    session_manager::all_projects_label(self.snapshot.language)
                                        .to_string()
                                } else {
                                    crate::ui::session_rail::project_identity_label(
                                        &self.snapshot.project,
                                    )
                                };
                                h_flex()
                                    .w_full()
                                    .justify_between()
                                    .items_center()
                                    .px(px(2.))
                                    .pt(px(12.))
                                    .pb(px(6.))
                                    .border_b_1()
                                    .border_color(cx.theme().border)
                                    .child(
                                        div().text_size(px(12.)).font_semibold().child(group_label),
                                    )
                                    .child(
                                        div()
                                            .text_size(px(10.))
                                            .font_family(theme::MONO_FONT_FAMILY)
                                            .text_color(cx.theme().muted_foreground)
                                            .child(format!(
                                                "{visible_count} {}",
                                                self.text(TextKey::Sessions).to_lowercase()
                                            )),
                                    )
                            })
                            .when_some(self.snapshot.sessions.error.clone(), |manager, failure| {
                                manager.child(
                                    v_flex()
                                        .id("session-manager-error")
                                        .role(Role::Alert)
                                        .aria_label(failure.message.to_string())
                                        .gap_1()
                                        .rounded_md()
                                        .border_1()
                                        .border_color(cx.theme().danger)
                                        .p_2()
                                        .text_xs()
                                        .child(failure.message.to_string())
                                        .child(
                                            div()
                                                .id("session-manager-retry")
                                                .role(Role::Button)
                                                .focusable()
                                                .tab_stop(true)
                                                .focus_visible(|style| {
                                                    style.bg(gpui::rgba(0x007aff22))
                                                })
                                                .aria_label(self.text(TextKey::Retry))
                                                .cursor_pointer()
                                                .text_color(cx.theme().link)
                                                .child(self.text(TextKey::Retry))
                                                .on_click(cx.listener(
                                                    |this, _: &ClickEvent, _, _| {
                                                        this.dispatch(
                                                            DesktopIntent::RefreshSessions,
                                                        );
                                                    },
                                                )),
                                        ),
                                )
                            })
                            .when(self.snapshot.sessions.loading, |manager| {
                                manager.child(LoadingState::new().label(
                                    match self.snapshot.language {
                                        tact_catalog::CatalogLocale::En => "Loading sessions",
                                        tact_catalog::CatalogLocale::Zh => "正在加载会话",
                                    },
                                ))
                            })
                            .child(
                                v_flex()
                                    .id("session-manager-list")
                                    .flex_1()
                                    .min_h_0()
                                    .overflow_y_scroll()
                                    .children(rows),
                            ),
                    ),
            )
            .child(
                h_flex()
                    .w_full()
                    .items_center()
                    .gap(px(14.))
                    .px(px(19.))
                    .py(px(8.))
                    .border_t_1()
                    .border_color(cx.theme().border)
                    .font_family(theme::MONO_FONT_FAMILY)
                    .text_size(px(10.))
                    .text_color(cx.theme().muted_foreground)
                    .children(
                        match self.snapshot.language {
                            tact_catalog::CatalogLocale::En => ["↑↓ move", "↵ open", "esc close"],
                            tact_catalog::CatalogLocale::Zh => ["↑↓ 移动", "↵ 打开", "esc 关闭"],
                        }
                        .into_iter()
                        .map(|hint| div().child(hint)),
                    ),
            )
            .into_any_element()
    }

    fn on_command_center(
        &mut self,
        _: &keymap::CommandCenter,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.remember_focus(window, cx);
        self.open_command_center(window, cx);
    }
}

impl Render for DesktopRoot {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.ensure_run_clock_timer(cx);
        if self.focus_restore_pending {
            self.focus_restore_pending = false;
            self.restore_focus(window, cx);
        }
        if let Some(text) = self.pending_voice_text.take() {
            let draft = self.prompt.read(cx).draft(cx).to_string();
            let next = if draft.trim().is_empty() {
                text
            } else {
                format!("{} {text}", draft.trim_end())
            };
            self.prompt.update(cx, |prompt, cx| {
                prompt.set_draft(next, window, cx);
                prompt.focus(window, cx);
            });
            let draft = self.prompt.read(cx).draft(cx).to_string();
            self.refresh_slash_overlay(&draft, cx);
        }
        let shell_layout = crate::ui::layout::layout(
            f32::from(window.viewport_size().width),
            self.snapshot.text_scale,
            self.left_visible,
            self.right_visible,
        );
        window.set_rem_size(px(16.0 * self.snapshot.text_scale));
        if self.snapshot.language != self.last_language {
            self.last_language = self.snapshot.language;
            self.transcript_cache
                .mark_all_dirty(&self.snapshot.transcript);
            let sessions_placeholder = i18n::text(self.snapshot.language, TextKey::SearchSessions);
            let extensions_placeholder =
                i18n::text(self.snapshot.language, TextKey::SearchExtensions);
            let models_placeholder = i18n::text(self.snapshot.language, TextKey::SearchModels);
            let rail_placeholder = rail_search_placeholder(self.snapshot.language);
            self.rail_search.update(cx, |input, cx| {
                input.set_placeholder(rail_placeholder, window, cx);
            });
            self.session_search.update(cx, |input, cx| {
                input.set_placeholder(sessions_placeholder, window, cx);
            });
            self.extension_search.update(cx, |input, cx| {
                input.set_placeholder(extensions_placeholder, window, cx);
            });
            self.model_search.update(cx, |input, cx| {
                input.set_placeholder(models_placeholder, window, cx);
            });
        }
        if self.overlay_focus_pending && self.overlay.is_some() {
            self.overlay_focus_pending = false;
            if matches!(self.overlay, Some(Overlay::Extensions(_))) {
                if self.reset_extension_search_on_open {
                    self.extension_search
                        .update(cx, |input, cx| input.set_value(String::new(), window, cx));
                    self.reset_extension_search_on_open = false;
                }
                self.extension_search
                    .update(cx, |input, cx| input.focus(window, cx));
            } else if matches!(self.overlay, Some(Overlay::ModelPicker(_))) {
                // The filter is the picker's keyboard entry point: typing
                // narrows the list, the arrow keys move the cursor, and Enter
                // takes the highlighted model.
                self.model_search.update(cx, |input, cx| {
                    input.set_value(String::new(), window, cx);
                    input.focus(window, cx);
                });
            } else if matches!(self.overlay, Some(Overlay::SessionManager)) {
                if self.reset_session_search_on_open {
                    self.session_search.update(cx, |input, cx| {
                        input.set_value(String::new(), window, cx);
                    });
                    self.reset_session_search_on_open = false;
                }
                self.session_search
                    .update(cx, |input, cx| input.focus(window, cx));
            } else {
                self.overlay_focus.focus(window, cx);
            }
        }
        if self.focus_composer_on_ready && self.snapshot.session.phase == SessionPhase::Ready {
            self.focus_composer_on_ready = false;
            self.prompt
                .update(cx, |prompt, cx| prompt.focus(window, cx));
        }
        let drawer_overlay = matches!(self.overlay, Some(Overlay::Subagent(_)));
        let overlay = self.render_overlay(window, cx);
        let top_biased_overlay = matches!(
            self.overlay,
            Some(Overlay::CommandCenter | Overlay::Form(_) | Overlay::ModelPicker(_))
        ) && f32::from(window.viewport_size().height) >= 500.;
        let popover_overlay =
            matches!(self.overlay, Some(Overlay::Extensions(_))) && !self.extension_manage;
        // Overlays arrive with one restrained fade and rise rather than
        // appearing between two frames. Reduced motion resolves to the settled
        // frame, as every other transition here does.
        let overlay_epoch = self.overlay_epoch;
        let overlay_direct_motion = crate::ui::shell::motion_policy(self.snapshot.motion)
            .direct_state_changes
            || cx.reduce_motion();
        let scale = self.snapshot.text_scale;
        let rail_width = px(self.rail_width * scale);
        let inspector_width = px(self.inspector_width * scale);
        let mut left_panel = self.left_visible.then(|| {
            self.render_session_rail(rail_width, window, cx)
                .into_any_element()
        });
        let inline_left = if shell_layout.rail_inline {
            left_panel.take()
        } else {
            None
        };
        let scrim_left = (!shell_layout.rail_inline).then_some(left_panel).flatten();
        let mut right_panel = self.right_visible.then(|| {
            self.render_inspector(inspector_width, cx)
                .into_any_element()
        });
        let inline_right = if shell_layout.inspector_inline {
            right_panel.take()
        } else {
            None
        };
        let scrim_right = (!shell_layout.inspector_inline)
            .then_some(right_panel)
            .flatten();

        v_flex()
            .id("tact-desktop-root")
            .debug_selector(|| "tact-desktop-root".into())
            .role(Role::Application)
            .aria_label(self.text(TextKey::Application))
            .size_full()
            .bg(cx.theme().background)
            .text_color(cx.theme().foreground)
            .on_action(cx.listener(Self::on_command_center))
            .on_action(cx.listener(|_, _: &keymap::Quit, _, cx| cx.quit()))
            .on_action(cx.listener(|this, _: &keymap::OpenSettings, window, cx| {
                if this.overlay.is_some() {
                    return;
                }
                this.remember_focus(window, cx);
                this.open_overlay(Overlay::Settings);
            }))
            .on_action(cx.listener(|this, _: &keymap::NewSession, _, cx| {
                if this.overlay.is_some() {
                    return;
                }
                this.dispatch(DesktopIntent::NewSession);
                cx.notify();
            }))
            .on_action(cx.listener(|this, _: &keymap::ToggleLeft, _, cx| {
                if this.overlay.is_some() {
                    return;
                }
                this.left_visible = !this.left_visible;
                cx.notify();
            }))
            .on_action(cx.listener(|this, _: &keymap::ToggleRight, _, cx| {
                if this.overlay.is_some() {
                    return;
                }
                this.right_visible = !this.right_visible;
                cx.notify();
            }))
            .on_action(cx.listener(|this, _: &keymap::BackToBottom, _, cx| {
                if this.overlay.is_some() {
                    return;
                }
                this.scroller
                    .update(cx, |state, cx| state.scroll_to_end(cx));
                this.dispatch(DesktopIntent::BackToBottom);
            }))
            .on_action(cx.listener(|this, _: &keymap::CancelRun, window, cx| {
                if this.overlay.is_some() {
                    return;
                }
                this.request_cancel_run(window, cx);
            }))
            .on_action(cx.listener(|this, _: &keymap::NextInspector, _, cx| {
                if this.overlay.is_some() {
                    return;
                }
                this.select_inspector(next_inspector(this.snapshot.inspector.tab), cx);
            }))
            .on_action(cx.listener(|this, _: &keymap::PreviousInspector, _, cx| {
                if this.overlay.is_some() {
                    return;
                }
                this.select_inspector(previous_inspector(this.snapshot.inspector.tab), cx);
            }))
            .on_action(cx.listener(|this, _: &keymap::ShowRun, _, cx| {
                if this.overlay.is_some() {
                    return;
                }
                this.select_inspector(InspectorTab::Run, cx);
            }))
            .on_action(cx.listener(|this, _: &keymap::ShowGoals, _, cx| {
                if this.overlay.is_some() {
                    return;
                }
                this.select_inspector(InspectorTab::Goals, cx);
            }))
            .on_action(cx.listener(|this, _: &keymap::ShowSubagents, _, cx| {
                if this.overlay.is_some() {
                    return;
                }
                this.select_inspector(InspectorTab::Subagents, cx);
            }))
            .on_action(cx.listener(|this, _: &keymap::ShowContext, _, cx| {
                if this.overlay.is_some() {
                    return;
                }
                this.select_inspector(InspectorTab::Context, cx);
            }))
            .on_action(cx.listener(|this, _: &keymap::ShowBackground, _, cx| {
                if this.overlay.is_some() {
                    return;
                }
                this.select_inspector(InspectorTab::Background, cx);
            }))
            .on_action(cx.listener(|this, _: &keymap::QueuePrevious, window, cx| {
                if this.overlay.is_some() {
                    return;
                }
                this.queue_cursor = crate::ui::shell::alt_up_down_keeps_queue_selection(
                    this.queue_cursor,
                    this.snapshot.composer.queue.len(),
                    -1,
                );
                this.queue_expanded = true;
                this.queue_focus.focus(window, cx);
                cx.notify();
            }))
            .on_action(cx.listener(|this, _: &keymap::QueueNext, window, cx| {
                if this.overlay.is_some() {
                    return;
                }
                this.queue_cursor = crate::ui::shell::alt_up_down_keeps_queue_selection(
                    this.queue_cursor,
                    this.snapshot.composer.queue.len(),
                    1,
                );
                this.queue_expanded = true;
                this.queue_focus.focus(window, cx);
                cx.notify();
            }))
            .on_action(cx.listener(|this, _: &keymap::QueueSendNow, _, cx| {
                if this.overlay.is_some() {
                    return;
                }
                if this.queue_cursor < this.snapshot.composer.queue.len() {
                    this.dispatch(DesktopIntent::SendQueuedNow {
                        index: this.queue_cursor,
                    });
                }
                this.queue_expanded = true;
                cx.notify();
            }))
            .on_action(cx.listener(|this, _: &keymap::SubmitComposer, window, cx| {
                if this.overlay.is_some() {
                    return;
                }
                this.submit_composer_draft(window, cx);
            }))
            .on_action(cx.listener(|this, _: &keymap::SteerComposer, window, cx| {
                if this.overlay.is_some() {
                    return;
                }
                this.steer_composer_draft(window, cx);
            }))
            .on_action(cx.listener(|this, _: &keymap::SlashNext, _, cx| {
                this.move_slash_selection(1, cx);
            }))
            .on_action(cx.listener(|this, _: &keymap::SlashPrevious, _, cx| {
                this.move_slash_selection(-1, cx);
            }))
            .on_action(cx.listener(|this, _: &keymap::SlashComplete, window, cx| {
                this.accept_slash_suggestion(false, window, cx);
            }))
            .on_action(cx.listener(|this, _: &keymap::SlashExecute, window, cx| {
                this.accept_slash_suggestion(true, window, cx);
            }))
            .on_action(cx.listener(|this, _: &keymap::SlashDismiss, _, cx| {
                this.dismiss_slash_overlay(cx);
            }))
            .on_action(cx.listener(|this, _: &keymap::Dismiss, window, cx| {
                this.dismiss_topmost(window, cx);
            }))
            .on_mouse_move(cx.listener(|this, event: &MouseMoveEvent, _, cx| {
                let Some(drag) = this.divider_drag else {
                    return;
                };
                if event.pressed_button != Some(MouseButton::Left) {
                    this.divider_drag = None;
                    cx.notify();
                    return;
                }
                let scale = this.snapshot.text_scale;
                let delta = (f32::from(event.position.x) - drag.pointer_x) / scale;
                match drag.side {
                    DividerSide::Rail => {
                        this.rail_width = (drag.width + delta).clamp(
                            crate::ui::layout::RAIL_MIN_WIDTH,
                            crate::ui::layout::RAIL_MAX_WIDTH,
                        );
                    }
                    DividerSide::Inspector => {
                        this.inspector_width = (drag.width - delta).clamp(
                            crate::ui::layout::INSPECTOR_MIN_WIDTH,
                            crate::ui::layout::INSPECTOR_MAX_WIDTH,
                        );
                    }
                }
                cx.notify();
            }))
            .on_mouse_up(
                MouseButton::Left,
                cx.listener(|this, _: &MouseUpEvent, _, cx| {
                    if this.divider_drag.take().is_some() {
                        cx.notify();
                    }
                }),
            )
            .child(self.render_title_bar(cx))
            .child(
                div()
                    .flex_1()
                    .min_h_0()
                    .relative()
                    .child(
                        h_flex()
                            .size_full()
                            .when_some(inline_left, |row, left| row.child(left))
                            .when(shell_layout.rail_inline, |row| {
                                row.child(self.render_divider(DividerSide::Rail, cx))
                            })
                            .child(
                                v_flex()
                                    .id("run-room")
                                    .debug_selector(|| "run-room".into())
                                    .flex_1()
                                    .min_w_0()
                                    .h_full()
                                    .child(self.render_run_tabs(cx))
                                    .child(
                                        h_flex().flex_1().min_h_0().child(
                                            v_flex()
                                                .flex_1()
                                                .min_w_0()
                                                .h_full()
                                                .child(div().flex_1().min_h_0().relative().child(
                                                    match self.run_tab {
                                                        RunTab::Chat => {
                                                            self.render_transcript(window, cx)
                                                        }
                                                        RunTab::Trajectory => {
                                                            self.render_trajectory_page(window, cx)
                                                        }
                                                    },
                                                ))
                                                .when(
                                                    self.snapshot.failure.is_some()
                                                        && self.run_tab == RunTab::Chat,
                                                    |column| column.child(self.render_failure(cx)),
                                                )
                                                // The ledger is evidence, not a place to
                                                // continue the conversation: the sticky
                                                // task panel and composer belong to the
                                                // Chat page only.
                                                .when(self.run_tab == RunTab::Chat, |column| {
                                                    column
                                                        .child(self.render_sticky(cx))
                                                        .child(self.render_composer(window, cx))
                                                }),
                                        ),
                                    ),
                            )
                            .when(shell_layout.inspector_inline, |row| {
                                row.child(self.render_divider(DividerSide::Inspector, cx))
                            })
                            .when_some(inline_right, |row, right| row.child(right)),
                    )
                    .when_some(scrim_right, |row, right| {
                        row.child(
                            v_flex()
                                .id("inspector-backdrop")
                                .absolute()
                                .inset_0()
                                .items_end()
                                .bg(theme::scrim_color())
                                .on_click(cx.listener(|this, _, window, cx| {
                                    this.right_visible = false;
                                    this.restore_focus(window, cx);
                                    cx.notify();
                                }))
                                .child(
                                    v_flex()
                                        .id("inspector-scrim")
                                        .w(inspector_width)
                                        .h_full()
                                        .border_l_1()
                                        .border_color(cx.theme().border)
                                        .bg(cx.theme().background)
                                        .on_mouse_down(gpui::MouseButton::Left, |_, _, cx| {
                                            cx.stop_propagation()
                                        })
                                        .child(right),
                                ),
                        )
                    })
                    .when_some(scrim_left, |row, left| {
                        row.child(
                            v_flex()
                                .id("rail-backdrop")
                                .absolute()
                                .inset_0()
                                .bg(theme::scrim_color())
                                .on_click(cx.listener(|this, _, window, cx| {
                                    this.left_visible = false;
                                    this.restore_focus(window, cx);
                                    cx.notify();
                                }))
                                .child(
                                    v_flex()
                                        .id("rail-scrim")
                                        .w(rail_width)
                                        .h_full()
                                        .border_r_1()
                                        .border_color(cx.theme().border)
                                        .bg(cx.theme().background)
                                        .on_mouse_down(gpui::MouseButton::Left, |_, _, cx| {
                                            cx.stop_propagation()
                                        })
                                        .child(left),
                                ),
                        )
                    }),
            )
            .when_some(self.toast.clone(), |root, toast| {
                root.child(
                    h_flex()
                        .id("desktop-toast")
                        .debug_selector(|| "desktop-toast".into())
                        .role(Role::Status)
                        .aria_label(toast.title.clone())
                        .justify_between()
                        .gap_3()
                        .px_3()
                        .py_2()
                        .border_t_1()
                        .border_color(cx.theme().border)
                        .bg(cx.theme().popover)
                        .child(
                            v_flex()
                                .gap_0p5()
                                .child(div().text_sm().font_semibold().child(toast.title))
                                .child(
                                    div()
                                        .text_xs()
                                        .text_color(cx.theme().muted_foreground)
                                        .child(toast.body),
                                ),
                        )
                        .child(
                            div()
                                .id("dismiss-toast")
                                .role(Role::Button)
                                .focusable()
                                .tab_stop(true)
                                .focus_visible(|style| style.bg(gpui::rgba(0x007aff22)))
                                .aria_label(self.text(TextKey::DismissNotification))
                                .cursor_pointer()
                                .child("×")
                                .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                                    this.toast = None;
                                    cx.notify();
                                })),
                        ),
                )
            })
            .when_some(overlay, |root, overlay| {
                let content = div().child(
                    v_flex()
                        .id("overlay-content")
                        .when(drawer_overlay, |content| content.h_full())
                        .focus_trap("overlay-focus-trap", &self.overlay_focus)
                        .on_click(|_, _, cx| cx.stop_propagation())
                        .child(overlay),
                );
                let content = if overlay_direct_motion {
                    content.into_any_element()
                } else {
                    content
                        .with_animation(
                            ("overlay-content", overlay_epoch),
                            Animation::new(Duration::from_millis(160)),
                            |content, delta| {
                                content
                                    .relative()
                                    .top(px((1.0 - delta) * 10.0))
                                    .opacity(delta)
                            },
                        )
                        .into_any_element()
                };
                root.child(
                    v_flex()
                        .id("overlay-scrim")
                        .key_context("Overlay")
                        .absolute()
                        .inset_0()
                        .when(drawer_overlay, |scrim| scrim.items_end().justify_end())
                        .when(popover_overlay, |scrim| {
                            scrim.items_center().justify_center()
                        })
                        .when(
                            !drawer_overlay && !popover_overlay && top_biased_overlay,
                            |scrim| {
                                scrim
                                    .items_center()
                                    .justify_start()
                                    .pt(px((f32::from(window.viewport_size().height) * 0.13)
                                        .clamp(60., 140.)))
                            },
                        )
                        .when(
                            !drawer_overlay && !popover_overlay && !top_biased_overlay,
                            |scrim| scrim.items_center().justify_center(),
                        )
                        .bg(if popover_overlay {
                            cx.theme().transparent
                        } else {
                            theme::scrim_color()
                        })
                        // The overlay owns the pointer and wheel surface. Without
                        // occluding the hitboxes behind it, GPUI still routes a
                        // wheel event to the transcript scroller underneath even
                        // though clicks are handled by the dialog.
                        .occlude()
                        .on_click(cx.listener(|this, _: &ClickEvent, window, cx| {
                            this.close_overlay();
                            this.restore_focus(window, cx);
                            cx.notify();
                        }))
                        .child(content),
                )
            })
    }
}

#[derive(Clone)]
enum FormValue {
    Args(CommandArguments),
    Setting(SettingId, SettingValue),
}

/// Semantic tone for a status pill.
#[derive(Clone, Copy, PartialEq, Eq)]
enum StatusTone {
    Ok,
    Run,
    Warn,
    Bad,
    Muted,
}

/// A rounded status pill: tinted background, dot, label.
fn status_pill(
    label: impl Into<SharedString>,
    tone: StatusTone,
    cx: &mut Context<DesktopRoot>,
) -> impl IntoElement {
    let (fg, bg) = match tone {
        StatusTone::Ok => (cx.theme().success, cx.theme().success.opacity(0.14)),
        StatusTone::Run => (cx.theme().primary, cx.theme().accent),
        StatusTone::Warn => (cx.theme().warning, cx.theme().warning.opacity(0.14)),
        StatusTone::Bad => (cx.theme().danger, cx.theme().danger.opacity(0.12)),
        StatusTone::Muted => (cx.theme().muted_foreground, cx.theme().muted),
    };
    h_flex()
        .flex_none()
        .items_center()
        .gap(px(5.))
        .px(px(8.))
        .py(px(2.))
        .rounded_full()
        .bg(bg)
        .text_size(px(10.5))
        .font_weight(gpui::FontWeight::MEDIUM)
        .text_color(fg)
        .child(div().flex_none().size(px(5.)).rounded_full().bg(fg))
        .child(label.into())
}

/// A compact mono count chip.
fn chip(
    label: impl Into<SharedString>,
    tone: StatusTone,
    cx: &mut Context<DesktopRoot>,
) -> impl IntoElement {
    let (fg, bg) = match tone {
        StatusTone::Ok => (cx.theme().success, cx.theme().success.opacity(0.14)),
        StatusTone::Run => (cx.theme().primary, cx.theme().accent),
        StatusTone::Warn => (cx.theme().warning, cx.theme().warning.opacity(0.14)),
        StatusTone::Bad => (cx.theme().danger, cx.theme().danger.opacity(0.12)),
        StatusTone::Muted => (cx.theme().muted_foreground, cx.theme().muted),
    };
    div()
        .flex_none()
        .font_family(theme::MONO_FONT_FAMILY)
        .text_size(px(9.5))
        .font_semibold()
        .px(px(8.))
        .py(px(2.))
        .rounded_full()
        .bg(bg)
        .text_color(fg)
        .child(label.into())
}

/// Visual weight of an inspector action button.
#[derive(Clone, Copy, PartialEq, Eq)]
enum ButtonTone {
    Secondary,
    Danger,
    Ghost,
}

/// A compact 24px inspector action button.
fn pill_button(
    id: impl Into<SharedString>,
    label: impl Into<SharedString>,
    tone: ButtonTone,
    cx: &mut Context<DesktopRoot>,
) -> gpui::Stateful<gpui::Div> {
    let id = id.into();
    let label = label.into();
    let palette = theme::current(cx);
    let button = div()
        .id(id)
        .role(Role::Button)
        .focusable()
        .tab_stop(true)
        .focus_visible(|style| style.bg(cx.theme().accent))
        .aria_label(label.clone())
        .cursor_pointer()
        .h(px(24.))
        .px(px(9.))
        .rounded(px(8.))
        .flex()
        .items_center()
        .justify_center()
        .gap(px(4.))
        .text_size(px(11.))
        .child(label);
    match tone {
        ButtonTone::Secondary => button
            .border_1()
            .border_color(palette.input)
            .bg(cx.theme().popover)
            .text_color(cx.theme().foreground)
            .font_weight(gpui::FontWeight::MEDIUM)
            .hover(|style| style.bg(cx.theme().secondary)),
        ButtonTone::Danger => button
            .border_1()
            .border_color(gpui::rgba(0x00000000))
            .text_color(cx.theme().danger)
            .hover(|style| style.bg(cx.theme().danger.opacity(0.12))),
        ButtonTone::Ghost => button
            .border_1()
            .border_color(gpui::rgba(0x00000000))
            .text_color(cx.theme().muted_foreground)
            .hover(|style| style.bg(cx.theme().secondary)),
    }
}

/// Visual weight of a modal footer button (32px tall).
#[derive(Clone, Copy, PartialEq, Eq)]
enum ModalButtonTone {
    Secondary,
    Danger,
    Primary,
}

/// A 32px modal footer button.
fn modal_button(
    id: impl Into<SharedString>,
    label: impl Into<SharedString>,
    tone: ModalButtonTone,
    cx: &mut Context<DesktopRoot>,
) -> gpui::Stateful<gpui::Div> {
    let id = id.into();
    let label = label.into();
    let palette = theme::current(cx);
    let button = div()
        .id(id)
        .role(Role::Button)
        .focusable()
        .tab_stop(true)
        .focus_visible(|style| style.bg(cx.theme().accent))
        .aria_label(label.clone())
        .cursor_pointer()
        .h(px(32.))
        .px(px(14.))
        .rounded(px(8.))
        .flex()
        .items_center()
        .justify_center()
        .gap(px(5.))
        .text_size(px(12.5))
        .font_weight(gpui::FontWeight::MEDIUM)
        .child(label);
    match tone {
        ModalButtonTone::Secondary => button
            .border_1()
            .border_color(palette.input)
            .bg(cx.theme().popover)
            .text_color(cx.theme().foreground)
            .hover(|style| style.bg(cx.theme().secondary)),
        ModalButtonTone::Danger => button
            .border_1()
            .border_color(cx.theme().danger.opacity(0.45))
            .bg(cx.theme().popover)
            .text_color(cx.theme().danger)
            .hover(|style| style.bg(cx.theme().danger.opacity(0.12))),
        ModalButtonTone::Primary => button
            .border_1()
            .border_color(gpui::rgba(0x00000000))
            .bg(cx.theme().foreground)
            .text_color(cx.theme().background)
            .hover(|style| style.opacity(0.9)),
    }
}

/// A 4px rounded usage bar.
fn thin_bar(ratio: f32, tone: gpui::Hsla, cx: &mut Context<DesktopRoot>) -> impl IntoElement {
    div()
        .w_full()
        .h(px(4.))
        .rounded_full()
        .bg(cx.theme().muted)
        .child(
            div()
                .h_full()
                .w(gpui::relative(ratio.clamp(0.0, 1.0)))
                .rounded_full()
                .bg(tone),
        )
}

/// A `label — value` line inside a goal card.
fn kv_row(label: String, value: String, cx: &mut Context<DesktopRoot>) -> impl IntoElement {
    h_flex()
        .w_full()
        .min_w(px(0.))
        .justify_between()
        .gap(px(10.))
        .child(
            div()
                .flex_none()
                .text_size(px(10.5))
                .text_color(cx.theme().muted_foreground)
                .child(label),
        )
        .child(
            div()
                .min_w(px(0.))
                .truncate()
                .text_size(px(10.5))
                .text_color(cx.theme().foreground)
                .child(value),
        )
}

/// One cell of the Run tab's 2×2 signal grid.
fn signal_tile(
    label: String,
    value: String,
    tone: gpui::Hsla,
    cx: &mut Context<DesktopRoot>,
) -> impl IntoElement {
    v_flex()
        .min_w(px(0.))
        .gap(px(4.))
        .rounded(px(12.))
        .border_1()
        .border_color(cx.theme().border)
        .bg(cx.theme().popover)
        .shadow(theme::floating_shadow(cx))
        .px(px(12.))
        .py(px(10.))
        .child(
            div()
                .truncate()
                .text_size(px(10.))
                .text_color(cx.theme().muted_foreground)
                .child(label),
        )
        .child(
            h_flex()
                .items_center()
                .gap(px(5.))
                .text_size(px(12.))
                .font_semibold()
                .text_color(cx.theme().foreground)
                .child(div().flex_none().size(px(5.)).rounded_full().bg(tone))
                .child(div().truncate().child(value)),
        )
}

/// The `● LIVE` indicator beside a section kicker.
fn live_indicator(cx: &mut Context<DesktopRoot>) -> impl IntoElement {
    h_flex()
        .flex_none()
        .items_center()
        .gap(px(5.))
        .font_family(theme::MONO_FONT_FAMILY)
        .text_size(px(10.))
        .text_color(cx.theme().muted_foreground)
        .child(div().size(px(5.)).rounded_full().bg(cx.theme().success))
        .child("LIVE")
}

/// `2027-01-01 02:30:46` in local time for an epoch-millisecond timestamp.
fn format_timestamp_ms(ms: i64) -> String {
    if ms <= 0 {
        return "—".into();
    }
    chrono::DateTime::from_timestamp_millis(ms)
        .map(|time| {
            time.with_timezone(&chrono::Local)
                .format("%Y-%m-%d %H:%M:%S")
                .to_string()
        })
        .unwrap_or_else(|| ms.to_string())
}

/// The last non-empty line of a task's output, with ANSI escapes stripped.
fn plain_tail_line(text: &str) -> Option<String> {
    let line = text
        .lines()
        .rev()
        .find(|line| !line.trim().is_empty())?
        .trim();
    let mut out = String::with_capacity(line.len());
    let mut chars = line.chars().peekable();
    while let Some(ch) = chars.next() {
        if ch == '\u{1b}' {
            if chars.peek() == Some(&'[') {
                chars.next();
                for next in chars.by_ref() {
                    if next.is_ascii_alphabetic() {
                        break;
                    }
                }
            }
            continue;
        }
        out.push(ch);
    }
    let out = out.trim();
    if out.is_empty() {
        None
    } else {
        Some(truncate_display_text(out, 96))
    }
}

fn filter_button(
    label: &'static str,
    selected: bool,
    filter: ArchiveFilter,
    cx: &mut Context<DesktopRoot>,
) -> impl IntoElement {
    div()
        .id(SharedString::from(format!("filter-{label}")))
        .role(Role::Button)
        .focusable()
        .tab_stop(true)
        .focus_visible(|style| style.bg(gpui::rgba(0x007aff22)))
        .aria_label(label)
        .aria_selected(selected)
        .cursor_pointer()
        .rounded(px(5.))
        .h(px(24.))
        .px(px(8.))
        .text_size(px(11.))
        .text_color(if selected {
            cx.theme().foreground
        } else {
            cx.theme().muted_foreground
        })
        .when(selected, |button| {
            button.bg(cx.theme().popover).font_semibold()
        })
        .child(label)
        .on_click(cx.listener(move |this, _: &ClickEvent, _, _| {
            this.dispatch(DesktopIntent::SetSessionFilter(filter));
        }))
}

/// Truncates a mono label by display columns and reserves the ellipsis width.
fn truncate_display_text(text: &str, max_columns: usize) -> String {
    if text.width() <= max_columns {
        return text.to_string();
    }
    if max_columns == 0 {
        return String::new();
    }
    let budget = max_columns.saturating_sub('…'.width().unwrap_or(1));
    let mut columns = 0;
    let mut truncated = String::new();
    for ch in text.chars() {
        let width = ch.width().unwrap_or(0);
        if columns + width > budget {
            return format!("{truncated}…");
        }
        columns += width;
        truncated.push(ch);
    }
    truncated
}

fn is_cjk_title(locale: tact_catalog::CatalogLocale, title: &str) -> bool {
    locale == tact_catalog::CatalogLocale::Zh
        && title
            .chars()
            .any(|ch| ('\u{4e00}'..='\u{9fff}').contains(&ch))
}

fn action_button(
    id: String,
    label: &'static str,
    tone: ButtonTone,
    intent: DesktopIntent,
    cx: &mut Context<DesktopRoot>,
) -> impl IntoElement {
    pill_button(id, label, tone, cx).on_click(cx.listener(move |this, _: &ClickEvent, _, _| {
        this.dispatch(intent.clone());
    }))
}

fn form_action_button(
    id: String,
    label: &'static str,
    action: FormAction,
    cx: &mut Context<DesktopRoot>,
) -> impl IntoElement {
    pill_button(id, label, ButtonTone::Secondary, cx).on_click(cx.listener(
        move |this, _: &ClickEvent, window, cx| {
            this.remember_focus(window, cx);
            this.form_input.update(cx, |input, cx| {
                input.set_value("", window, cx);
            });
            this.open_overlay(Overlay::Form(FormState {
                title: label.into(),
                action: action.clone(),
                field: Some(label.into()),
                required: true,
                choice: None,
            }));
            cx.notify();
        },
    ))
}

fn extension_action(
    id: String,
    label: &'static str,
    intent: DesktopIntent,
    cx: &mut Context<DesktopRoot>,
) -> impl IntoElement {
    div()
        .id(id)
        .role(Role::Button)
        .focusable()
        .tab_stop(true)
        .focus_visible(|style| style.bg(gpui::rgba(0x007aff22)))
        .aria_label(label)
        .cursor_pointer()
        .text_xs()
        .text_color(cx.theme().link)
        .child(label)
        .on_click(cx.listener(move |this, _: &ClickEvent, _, _| {
            this.dispatch(intent.clone());
        }))
}

fn goal_invoke(verb: &'static str, goal_id: &str, text: Option<&str>) -> DesktopIntent {
    let mut tokens = vec![goal_id.to_string()];
    if let Some(text) = text {
        tokens.push(text.to_string());
    }
    DesktopIntent::InvokeCommand {
        id: CommandId::BuiltinPath {
            root: BuiltinCommand::Goal,
            path: vec!["goal", verb],
        },
        args: CommandArguments { tokens },
    }
}

#[cfg(test)]
fn sticky_shortcut(
    label: &'static str,
    tab: InspectorTab,
    cx: &mut Context<DesktopRoot>,
) -> impl IntoElement {
    div()
        .id(SharedString::from(format!("sticky-{label}")))
        .role(Role::Button)
        .focusable()
        .tab_stop(true)
        .focus_visible(|style| style.bg(gpui::rgba(0x007aff22)))
        .aria_label(label)
        .cursor_pointer()
        .text_xs()
        .text_color(cx.theme().link)
        .child(label)
        .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
            this.select_inspector(tab, cx);
            cx.notify();
        }))
}

fn sticky_count(
    label: &'static str,
    count: usize,
    tab: InspectorTab,
    dot: gpui::Hsla,
    active: bool,
    cx: &mut Context<DesktopRoot>,
) -> impl IntoElement {
    let text = format!("{label} {count}");
    let zero = count == 0;
    h_flex()
        .id(SharedString::from(format!("sticky-count-{label}")))
        .role(Role::Button)
        .focusable()
        .tab_stop(true)
        .focus_visible(|style| style.bg(cx.theme().accent))
        .aria_label(text)
        .cursor_pointer()
        .flex_none()
        .items_center()
        .gap(px(5.))
        .h(px(26.))
        .px(px(10.))
        .rounded_full()
        .when(active, |pill| pill.bg(cx.theme().success.opacity(0.14)))
        .when(!active, |pill| {
            pill.hover(|style| style.bg(cx.theme().secondary))
        })
        .when(zero, |pill| pill.opacity(0.62))
        .child(div().flex_none().size(px(5.)).rounded_full().bg(dot))
        .child(
            div()
                .flex_none()
                .text_size(px(12.))
                .text_color(cx.theme().muted_foreground)
                .child(label),
        )
        .child(
            div()
                .flex_none()
                .text_size(px(12.))
                .when(zero, |value| {
                    value
                        .font_weight(gpui::FontWeight::MEDIUM)
                        .text_color(cx.theme().muted_foreground)
                })
                .when(!zero, |value| {
                    value.font_semibold().text_color(if active {
                        cx.theme().success
                    } else {
                        cx.theme().foreground
                    })
                })
                .child(count.to_string()),
        )
        .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
            this.select_inspector(tab, cx);
            cx.notify();
        }))
}

fn prompt_bar_labels(locale: tact_catalog::CatalogLocale) -> PromptBarLabels {
    match locale {
        tact_catalog::CatalogLocale::En => PromptBarLabels {
            placeholder: "Message the agent; use @ mentions or / commands".into(),
            composer: "Prompt composer".into(),
            model_prefix: "Model: ".into(),
            no_models: "No models available".into(),
            available_models: "Available models".into(),
            search_models: "Search models".into(),
            no_matching_models: "No matching models".into(),
            running: "Running; cancel is available".into(),
            ready: "Ready for another prompt".into(),
            failed_prefix: "Failed: ".into(),
            attachments: "Prompt attachments".into(),
            suggestions: "Prompt suggestions".into(),
            follow_ups: "Next prompts".into(),
            attach: "Attach".into(),
            enhance: "Enhance".into(),
            cancel: "Cancel".into(),
            send: "Send".into(),
        },
        tact_catalog::CatalogLocale::Zh => PromptBarLabels {
            placeholder: "向代理发送消息；使用 @ 引用文件或 / 插入命令".into(),
            composer: "提示词编辑器".into(),
            model_prefix: "模型：".into(),
            no_models: "尚未配置模型".into(),
            available_models: "可用模型".into(),
            search_models: "搜索模型".into(),
            no_matching_models: "没有匹配的模型".into(),
            running: "运行中；可取消".into(),
            ready: "可以继续输入".into(),
            failed_prefix: "失败：".into(),
            attachments: "提示词附件".into(),
            suggestions: "提示词建议".into(),
            follow_ups: "下一步".into(),
            attach: "附加".into(),
            enhance: "增强".into(),
            cancel: "取消".into(),
            send: "发送".into(),
        },
    }
}

fn tool_count_label(count: usize, locale: tact_catalog::CatalogLocale) -> String {
    match locale {
        tact_catalog::CatalogLocale::En if count == 1 => "1 tool".into(),
        tact_catalog::CatalogLocale::En => format!("{count} tools"),
        tact_catalog::CatalogLocale::Zh => format!("{count} 个工具"),
    }
}

fn tool_group_title(
    group: &tact_desktop_core::ToolGroupRow,
    locale: tact_catalog::CatalogLocale,
) -> String {
    let tools = group
        .items
        .iter()
        .filter_map(|item| match item {
            ToolGroupItem::Tool(tool) => Some(tool),
            ToolGroupItem::Gate(_) => None,
        })
        .collect::<Vec<_>>();
    let mut parts = vec![tool_count_label(tools.len(), locale)];
    if group.loop_id.value() != u64::MAX {
        parts.push(match locale {
            tact_catalog::CatalogLocale::En => format!("Loop {}", group.loop_id.value() + 1),
            tact_catalog::CatalogLocale::Zh => format!("循环 {}", group.loop_id.value() + 1),
        });
    }
    if !tools.is_empty() {
        // One preview entry per call, except grouped tool families: every tool
        // of one MCP server shares an entry, all task tools share `# Task`, and
        // all background tools share `⚙️ Background`. Listing
        // `mcp__server__search · mcp__server__read` or every `# Task.<id>`
        // spends the header on names that only differ after the family or id;
        // `MCP server ×2` and `# Task ×3` say what the reader needs before
        // deciding to expand.
        let mut entries: Vec<(String, usize)> = Vec::new();
        for tool in &tools {
            let grouped_label = tact_desktop_core::folded_tool_family_label(&tool.name)
                .map(str::to_owned)
                .or_else(|| {
                    tact_desktop_core::mcp_server_name(&tool.name)
                        .map(|server| format!("MCP {server}"))
                });
            if let Some(label) = grouped_label {
                if let Some((_, count)) = entries
                    .iter_mut()
                    .find(|(known, _)| known.as_str() == label.as_str())
                {
                    *count += 1;
                } else {
                    entries.push((label, 1));
                }
            } else {
                let label = if tool.arg_summary.is_empty() {
                    tool.name.to_string()
                } else {
                    // The header is one compact row: a summary that kept its
                    // own line breaks would grow the card to the command's
                    // shape. Join it as a label; the row ellipsizes the rest.
                    format!(
                        "{} {}",
                        tool.name,
                        tact_desktop_core::one_line_summary(&tool.arg_summary)
                    )
                };
                entries.push((label, 1));
            }
        }
        let summary = entries
            .iter()
            .take(2)
            .map(|(label, count)| {
                if *count > 1 {
                    format!("{label} ×{count}")
                } else {
                    label.clone()
                }
            })
            .collect::<Vec<_>>()
            .join(" · ");
        let hidden_calls: usize = entries.iter().skip(2).map(|(_, count)| *count).sum();
        parts.push(if hidden_calls > 0 {
            format!("{summary} +{hidden_calls}")
        } else {
            summary
        });
    }
    let duration_ms = tools
        .iter()
        .filter_map(|tool| tool.duration_ms)
        .sum::<u64>();
    if duration_ms > 0 {
        parts.push(if duration_ms >= 1_000 {
            format!("{:.1}s", duration_ms as f64 / 1_000.0)
        } else {
            format!("{duration_ms} ms")
        });
    }
    parts.join(" · ")
}

fn argument_label(name: &str, locale: tact_catalog::CatalogLocale) -> &'static str {
    match (name, locale) {
        ("objective", tact_catalog::CatalogLocale::Zh) => "目标",
        ("objective", tact_catalog::CatalogLocale::En) => "Objective",
        ("title", tact_catalog::CatalogLocale::Zh) => "标题",
        ("title", tact_catalog::CatalogLocale::En) => "Title",
        ("value", tact_catalog::CatalogLocale::Zh) => "值",
        ("server", tact_catalog::CatalogLocale::Zh) => "服务",
        ("source", tact_catalog::CatalogLocale::Zh) => "来源",
        ("plugin", tact_catalog::CatalogLocale::Zh) => "插件",
        ("marketplace", tact_catalog::CatalogLocale::Zh) => "市场",
        ("prompt", tact_catalog::CatalogLocale::Zh) => "提示词",
        ("name", tact_catalog::CatalogLocale::Zh) => "名称",
        ("command", tact_catalog::CatalogLocale::Zh) => "命令",
        ("url", tact_catalog::CatalogLocale::Zh) => "URL",
        ("text", tact_catalog::CatalogLocale::Zh) => "文本",
        ("server name key=value...", tact_catalog::CatalogLocale::Zh) => {
            "服务器 提示词名 [键=值...]"
        }
        (_, tact_catalog::CatalogLocale::Zh) => "参数",
        ("value", tact_catalog::CatalogLocale::En) => "Value",
        ("source", tact_catalog::CatalogLocale::En) => "Source",
        ("plugin", tact_catalog::CatalogLocale::En) => "Plugin",
        ("marketplace", tact_catalog::CatalogLocale::En) => "Marketplace",
        ("server", tact_catalog::CatalogLocale::En) => "Server",
        ("prompt", tact_catalog::CatalogLocale::En) => "Prompt",
        ("name", tact_catalog::CatalogLocale::En) => "Name",
        ("command", tact_catalog::CatalogLocale::En) => "Command",
        ("url", tact_catalog::CatalogLocale::En) => "URL",
        ("text", tact_catalog::CatalogLocale::En) => "Text",
        ("server name key=value...", tact_catalog::CatalogLocale::En) => {
            "Server, prompt name, key=value..."
        }
        (_, tact_catalog::CatalogLocale::En) => "Parameter",
    }
}

fn command_search_labels(locale: tact_catalog::CatalogLocale) -> CommandSearchLabels {
    match locale {
        tact_catalog::CatalogLocale::En => CommandSearchLabels {
            container: "Command search".into(),
            placeholder: "Search commands".into(),
            empty: "No commands available".into(),
            no_results: "No matching commands".into(),
        },
        tact_catalog::CatalogLocale::Zh => CommandSearchLabels {
            container: "命令搜索".into(),
            placeholder: "搜索命令".into(),
            empty: "暂无可用命令".into(),
            no_results: "没有匹配的命令".into(),
        },
    }
}

fn message_queue_labels(locale: tact_catalog::CatalogLocale) -> MessageQueueLabels {
    match locale {
        tact_catalog::CatalogLocale::En => MessageQueueLabels::default(),
        tact_catalog::CatalogLocale::Zh => MessageQueueLabels {
            clear: "清空队列".into(),
            queued: "排队提示".into(),
            waiting: "条等待".into(),
            queued_item: "排队".into(),
            of: "/".into(),
            move_earlier: "上移".into(),
            move_later: "下移".into(),
            edit: "编辑".into(),
            send_now: "立即发送".into(),
            remove: "移除".into(),
        },
    }
}

/// The hover hint beside an answer action: a small floating label naming what
/// the icon does ("Copy message" / "复制消息"). Fork, Copy and the two thumbs
/// are icon-only, so the hint is the only place the word appears.
struct AnswerActionHint {
    /// The button this hint belongs to (`fork`, `copy`, `feedback-up`,
    /// `feedback-down`); also names the selector a test can look for.
    action: &'static str,
    label: SharedString,
}

impl Render for AnswerActionHint {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let palette = theme::current(cx);
        let selector = format!("answer-action-hint-{}", self.action);
        h_flex()
            .debug_selector(move || selector.clone())
            .flex_none()
            // Same offset gpui-component's own tooltips use, so the hint sits
            // beside the pointer instead of under the glyph it names.
            .m(px(8.))
            .rounded(px(6.))
            .border_1()
            .border_color(palette.border)
            .bg(palette.popover)
            .shadow(theme::floating_shadow(cx))
            .px(px(8.))
            .py(px(4.))
            .text_size(px(11.))
            .text_color(palette.popover_foreground)
            .child(self.label.clone())
    }
}

/// Builds the tooltip view for one answer action. gpui calls this once the
/// pointer has rested on the button long enough to show its hint.
fn answer_action_hint(
    action: &'static str,
    label: SharedString,
) -> impl Fn(&mut Window, &mut App) -> AnyView + 'static {
    move |_, cx| {
        cx.new(|_| AnswerActionHint {
            action,
            label: label.clone(),
        })
        .into()
    }
}

/// The action bar under a finished final answer: Fork, Copy and the two
/// thumbs, side by side at the bottom of the answer, then the answer's clock.
///
/// Modelled on the t3code footer: one quiet row of icon buttons — Fork as a
/// round branch mark, then Copy and the thumbs — followed by a hairline and
/// the time the answer landed. Fork lives here rather than on the header line
/// because branching is something the reader does after reading the answer.
#[allow(clippy::too_many_arguments)]
fn answer_actions(
    row_ordinal: u64,
    message_ordinal: Option<i64>,
    time: Option<Arc<str>>,
    session_id: SessionId,
    markdown: String,
    snapshot: &DesktopSnapshot,
    weak: WeakEntity<DesktopRoot>,
    copied: bool,
    feedback: Option<AnswerFeedback>,
    row_view: Option<WeakEntity<TranscriptRowView>>,
) -> AnyElement {
    let language = snapshot.language;
    let muted = snapshot_row_muted(snapshot);
    let accent = snapshot_accent(snapshot);
    let hairline = snapshot_row_border(snapshot);
    let hover_bg = snapshot_row_border(snapshot);
    let focus_bg = gpui::rgba(0x007aff22);

    // Fork: a round branch button. Only a row that knows its stored message
    // can be cut there; the icon set has no branch glyph, so the mark is the
    // branch character the rest of the shell uses.
    let fork = message_ordinal.map(|upto| {
        let click_weak = weak.clone();
        let fork_session = session_id.clone();
        gpui_base::Button::new(("fork-from-answer", row_ordinal as usize))
            .debug_selector(move || format!("fork-from-answer-{row_ordinal}"))
            .role(Role::Button)
            .aria_label(i18n::text(language, TextKey::ForkFromHere))
            .tooltip(answer_action_hint(
                "fork",
                SharedString::from(i18n::text(language, TextKey::ForkFromHere)),
            ))
            .cursor_pointer()
            .size(px(26.))
            .flex()
            .items_center()
            .justify_center()
            .rounded_full()
            .border_1()
            .border_color(hairline)
            .bg(snapshot_row_surface(snapshot))
            .hover(move |style| style.bg(hover_bg))
            .focus(move |style| style.bg(focus_bg))
            .child(div().text_size(px(12.)).text_color(muted).child("⑂"))
            .on_click(move |_, _, cx| {
                let _ = click_weak.update(cx, |this, cx| {
                    // Fork at this answer: the branch keeps the turn up to and
                    // including it, and drops what followed.
                    this.dispatch(DesktopIntent::ForkSessionAt {
                        session_id: fork_session.clone(),
                        upto_message: upto,
                    });
                    cx.notify();
                });
            })
            .into_any_element()
    });

    let copy_text = markdown;
    let copy_view = row_view.clone();
    let copy_label = SharedString::from(i18n::text(
        language,
        if copied {
            TextKey::Copied
        } else {
            TextKey::CopyMessage
        },
    ));
    let copy = gpui_base::Button::new(("copy-answer", row_ordinal as usize))
        .debug_selector(move || format!("copy-answer-{row_ordinal}"))
        .role(Role::Button)
        .aria_label(copy_label.clone())
        .tooltip(answer_action_hint("copy", copy_label))
        .cursor_pointer()
        .size(px(26.))
        .flex()
        .items_center()
        .justify_center()
        .rounded(px(6.))
        .hover(move |style| style.bg(hover_bg))
        .focus(move |style| style.bg(focus_bg))
        .child(
            Icon::new(if copied {
                IconName::Check
            } else {
                IconName::Copy
            })
            .size(px(13.))
            .text_color(if copied { accent } else { muted }),
        )
        .on_click(move |_, _, cx| {
            cx.write_to_clipboard(gpui::ClipboardItem::new_string(copy_text.clone()));
            let Some(view) = copy_view.as_ref().and_then(|weak| weak.upgrade()) else {
                return;
            };
            view.update(cx, |view, cx| {
                view.copied = true;
                cx.notify();
            });
            let weak = copy_view.clone();
            // The check mark confirms the copy, then settles back to the copy
            // glyph so the bar reads the same the next time it is needed.
            cx.spawn(async move |cx| {
                cx.background_executor().timer(COPY_CONFIRM_DURATION).await;
                if let Some(weak) = weak {
                    let _ = weak.update(cx, |view, cx| {
                        if view.copied {
                            view.copied = false;
                            cx.notify();
                        }
                    });
                }
            })
            .detach();
        });

    let thumb = |kind: AnswerFeedback, on: bool| {
        let icon = match kind {
            AnswerFeedback::Up => IconName::ThumbsUp,
            AnswerFeedback::Down => IconName::ThumbsDown,
        };
        let label = match kind {
            AnswerFeedback::Up => TextKey::Helpful,
            AnswerFeedback::Down => TextKey::NotHelpful,
        };
        let selector = match kind {
            AnswerFeedback::Up => format!("feedback-up-{row_ordinal}"),
            AnswerFeedback::Down => format!("feedback-down-{row_ordinal}"),
        };
        let debug_selector = selector.clone();
        let view_weak = row_view.clone();
        let hint = SharedString::from(i18n::text(language, label));
        let action = match kind {
            AnswerFeedback::Up => "feedback-up",
            AnswerFeedback::Down => "feedback-down",
        };
        gpui_base::Button::new((SharedString::from(selector.clone()), row_ordinal as usize))
            .debug_selector(move || debug_selector.clone())
            .role(Role::Button)
            .aria_label(hint.clone())
            .tooltip(answer_action_hint(action, hint))
            .selected(on)
            .cursor_pointer()
            .size(px(26.))
            .flex()
            .items_center()
            .justify_center()
            .rounded(px(6.))
            .hover(move |style| style.bg(hover_bg))
            .focus(move |style| style.bg(focus_bg))
            .child(
                Icon::new(icon)
                    .size(px(13.))
                    .text_color(if on { accent } else { muted }),
            )
            .on_click(move |_, _, cx| {
                let Some(view) = view_weak.as_ref().and_then(|weak| weak.upgrade()) else {
                    return;
                };
                view.update(cx, |view, cx| {
                    // Clicking the active thumb again clears the mark.
                    view.feedback = if view.feedback == Some(kind) {
                        None
                    } else {
                        Some(kind)
                    };
                    cx.notify();
                });
            })
    };

    h_flex()
        .id(SharedString::from(format!("answer-actions-{row_ordinal}")))
        .debug_selector(move || format!("answer-actions-{row_ordinal}"))
        .role(Role::Toolbar)
        .aria_label(i18n::text(language, TextKey::AssistantResponse))
        .w_full()
        .min_w(px(0.))
        .items_center()
        .gap(px(6.))
        .pt(px(4.))
        .children(fork)
        .child(copy)
        .child(thumb(
            AnswerFeedback::Up,
            feedback == Some(AnswerFeedback::Up),
        ))
        .child(thumb(
            AnswerFeedback::Down,
            feedback == Some(AnswerFeedback::Down),
        ))
        .when(time.is_some(), |bar| {
            bar.child(
                div()
                    .flex_none()
                    .h(px(12.))
                    .w(px(1.))
                    .ml(px(2.))
                    .bg(hairline),
            )
        })
        .when_some(time, |bar, time| {
            bar.child(
                div()
                    .flex_none()
                    .font_family(theme::MONO_FONT_FAMILY)
                    .text_size(px(10.))
                    .text_color(muted)
                    .child(time.to_string()),
            )
        })
        .into_any_element()
}

fn thinking_labels(locale: tact_catalog::CatalogLocale) -> ThinkingLabels {
    match locale {
        tact_catalog::CatalogLocale::En => ThinkingLabels::default(),
        tact_catalog::CatalogLocale::Zh => ThinkingLabels {
            thinking: "正在思考…".into(),
            stopped: "思考已停止".into(),
            thought_for_prefix: "思考了 ".into(),
            seconds_suffix: " 秒".into(),
            thoughts: "思考".into(),
            step_running: "进行中".into(),
            step_done: "完成".into(),
        },
    }
}

fn tool_call_labels(locale: tact_catalog::CatalogLocale) -> ToolCallLabels {
    match locale {
        tact_catalog::CatalogLocale::En => ToolCallLabels::default(),
        tact_catalog::CatalogLocale::Zh => ToolCallLabels {
            input: "输入".into(),
            output: "输出".into(),
            approval: "审批".into(),
            waiting: "此调用正在等待你的决定".into(),
            allow: "允许".into(),
            deny: "拒绝".into(),
            needs_approval: "需要审批".into(),
            denied: "已拒绝".into(),
            awaiting_approval: "等待审批".into(),
            pending: "待处理".into(),
            running: "运行中".into(),
            completed: "已完成".into(),
            failed: "失败".into(),
            cancelled: "已取消".into(),
            unknown: "状态未知".into(),
        },
    }
}

/// Per-row rendering context that the row's own data cannot answer.
///
/// Grouped so the element builder keeps one argument per independent decision
/// instead of growing a boolean tail (`read_only`, focus, expansion, yield).
#[derive(Clone)]
struct RowViewState<'a> {
    read_only: bool,
    /// Focus handle for the first action of this row's pending gate.
    gate_focus: Option<&'a gpui::FocusHandle>,
    /// Inline expansion state for a thinking row.
    thinking_open: bool,
    /// This row is a plan card that yields to the run's tool group.
    plan_yields: bool,
    /// Copy was pressed on this row's answer and the check mark is showing.
    copied: bool,
    /// The reader's thumbs on this row's answer, if any.
    feedback: Option<AnswerFeedback>,
    /// The row view itself, so its answer actions can flip the marks above.
    row_view: Option<WeakEntity<TranscriptRowView>>,
}

fn transcript_row_element(
    row: &TranscriptRow,
    snapshot: &DesktopSnapshot,
    weak: WeakEntity<DesktopRoot>,
    assistant_selection: Option<Entity<SelectionActions>>,
    state: RowViewState<'_>,
) -> AnyElement {
    let RowViewState {
        read_only,
        gate_focus,
        thinking_open,
        plan_yields,
        copied,
        feedback,
        row_view,
    } = state;
    let session_id = snapshot
        .session
        .id
        .clone()
        .unwrap_or_else(|| SessionId(format!("epoch-{}", snapshot.session.epoch.0)));
    if !crate::ui::transcript::visible_row(row, snapshot) {
        return div().into_any_element();
    }
    let id = row.ordinal;
    let row_id = row.id;
    let content = match &row.body {
        RowBody::User(user) => h_flex()
            .id(SharedString::from(format!("row-user-{id}")))
            .debug_selector(move || format!("transcript-row-user-{id}"))
            .role(Role::Article)
            .aria_label(i18n::text(snapshot.language, TextKey::UserMessage))
            .w_full()
            .min_w_0()
            .items_start()
            // The reader's own words sit on the right, like a chat bubble;
            // the mark moves to the trailing edge with them.
            .justify_end()
            .gap_3()
            // Keep the trailing mark clear of the scrollbar.
            .py(px(18.))
            .pr(px(10.))
            .child(
                v_flex()
                    .flex_1()
                    .max_w(px(620.))
                    .min_w_0()
                    .items_end()
                    .gap_1()
                    .child(
                        h_flex().items_baseline().gap(px(7.)).child(
                            div()
                                .text_size(px(11.))
                                .font_semibold()
                                .text_color(snapshot_ink(snapshot))
                                .child(i18n::text(snapshot.language, TextKey::You)),
                        ),
                    )
                    .child(
                        div()
                            .id(SharedString::from(format!("user-message-{id}")))
                            .debug_selector(move || format!("user-message-{id}"))
                            .min_w_0()
                            .rounded(px(12.))
                            .border_1()
                            .border_color(snapshot_row_border(snapshot))
                            .bg(snapshot_row_surface(snapshot))
                            .px(px(14.))
                            .py(px(10.))
                            .text_sm()
                            .child(TextView::markdown(
                                format!("user-{id}"),
                                user.text.to_string(),
                            )),
                    )
                    .when(!user.attachments.is_empty(), |row| {
                        row.child(
                            AttachmentStrip::new(format!("user-attachments-{id}"))
                                .label(i18n::text(snapshot.language, TextKey::Attachment))
                                .items(user.attachments.iter().map(|path| {
                                    let mut item = AttachmentItem::new(
                                        path.display().to_string(),
                                        path.file_name().and_then(|name| name.to_str()).unwrap_or(
                                            i18n::text(snapshot.language, TextKey::Attachment),
                                        ),
                                    );
                                    if is_image_path(path) {
                                        item = item.image(path.clone());
                                    }
                                    item.size_bytes(
                                        std::fs::metadata(path)
                                            .map(|metadata| metadata.len())
                                            .unwrap_or(0),
                                    )
                                })),
                        )
                    })
                    .child(
                        h_flex()
                            .items_center()
                            .mt(px(4.))
                            .gap(px(8.))
                            .when_some(row.time.clone(), |line, time| {
                                line.child(
                                    div()
                                        .debug_selector(move || format!("user-time-{id}"))
                                        .text_size(px(10.))
                                        .font_family(theme::MONO_FONT_FAMILY)
                                        .text_color(snapshot_row_muted(snapshot))
                                        .child(time.to_string()),
                                )
                            })
                            .child(
                                gpui_base::Button::new(("copy-user", id))
                                    .debug_selector(move || format!("copy-user-{id}"))
                                    .role(Role::Button)
                                    .aria_label(i18n::text(snapshot.language, TextKey::CopyMessage))
                                    .cursor_pointer()
                                    .rounded(px(4.))
                                    .p(px(3.))
                                    .focus(|style| style.bg(gpui::rgba(0x007aff22)))
                                    .hover(|style| style.bg(snapshot_row_border(snapshot)))
                                    .child(
                                        Icon::new(IconName::Copy)
                                            .xsmall()
                                            .text_color(snapshot_row_muted(snapshot)),
                                    )
                                    .on_click({
                                        let text = user.text.to_string();
                                        move |_, _, cx| {
                                            cx.write_to_clipboard(gpui::ClipboardItem::new_string(
                                                text.clone(),
                                            ));
                                        }
                                    }),
                            ),
                    ),
            )
            .child(
                div()
                    .flex_none()
                    .size(px(28.))
                    .rounded(px(8.))
                    .bg(snapshot_ink(snapshot))
                    .text_size(px(10.))
                    .font_family(theme::MONO_FONT_FAMILY)
                    .font_semibold()
                    .text_color(snapshot_canvas(snapshot))
                    .flex()
                    .items_center()
                    .justify_center()
                    .child(local_user_initials()),
            )
            .into_any_element(),
        RowBody::Assistant(assistant) => {
            let display_markdown =
                assistant_display_markdown(&assistant.markdown, snapshot.project.root.as_deref());
            let diagrams: Vec<mermaid::Diagram> = mermaid::blocks(&assistant.markdown)
                .iter()
                .filter_map(|source| mermaid::parse(source))
                .collect();
            let content = streamed_text(&display_markdown, assistant.status, snapshot.language);
            let body = match (assistant.status, assistant_selection) {
                (RowStatus::Running, _) | (_, None) => {
                    StreamingText::new(format!("assistant-{id}"), &content)
                        .label(i18n::text(snapshot.language, TextKey::AssistantResponse))
                        .into_any_element()
                }
                (_, Some(selection)) => selection.into_any_element(),
            };
            let is_final_answer = matches!(assistant.phase, Some(MessagePhase::FinalAnswer));
            let message_ordinal = row.message_ordinal;
            let answer_time = row.time.clone();
            h_flex()
                .id(SharedString::from(format!("row-assistant-{id}")))
                .debug_selector(move || format!("transcript-row-assistant-{id}"))
                .role(Role::Article)
                .aria_label(i18n::text(snapshot.language, TextKey::AssistantResponse))
                .items_start()
                .gap_3()
                .py_3()
                .child(
                    div()
                        .flex_none()
                        .size(px(28.))
                        .rounded(px(8.))
                        .bg(snapshot_row_surface(snapshot))
                        .border_1()
                        .border_color(snapshot_row_border(snapshot))
                        .text_color(snapshot_accent(snapshot))
                        .text_size(px(16.))
                        .font_family(theme::DISPLAY_FONT_FAMILY)
                        .flex()
                        .items_center()
                        .justify_center()
                        .child("T"),
                )
                .child(
                    v_flex()
                        .flex_1()
                        .min_w_0()
                        .gap_2()
                        .child(
                            h_flex()
                                .items_baseline()
                                .gap(px(7.))
                                .child(
                                    div()
                                        .text_size(px(11.))
                                        .font_semibold()
                                        .text_color(snapshot_ink(snapshot))
                                        .child("Tact"),
                                )
                                .when_some(row.time.clone(), |line, time| {
                                    line.child(
                                        div()
                                            .text_size(px(10.))
                                            .font_family(theme::MONO_FONT_FAMILY)
                                            .text_color(snapshot_row_muted(snapshot))
                                            .child(time.to_string()),
                                    )
                                })
                                .child(
                                    div()
                                        .text_size(px(10.))
                                        .font_family(theme::MONO_FONT_FAMILY)
                                        .text_color(snapshot_row_muted(snapshot))
                                        .child(format!(
                                            "· {}",
                                            i18n::text(snapshot.language, TextKey::Assistant)
                                        )),
                                ),
                        )
                        .child(body)
                        .when(!diagrams.is_empty(), |row| {
                            let mut row = row;
                            for (index, diagram) in diagrams.iter().enumerate() {
                                row = row.child(mermaid::element(
                                    format!("assistant-mermaid-{id}-{index}"),
                                    diagram,
                                    snapshot.appearance == Appearance::Dark,
                                ));
                            }
                            row
                        })
                        // The answer's own actions sit at the bottom of the
                        // answer: Fork to branch from here, then Copy and the
                        // two thumbs side by side.
                        .when(
                            !read_only
                                && is_final_answer
                                && matches!(assistant.status, RowStatus::Success),
                            |row| {
                                row.child(answer_actions(
                                    id,
                                    message_ordinal,
                                    answer_time.clone(),
                                    session_id.clone(),
                                    assistant.markdown.to_string(),
                                    snapshot,
                                    weak.clone(),
                                    copied,
                                    feedback,
                                    row_view.clone(),
                                ))
                            },
                        )
                        .when(!read_only && !assistant.suggestions.is_empty(), |row| {
                            let suggestions = assistant.suggestions.clone();
                            let weak = weak.clone();
                            row.child(
                                Suggestions::new(format!("suggestions-{id}"))
                                    .label(i18n::text(snapshot.language, TextKey::Suggestions))
                                    .items(assistant.suggestions.iter().enumerate().map(
                                        |(index, suggestion)| {
                                            Suggestion::new(
                                                index.to_string(),
                                                suggestion.to_string(),
                                            )
                                        },
                                    ))
                                    .on_event(move |event, window, cx| {
                                        let SuggestionsEvent::Selected { id } = event;
                                        let Some(suggestion) = id
                                            .parse::<usize>()
                                            .ok()
                                            .and_then(|index| suggestions.get(index))
                                        else {
                                            return;
                                        };
                                        let suggestion = suggestion.to_string();
                                        let _ = weak.update(cx, |this, cx| {
                                            this.prompt.update(cx, |prompt, cx| {
                                                prompt.set_draft(suggestion, window, cx);
                                                prompt.focus(window, cx);
                                            });
                                            cx.notify();
                                        });
                                    }),
                            )
                        }),
                )
                .into_any_element()
        }
        RowBody::Plan(plan) => {
            // A plan made only of tool calls would draw every command twice:
            // once here and once in the execution group below. The tool rows
            // carry the status, output and disclosure, so the plan card yields
            // when every step is already represented in this run. The layout
            // pass decides that once per row instead of rescanning here.
            if plan_yields {
                return div().into_any_element();
            }
            let steps = plan.steps.iter().enumerate().map(|(index, step)| {
                let tone = match step.status {
                    RowStatus::Failed => snapshot_theme_danger(snapshot),
                    RowStatus::Pending | RowStatus::Cancelled => snapshot_row_muted(snapshot),
                    _ => snapshot_ink(snapshot),
                };
                // The design marks state in the first column — a check for a
                // done step, a ringed dot for the running one — and keeps the
                // ordinal at the row's right edge.
                let mark = match step.status {
                    RowStatus::Success | RowStatus::Resolved => div()
                        .flex_none()
                        .size(px(17.))
                        .rounded_full()
                        .border_1()
                        .border_color(snapshot_theme_primary(snapshot))
                        .bg(snapshot_theme_primary(snapshot).opacity(0.12))
                        .flex()
                        .items_center()
                        .justify_center()
                        .child(
                            Icon::new(IconName::Check)
                                .size(px(10.))
                                .text_color(snapshot_theme_primary(snapshot)),
                        ),
                    RowStatus::Running => div()
                        .flex_none()
                        .size(px(17.))
                        .rounded_full()
                        .border_1()
                        .border_color(snapshot_theme_primary(snapshot))
                        .flex()
                        .items_center()
                        .justify_center()
                        .child(
                            div()
                                .size(px(5.))
                                .rounded_full()
                                .bg(snapshot_theme_primary(snapshot)),
                        ),
                    RowStatus::Failed => div()
                        .flex_none()
                        .size(px(17.))
                        .rounded_full()
                        .border_1()
                        .border_color(snapshot_theme_danger(snapshot))
                        .bg(snapshot_theme_danger(snapshot).opacity(0.12)),
                    _ => div()
                        .flex_none()
                        .size(px(17.))
                        .rounded_full()
                        .border_1()
                        .border_color(snapshot_row_border(snapshot)),
                };
                h_flex()
                    .w_full()
                    .items_center()
                    .gap(px(9.))
                    .px(px(17.))
                    .min_h(px(38.))
                    .when(index + 1 < plan.steps.len(), |row| {
                        row.border_b_1().border_color(snapshot_row_border(snapshot))
                    })
                    .child(mark)
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .text_size(px(12.))
                            .text_color(tone)
                            .child(step.label.to_string()),
                    )
                    .when_some(step.detail.clone(), |row, detail| {
                        row.child(
                            div()
                                .flex_none()
                                .text_size(px(10.))
                                .font_family(theme::MONO_FONT_FAMILY)
                                .text_color(snapshot_row_muted(snapshot))
                                .child(detail.to_string()),
                        )
                    })
                    .child(
                        div()
                            .flex_none()
                            .w(px(22.))
                            .text_right()
                            .text_size(px(10.))
                            .font_family(theme::MONO_FONT_FAMILY)
                            .text_color(snapshot_row_muted(snapshot))
                            .child(format!("{:02}", index + 1)),
                    )
            });
            let executing = plan
                .steps
                .iter()
                .any(|step| matches!(step.status, RowStatus::Running | RowStatus::Pending));
            v_flex()
                .id(SharedString::from(format!("row-plan-{id}")))
                .debug_selector(move || format!("transcript-row-plan-{id}"))
                .role(Role::Group)
                .gap(px(0.))
                .rounded(px(12.))
                .border_1()
                .border_color(snapshot_row_border(snapshot))
                .bg(snapshot_row_surface(snapshot))
                .shadow_sm()
                .overflow_hidden()
                .child(
                    v_flex()
                        .gap(px(3.))
                        .px(px(17.))
                        .pt(px(16.))
                        .pb(px(13.))
                        .border_b_1()
                        .border_color(snapshot_row_border(snapshot))
                        .child(
                            h_flex()
                                .justify_between()
                                .items_center()
                                .child(
                                    div()
                                        .text_size(px(10.))
                                        .font_family(theme::MONO_FONT_FAMILY)
                                        .text_color(snapshot_row_muted(snapshot))
                                        .child(plan_step_label(
                                            plan.steps.len(),
                                            snapshot.language,
                                        )),
                                )
                                .child(
                                    h_flex()
                                        .gap(px(5.))
                                        .items_center()
                                        .rounded_full()
                                        .bg(snapshot_theme_success(snapshot).opacity(0.14))
                                        .px(px(7.))
                                        .py(px(2.))
                                        .child(
                                            div()
                                                .size(px(5.))
                                                .rounded_full()
                                                .bg(snapshot_theme_success(snapshot)),
                                        )
                                        .child(
                                            div()
                                                .text_size(px(10.))
                                                .font_family(theme::MONO_FONT_FAMILY)
                                                .text_color(snapshot_theme_success(snapshot))
                                                .child(plan_status_label(
                                                    executing,
                                                    snapshot.language,
                                                )),
                                        ),
                                ),
                        )
                        .child(
                            div()
                                .text_size(px(19.))
                                .font_semibold()
                                .child(plan.title.to_string()),
                        ),
                )
                .child(v_flex().children(steps))
                .into_any_element()
        }
        RowBody::Thinking(thinking) => {
            let reader_weak = weak.clone();
            v_flex()
                .id(SharedString::from(format!("row-thinking-{id}")))
                .debug_selector(move || format!("transcript-row-thinking-{id}"))
                .child(
                    Thinking::new(format!("thinking-{id}"), thinking.markdown.to_string())
                        .status(thinking.status)
                        .duration_ms(thinking.duration_ms)
                        .labels(thinking_labels(snapshot.language))
                        // The trace expands in place. It opens on its own
                        // while reasoning runs and afterwards stays where the
                        // reader left it; no reader overlay is involved.
                        .open(
                            thinking_open
                                || matches!(
                                    thinking.status,
                                    RowStatus::Running | RowStatus::Pending
                                ),
                        )
                        .on_event(move |event, _, cx| {
                            let ThinkingEvent::Toggled { open, .. } = event;
                            let open = *open;
                            let thinking_session = session_id.clone();
                            let _ = reader_weak.update(cx, |this, cx| {
                                this.transcript_cache.set_thinking_expanded(
                                    &thinking_session,
                                    row_id,
                                    open,
                                );
                                this.transcript_cache.mark_dirty(row_id);
                                cx.notify();
                            });
                        }),
                )
                .into_any_element()
        }
        RowBody::ToolGroup(group) => {
            let tool_count = group
                .items
                .iter()
                .filter(|item| matches!(item, ToolGroupItem::Tool(_)))
                .count();
            let mut gate_focus_used = false;
            let tools = group
                .items
                .iter()
                .map(|item| {
                    let preview = match item {
                        ToolGroupItem::Gate(gate) => gate_tool_preview(group, gate),
                        ToolGroupItem::Tool(_) => None,
                    };
                    // A group owns one focus handle; only the first gate in
                    // it can claim it, or two elements would track one handle.
                    let item_focus = if matches!(item, ToolGroupItem::Gate(_)) && !gate_focus_used {
                        gate_focus_used = true;
                        gate_focus
                    } else {
                        None
                    };
                    tool_group_item_element(
                        item,
                        row.id,
                        snapshot,
                        weak.clone(),
                        read_only,
                        preview,
                        item_focus,
                    )
                })
                .collect::<Vec<_>>();
            let group_id = row.id;
            let group_weak = weak.clone();
            let active = matches!(group.status(), RowStatus::Running | RowStatus::Pending);
            let quiet = group.items.len() == 1 && group.collapsed && !active;
            div()
                .debug_selector(move || format!("transcript-row-tool-group-{id}"))
                // The design makes the group the card: one border, one
                // radius, and the calls as rows inside it.
                .w_full()
                .min_w_0()
                .when(quiet, |card| card.rounded(px(6.)))
                .when(!quiet, |card| {
                    card.rounded(px(12.))
                        .border_1()
                        .border_color(snapshot_row_border(snapshot))
                        .bg(snapshot_row_surface(snapshot))
                        .shadow_sm()
                        .overflow_hidden()
                })
                .child(
                    ToolGroup::new(format!("tool-group-{id}"))
                        .title(tool_group_title(group, snapshot.language))
                        .count(tool_count)
                        .compact()
                        .quiet(quiet)
                        .active(active)
                        .open(!group.collapsed)
                        .on_event(move |event, _, cx| {
                            if matches!(event, ToolGroupEvent::Toggled { .. }) {
                                let _ = group_weak.update(cx, |this, _| {
                                    this.dispatch(DesktopIntent::ToggleGroup { id: group_id });
                                });
                            }
                        })
                        .children(tools),
                )
                .into_any_element()
        }
        RowBody::Diff(diff) => {
            let rendered = DiffFile::from_unified(&diff.patch)
                .into_iter()
                .next()
                .map(|file| {
                    CodeDiff::new(format!("diff-{id}"), &file)
                        .open(true)
                        .into_any_element()
                })
                .unwrap_or_else(|| {
                    CodeBlock::new(format!("diff-{id}"), diff.patch.clone())
                        .language("diff")
                        .into_any_element()
                });
            v_flex()
                .id(SharedString::from(format!("row-diff-{id}")))
                .debug_selector(move || format!("transcript-row-diff-{id}"))
                .role(Role::Region)
                .aria_label(i18n::text(snapshot.language, TextKey::Diff))
                .gap_1()
                .child(
                    div().text_xs().child(
                        diff.path
                            .as_deref()
                            .unwrap_or(i18n::text(snapshot.language, TextKey::Diff))
                            .to_string(),
                    ),
                )
                .child(rendered)
                .child(
                    div()
                        .id(SharedString::from(format!("open-diff-{id}")))
                        .role(Role::Button)
                        .focusable()
                        .tab_stop(true)
                        .focus_visible(|style| style.bg(gpui::rgba(0x007aff22)))
                        .aria_label(i18n::text(snapshot.language, TextKey::OpenDiff))
                        .cursor_pointer()
                        .text_xs()
                        .child(i18n::text(snapshot.language, TextKey::OpenDiff))
                        .on_click({
                            let weak = weak.clone();
                            move |_, window, cx| {
                                let _ = weak.update(cx, |this, cx| {
                                    this.remember_focus(window, cx);
                                    this.open_transcript_reader(ReaderRef::Diff(row_id), cx);
                                });
                            }
                        }),
                )
                .into_any_element()
        }
        RowBody::Gate(gate) => div()
            .debug_selector(move || format!("transcript-row-gate-{id}"))
            .child(gate_element(
                gate, snapshot, weak, read_only, None, gate_focus,
            ))
            .into_any_element(),
        RowBody::Notice(notice) => div()
            .id(SharedString::from(format!("row-notice-{id}")))
            .debug_selector(move || format!("transcript-row-notice-{id}"))
            .role(Role::Status)
            .p_1()
            .text_sm()
            .child(notice.text.to_string())
            .into_any_element(),
        RowBody::HookContext(context) => {
            let source = context
                .source
                .as_deref()
                .unwrap_or(i18n::text(snapshot.language, TextKey::Hooks));
            let title = hook_context_title(&context.markdown, source);
            let summary = hook_context_summary(&context.markdown, &title);
            let reader_weak = weak.clone();
            let reader_row = row_id;
            let primary = snapshot_theme_primary(snapshot);
            let aria_label = if title == source {
                source.to_string()
            } else {
                format!("{source} · {title}")
            };
            h_flex()
                .id(SharedString::from(format!("row-hook-context-{id}")))
                .debug_selector(move || format!("transcript-row-hook-context-{id}"))
                .role(Role::Button)
                .aria_label(aria_label)
                .when(!summary.is_empty(), |card| {
                    card.aria_description(summary.clone())
                })
                .focusable()
                .tab_stop(true)
                .focus_visible(|style| style.border_color(primary))
                .cursor_pointer()
                .w_full()
                .min_w_0()
                .items_center()
                .gap_3()
                .rounded(px(10.))
                .border_1()
                .border_color(snapshot_row_border(snapshot))
                .bg(snapshot_row_background(snapshot))
                .px_3()
                .py_2()
                .hover(|style| style.border_color(primary.opacity(0.45)))
                .on_click(move |_, window, cx| {
                    let _ = reader_weak.update(cx, |this, cx| {
                        if let Some((title, markdown)) = this.hook_context_reader(reader_row) {
                            this.remember_focus(window, cx);
                            this.open_overlay(Overlay::Reader(ReaderState::new(title, markdown)));
                            cx.notify();
                        }
                    });
                })
                .child(
                    div()
                        .flex_none()
                        .size(px(28.))
                        .rounded(px(8.))
                        .bg(primary.opacity(0.12))
                        .flex()
                        .items_center()
                        .justify_center()
                        .child(Icon::new(IconName::BookOpen).xsmall().text_color(primary)),
                )
                .child(
                    v_flex()
                        .flex_1()
                        .min_w_0()
                        .gap_0p5()
                        .child(
                            h_flex()
                                .min_w_0()
                                .items_center()
                                .gap_2()
                                .child(
                                    div()
                                        .flex_none()
                                        .max_w(px(220.))
                                        .truncate()
                                        .font_family(theme::MONO_FONT_FAMILY)
                                        .text_size(px(10.))
                                        .text_color(snapshot_row_muted(snapshot))
                                        .child(source.to_string()),
                                )
                                .when(title != source, |line| {
                                    line.child(
                                        div()
                                            .min_w_0()
                                            .truncate()
                                            .text_sm()
                                            .font_semibold()
                                            .child(title),
                                    )
                                }),
                        )
                        .when(!summary.is_empty(), |body| {
                            body.child(
                                div()
                                    .text_xs()
                                    .text_color(snapshot_row_muted(snapshot))
                                    .line_clamp(2)
                                    .child(summary),
                            )
                        }),
                )
                .child(
                    h_flex()
                        .flex_none()
                        .items_center()
                        .gap_1()
                        .text_xs()
                        .text_color(primary)
                        .child(i18n::text(snapshot.language, TextKey::Open))
                        .child(Icon::new(IconName::ExternalLink).xsmall()),
                )
                .into_any_element()
        }
        RowBody::HookStatus(status) => div()
            .id(SharedString::from(format!("row-hook-status-{id}")))
            .debug_selector(move || format!("transcript-row-hook-status-{id}"))
            .role(Role::Status)
            .text_xs()
            .child(format!(
                "{} · {}{}",
                status
                    .source
                    .as_deref()
                    .unwrap_or(i18n::text(snapshot.language, TextKey::Hooks)),
                status.message,
                status
                    .elapsed_ms
                    .map(|elapsed| format!(" · {elapsed} ms"))
                    .unwrap_or_default()
            ))
            .into_any_element(),
        RowBody::Error(error) => v_flex()
            .id(SharedString::from(format!("row-error-{id}")))
            .debug_selector(move || format!("transcript-row-error-{id}"))
            .role(Role::Alert)
            .gap_1()
            .border_1()
            .rounded_md()
            .p_2()
            .child(
                div()
                    .font_semibold()
                    .child(i18n::text(snapshot.language, TextKey::Error)),
            )
            .child(TextView::markdown(
                format!("error-{id}"),
                error.message.to_string(),
            ))
            .when(!read_only && error.retryable, |card| {
                card.child(
                    div()
                        .id(SharedString::from(format!("retry-error-{id}")))
                        .debug_selector(move || format!("retry-error-{id}"))
                        .role(Role::Button)
                        .focusable()
                        .tab_stop(true)
                        .focus_visible(|style| style.bg(gpui::rgba(0x007aff22)))
                        .aria_label(i18n::text(snapshot.language, TextKey::TryAgain))
                        .text_xs()
                        .text_color(gpui::blue())
                        .cursor_pointer()
                        .child(i18n::text(snapshot.language, TextKey::TryAgain))
                        .on_click({
                            let weak = weak.clone();
                            move |_, _, cx| {
                                let _ = weak.update(cx, |this, _| {
                                    // A cut-short turn, not a dead host: the
                                    // run may have left a command running or
                                    // half-applied, so continue it with the
                                    // protocol's evidence-first prompt instead
                                    // of restarting the session, which would
                                    // throw away the context that prompt is
                                    // asking about.
                                    this.dispatch(DesktopIntent::Submit(Submission {
                                        text: TRY_AGAIN_PROMPT.to_string(),
                                        attachments: Vec::new(),
                                        model: None,
                                        permission_mode: None,
                                    }));
                                });
                            }
                        }),
                )
            })
            .into_any_element(),
    };
    // User and assistant rows draw their own avatar in the first column; every
    // other row is content that belongs to that column and starts where the
    // message text does. Without this inset a plan card runs the full column
    // while the answer above it is indented, which is the misalignment the
    // design's row grid exists to prevent.
    let avatar_gutter = row_starts_at_message_column(&row.body);
    v_flex()
        .id(SharedString::from(format!("row-a11y-{id}")))
        .role(crate::ui::transcript_row::accessibility_role(row))
        .aria_label(crate::ui::transcript_row::accessibility_label(
            row,
            snapshot.language,
        ))
        .child(
            h_flex()
                .w_full()
                .min_w_0()
                .items_stretch()
                .when(avatar_gutter, |line| {
                    line.child(transcript_gutter(row, snapshot))
                })
                .child(div().flex_1().min_w_0().child(content)),
        )
        .into_any_element()
}

/// The decorative mark in the avatar column for rows without an avatar.
///
/// The design keeps the column: a thinking row carries `∴` and a tool group
/// its vertical rail and knot. A gate draws its own signal inside its card.
fn transcript_gutter(row: &TranscriptRow, snapshot: &DesktopSnapshot) -> AnyElement {
    let mark = match &row.body {
        RowBody::Thinking(_) => Some(
            div()
                .size(px(28.))
                .flex()
                .items_center()
                .justify_center()
                .text_size(px(16.))
                .text_color(snapshot_row_muted(snapshot))
                .child("∴"),
        ),
        RowBody::ToolGroup(_) => Some(
            v_flex()
                .w(px(28.))
                .items_center()
                .pt(px(5.))
                .child(
                    div()
                        .size(px(6.))
                        .rounded_full()
                        .border_1()
                        .border_color(snapshot_row_border(snapshot))
                        .bg(snapshot_row_surface(snapshot)),
                )
                .child(div().w(px(1.)).flex_1().bg(snapshot_row_border(snapshot))),
        ),
        RowBody::Gate(_) => None,
        _ => None,
    };
    h_flex()
        .flex_none()
        .w(px(40.))
        .when_some(mark, |gutter, mark| gutter.child(mark))
        .into_any_element()
}

/// The command a gate is asking about, when the group also holds its tool.
///
/// The design repeats the command inside the permission card; the tool row is
/// the only place the desktop transcript carries it.
fn gate_tool_preview(
    group: &tact_desktop_core::ToolGroupRow,
    gate: &GateCard,
) -> Option<SharedString> {
    let tool_id = match &gate.origin {
        tact_desktop_core::GateOrigin::Tool { tool_id } => Some(&**tool_id),
        tact_desktop_core::GateOrigin::Subagent {
            tool_id: Some(tool_id),
            ..
        } => Some(&**tool_id),
        _ => None,
    }?;
    group.items.iter().find_map(|item| match item {
        ToolGroupItem::Tool(tool) if &*tool.tool_id == tool_id => Some(SharedString::from(
            tool.arg_full.as_deref().unwrap_or(&*tool.arg_summary),
        )),
        _ => None,
    })
}

/// The first line of a gate prompt.
///
/// Command prompts embed the whole script after the first line; the preview
/// block and the Review surface carry the rest, so a prompt row never grows
/// with the command it quotes.
fn gate_prompt_line(prompt: &str) -> &str {
    prompt.lines().next().unwrap_or_default().trim()
}

/// The command a gate prompt quotes in backticks, when the group has no tool
/// to borrow it from.
fn gate_prompt_command(prompt: &str) -> Option<SharedString> {
    let start = prompt.find('`')?;
    let rest = &prompt[start + 1..];
    let end = rest.find('`')?;
    (!rest[..end].trim().is_empty()).then(|| SharedString::from(rest[..end].trim()))
}

/// The tool that raised a gate, when the gate carries a tool identity.
fn tool_name_for_id<'a>(
    view: &'a tact_desktop_core::TranscriptView,
    tool_id: &str,
) -> Option<&'a str> {
    let mut found = None;
    for row in view.iter() {
        let RowBody::ToolGroup(group) = &row.body else {
            continue;
        };
        for item in group.items.iter() {
            if let ToolGroupItem::Tool(tool) = item
                && tool.tool_id.as_ref() == tool_id
            {
                found = Some(tool.name.as_ref());
            }
        }
    }
    found
}

fn gate_tool_name<'a>(snapshot: &'a DesktopSnapshot, gate: &GateCard) -> Option<&'a str> {
    match &gate.origin {
        tact_desktop_core::GateOrigin::Tool { tool_id } => {
            tool_name_for_id(&snapshot.transcript, tool_id)
        }
        tact_desktop_core::GateOrigin::Subagent {
            child_id,
            tool_id: Some(tool_id),
        } => {
            // A child tool lives in the spawn card's nested transcript, not in
            // the parent's top-level rows.
            let mut found = None;
            for row in snapshot.transcript.iter() {
                let RowBody::ToolGroup(group) = &row.body else {
                    continue;
                };
                for item in group.items.iter() {
                    let ToolGroupItem::Tool(spawn) = item else {
                        continue;
                    };
                    if spawn.meta.subagent_id.as_deref() == Some(child_id.as_ref())
                        && let Some(nested) = &spawn.subagent
                        && let Some(name) = tool_name_for_id(nested, tool_id)
                    {
                        found = Some(name);
                    }
                }
            }
            found
        }
        _ => None,
    }
}

/// Help text under a gate title. A command, a question, and a subagent are
/// different promises; the command wording must not leak onto the others.
fn gate_description(
    locale: tact_catalog::CatalogLocale,
    tool_name: Option<&str>,
) -> Option<&'static str> {
    match tool_name {
        Some("bash" | "worktree_run" | "background_run") => Some(match locale {
            tact_catalog::CatalogLocale::En => {
                "This command runs in the current worktree and may write files."
            }
            tact_catalog::CatalogLocale::Zh => "该命令会在当前工作树中运行，并可能写入文件。",
        }),
        Some("ask_user") => Some(match locale {
            tact_catalog::CatalogLocale::En => {
                "This asks you a question and waits for your answer."
            }
            tact_catalog::CatalogLocale::Zh => "这会向你提问，并等待你的回答。",
        }),
        Some("spawn_subagent") => Some(match locale {
            tact_catalog::CatalogLocale::En => "This runs a subagent in its own session.",
            tact_catalog::CatalogLocale::Zh => "这会在独立会话中运行一个子代理。",
        }),
        _ => None,
    }
}

fn tool_group_item_element(
    item: &ToolGroupItem,
    group_id: RowId,
    snapshot: &DesktopSnapshot,
    weak: WeakEntity<DesktopRoot>,
    read_only: bool,
    preview: Option<SharedString>,
    gate_focus: Option<&gpui::FocusHandle>,
) -> AnyElement {
    match item {
        ToolGroupItem::Gate(gate) => {
            gate_element(gate, snapshot, weak, read_only, preview, gate_focus)
        }
        ToolGroupItem::Tool(tool) => tool_row_element(tool, group_id, snapshot.language, weak),
    }
}

/// Runner-style tools (bash and friends) whose output gets the dedicated
/// tool-output modal rather than the generic Markdown reader.
fn is_runner_tool_row(tool: &ToolRow) -> bool {
    matches!(
        tool.name.as_ref(),
        "bash" | "shell" | "sh" | "terminal" | "exec" | "run" | "command" | "powershell" | "cmd"
    )
}

fn reader_markdown_element(
    reader: &mut ReaderState,
    window: &mut Window,
    cx: &mut Context<DesktopRoot>,
) -> AnyElement {
    let selection = match reader.selection.clone() {
        Some(selection) => selection,
        None => {
            let markdown = reader.markdown.clone();
            let selection = cx.new(|cx| {
                SelectionActions::new("reader-selection", markdown, window, cx)
                    .frameless()
                    .natural_height()
            });
            reader.selection = Some(selection.clone());
            selection
        }
    };
    selection.update(cx, |selection, cx| {
        selection.set_markdown(reader.markdown.clone(), cx);
    });
    let markdown_view = match reader.markdown_view.clone() {
        Some(view) => view,
        None => {
            let view = cx.new(|_| ReaderMarkdownView {
                selection,
                scroll: ScrollHandle::new(),
                pending_scroll: Rc::new(Cell::new(0.)),
                scroll_scheduled: Rc::new(Cell::new(false)),
                scroll_task: Rc::new(RefCell::new(None)),
            });
            reader.markdown_view = Some(view.clone());
            view
        }
    };
    markdown_view.into_any_element()
}

fn tool_row_element(
    tool: &ToolRow,
    group_id: RowId,
    locale: tact_catalog::CatalogLocale,
    weak: WeakEntity<DesktopRoot>,
) -> AnyElement {
    let output = tool_body_markdown(tool, locale);
    let mut call = ToolCall::new(tool.tool_id.to_string(), tool.name.to_string())
        .summary(tact_desktop_core::one_line_summary(&tool.arg_summary))
        .input(tool.arg_full.as_deref().unwrap_or(&tool.arg_summary))
        .status(tool.status)
        .labels(tool_call_labels(locale))
        .grouped()
        .open(tool.expanded);
    if !output.is_empty() {
        call = call.output(output);
    }
    if tool.name.as_ref() == "read_image"
        && let Some(image) = read_image_output(tool_output_text(tool))
        && image.path.is_file()
        && is_image_path(&image.path)
    {
        call = call.image_path(image.path);
    }
    let call_weak = weak.clone();
    let reader_weak = weak;
    let tool_id = tool.id;
    let mut row = v_flex().gap_1().child(call.on_event(move |event, _, cx| {
        if matches!(event, ToolCallEvent::Toggled { .. }) {
            let _ = call_weak.update(cx, |this, _| {
                this.dispatch(DesktopIntent::ToggleTool {
                    group: group_id,
                    tool: tool_id,
                });
            });
        }
    }));
    if !tool.output.preview.is_empty() || tool.output.detail.is_some() {
        row = row.child(
            div()
                .id(SharedString::from(format!("open-tool-{tool_id:?}")))
                .role(Role::Button)
                .focusable()
                .tab_stop(true)
                .focus_visible(|style| style.bg(gpui::rgba(0x007aff22)))
                .aria_label(i18n::text(locale, TextKey::OpenOutput))
                .cursor_pointer()
                .text_xs()
                .child(i18n::text(locale, TextKey::OpenOutput))
                .on_click(move |_, window, cx| {
                    let _ = reader_weak.update(cx, |this, cx| {
                        this.remember_focus(window, cx);
                        this.open_transcript_reader(ReaderRef::ToolOutput(tool_id), cx);
                    });
                }),
        );
    }
    row.into_any_element()
}

/// The first readable line of retained evidence, bounded for a card.
fn evidence_snippet(text: &str) -> String {
    let line = text
        .lines()
        .map(str::trim)
        .find(|line| {
            !line.is_empty()
                && !line.chars().all(|ch| {
                    matches!(
                        ch,
                        '—' | '-' | '=' | '━' | '─' | '═' | '_' | '*' | '·' | ' '
                    )
                })
        })
        .unwrap_or_default();
    // Drop a leading `28:` line number and decorative rules around the text.
    let line = match line.split_once(':') {
        Some((prefix, rest))
            if !prefix.is_empty() && prefix.chars().all(|ch| ch.is_ascii_digit()) =>
        {
            rest
        }
        _ => line,
    };
    let line = line
        .trim_start_matches(['#', '—', '━', '─', '=', ' '])
        .trim_end_matches(['━', '─', '=', '—', ' '])
        .trim();
    let line = line.replace("**", "").replace('`', "");
    let mut chars = line.chars();
    let snippet: String = chars.by_ref().take(160).collect();
    if chars.next().is_some() {
        format!("{snippet}…")
    } else {
        snippet
    }
}

/// The heading a plugin context uses as its card title, or its source.
fn hook_context_title(markdown: &str, fallback: &str) -> String {
    let title = markdown
        .lines()
        .map(str::trim)
        .find(|line| line.starts_with('#'))
        .map(compact_markdown_line)
        .filter(|line| !line.is_empty())
        .unwrap_or_else(|| fallback.to_string());
    truncate_display_text(&title, 72)
}

/// A bounded plain-text preview. The full Markdown stays behind the reader.
fn hook_context_summary(markdown: &str, title: &str) -> String {
    let mut parts = Vec::new();
    for line in markdown.lines().map(str::trim) {
        if line.is_empty()
            || line.starts_with("```")
            || line.chars().all(|ch| matches!(ch, '-' | '*' | '_'))
        {
            continue;
        }
        if line.starts_with('#') {
            continue;
        }
        let line = compact_markdown_line(line);
        if line.is_empty() || line == title {
            continue;
        }
        parts.push(truncate_display_text(&line, 160));
        if parts.len() == 2 {
            break;
        }
    }
    parts.join(" · ")
}

fn compact_markdown_line(line: &str) -> String {
    line.trim()
        .trim_start_matches(['#', '>', '-', '*', '+', ' '])
        .replace("**", "")
        .replace("__", "")
        .replace('`', "")
        .trim()
        .to_string()
}

/// Builds the `DiffTable` rows for a multi-file patch.
fn diff_rows(files: &[diff_review::FileDiff], decisions: &[DiffProposalState]) -> Arc<[DiffRow]> {
    let rows: Arc<[DiffRow]> = files
        .iter()
        .enumerate()
        .map(|(index, file)| {
            DiffRow::new(
                format!("file-{index}"),
                file.path.clone(),
                DiffChangeKind::Changed,
            )
            .cells([
                DiffCell::unchanged("file", file.path.clone()),
                DiffCell::unchanged("added", file.added.to_string()),
                DiffCell::unchanged("removed", file.removed.to_string()),
            ])
            .state(
                decisions
                    .get(index)
                    .copied()
                    .unwrap_or(DiffProposalState::Pending),
            )
        })
        .collect::<Vec<_>>()
        .into();
    rows
}

fn tool_body_markdown(tool: &ToolRow, locale: tact_catalog::CatalogLocale) -> String {
    if tool.name.as_ref() == "read_image"
        && let Some(image) = read_image_output(tool_output_text(tool))
    {
        return image.summary;
    }
    let body = match &tool.body {
        tact_desktop_core::ToolBody::Code { language, text } => {
            let original = language.as_deref().unwrap_or("text");
            let language = crate::ui::transcript_row::evidence_language(original);
            let notice = if original.eq_ignore_ascii_case("mermaid") {
                format!("{}\n\n", i18n::text(locale, TextKey::MermaidFallback))
            } else if original.eq_ignore_ascii_case("ansi") {
                format!("{}\n\n", i18n::text(locale, TextKey::AnsiFallback))
            } else {
                String::new()
            };
            format!("{notice}```{language}\n{}\n```", text)
        }
        tact_desktop_core::ToolBody::Diff { path, patch } => format!(
            "### {}\n\n```diff\n{}\n```",
            path.as_deref().unwrap_or(i18n::text(locale, TextKey::Diff)),
            patch
        ),
        tact_desktop_core::ToolBody::Text(text) => text.to_string(),
        tact_desktop_core::ToolBody::None => tool
            .output
            .detail
            .as_deref()
            .unwrap_or(&tool.output.preview)
            .to_string(),
    };
    if tool.output.truncated && !body.is_empty() {
        let notice = i18n::text(locale, TextKey::ToolOutputTruncated);
        format!("_{notice}_\n\n{body}")
    } else {
        body
    }
}

fn tool_output_text(tool: &ToolRow) -> &str {
    tool.output
        .detail
        .as_deref()
        .unwrap_or(&tool.output.preview)
}

/// Assistant prose keeps its original Markdown; only the display copy turns
/// existing absolute paths into compact, clickable file links.
fn assistant_display_markdown(markdown: &str, root: Option<&Path>) -> String {
    let stripped = mermaid::strip_blocks(markdown);
    file_links::linkify_paths(&stripped, root)
}

/// The structurally useful parts of a `read_image` envelope. The base64 image
/// block is never read here; the original envelope stays in the reader.
#[derive(Clone, Debug, PartialEq, Eq)]
struct ReadImageOutput {
    path: PathBuf,
    summary: String,
}

/// `read_image` returns a small XML-ish envelope whose blank lines used to
/// render as a large empty output box. Keep the transcript line compact; the
/// reader still opens the untouched envelope.
fn read_image_output(text: &str) -> Option<ReadImageOutput> {
    let path = text.split_once("<path>")?.1.split_once("</path>")?.0.trim();
    let metadata = text
        .lines()
        .find(|line| line.contains("image/") && line.contains(" px,"))?
        .trim()
        .replace(" image, ", " · ")
        .replace(" px, ", " px · ");
    if path.is_empty() || metadata.is_empty() {
        return None;
    }
    Some(ReadImageOutput {
        path: PathBuf::from(path),
        summary: format!("`{path}` · {metadata}"),
    })
}

fn streamed_text(
    markdown: &str,
    status: RowStatus,
    locale: tact_catalog::CatalogLocale,
) -> StreamedContent {
    let mut content = StreamedContent::done(markdown.to_string());
    match status {
        RowStatus::Pending => {
            content = StreamedContent::pending(markdown.to_string());
        }
        RowStatus::Unknown => {
            content = StreamedContent::unknown(markdown.to_string());
        }
        RowStatus::Running => {
            content = StreamedContent::running(markdown.to_string());
        }
        RowStatus::Cancelled => {
            content = StreamedContent::cancelled(markdown.to_string());
        }
        RowStatus::Failed => {
            content = StreamedContent::failed(
                markdown.to_string(),
                i18n::text(locale, TextKey::ResponseFailed),
            );
        }
        RowStatus::Success | RowStatus::Resolved => {}
    }
    content
}

#[cfg(test)]
fn progress_state(status: RowStatus, locale: tact_catalog::CatalogLocale) -> ProgressState {
    match status {
        RowStatus::Pending => ProgressState::Pending,
        RowStatus::Running => ProgressState::Running,
        RowStatus::Failed => ProgressState::Failed(i18n::text(locale, TextKey::ToolFailed).into()),
        RowStatus::Success | RowStatus::Resolved => ProgressState::Complete,
        RowStatus::Cancelled => ProgressState::Cancelled,
        RowStatus::Unknown => ProgressState::Unknown,
    }
}

fn gate_option_label(
    purpose: tact_desktop_core::UiRequestPurpose,
    options: &[Arc<str>],
    index: usize,
    locale: tact_catalog::CatalogLocale,
) -> Option<&str> {
    if matches!(
        purpose,
        tact_desktop_core::UiRequestPurpose::Permission
            | tact_desktop_core::UiRequestPurpose::PlanApproval
    ) {
        match index {
            0 => Some(i18n::text(locale, TextKey::Approved)),
            1 => Some(i18n::text(locale, TextKey::Rejected)),
            2 => Some(i18n::text(locale, TextKey::AlwaysAllow)),
            _ => options.get(index).map(AsRef::as_ref),
        }
    } else {
        options.get(index).map(AsRef::as_ref)
    }
}

fn gate_element(
    gate: &GateCard,
    snapshot: &DesktopSnapshot,
    weak: WeakEntity<DesktopRoot>,
    read_only: bool,
    preview: Option<SharedString>,
    gate_focus: Option<&gpui::FocusHandle>,
) -> AnyElement {
    let locale = snapshot.language;
    let origin = match &gate.origin {
        tact_desktop_core::GateOrigin::Main => i18n::text(locale, TextKey::MainAgent).to_string(),
        tact_desktop_core::GateOrigin::Subagent { child_id, tool_id } => match tool_id {
            Some(tool_id) => format!(
                "{} {child_id} · {} {tool_id}",
                i18n::text(locale, TextKey::SubagentTranscript),
                i18n::text(locale, TextKey::Tool)
            ),
            None => format!(
                "{} {child_id}",
                i18n::text(locale, TextKey::SubagentTranscript)
            ),
        },
        tact_desktop_core::GateOrigin::Tool { tool_id } => {
            format!("{} {tool_id}", i18n::text(locale, TextKey::Tool))
        }
    };
    if gate.status != GateState::Pending {
        let selection = match gate.selection {
            GateSelection::Single(index) => index.and_then(|index| {
                gate_option_label(gate.purpose, &gate.options, index, locale)
                    .map(ToString::to_string)
            }),
            GateSelection::Multiple(ref indexes) => {
                let labels = indexes
                    .iter()
                    .filter_map(|index| {
                        gate_option_label(gate.purpose, &gate.options, *index, locale)
                    })
                    .collect::<Vec<_>>();
                (!labels.is_empty()).then(|| labels.join(", "))
            }
        };
        let settled = if gate.status == GateState::Cancelled {
            Some(i18n::text(locale, TextKey::Cancelled).to_string())
        } else if matches!(
            gate.purpose,
            tact_desktop_core::UiRequestPurpose::Permission
                | tact_desktop_core::UiRequestPurpose::PlanApproval
        ) {
            match gate.selection {
                GateSelection::Single(Some(0)) => {
                    Some(i18n::text(locale, TextKey::Approved).to_string())
                }
                GateSelection::Single(Some(1)) => {
                    Some(i18n::text(locale, TextKey::Rejected).to_string())
                }
                GateSelection::Single(Some(2)) => {
                    Some(i18n::text(locale, TextKey::AlwaysAllow).to_string())
                }
                _ => selection,
            }
        } else {
            selection
        };
        let summary = if gate.status == GateState::Cancelled {
            format!(
                "{} · {}",
                gate_prompt_line(&gate.prompt),
                i18n::text(locale, TextKey::Cancelled)
            )
        } else if let Some(ref settled) = settled {
            format!("{} · {settled}", gate_prompt_line(&gate.prompt))
        } else {
            gate_prompt_line(&gate.prompt).to_string()
        };
        let request_id = gate.request_id.0;
        let (mark, tone) = match gate.status {
            GateState::Resolved => (IconName::CircleCheck, snapshot_theme_success(snapshot)),
            GateState::Submitting => (IconName::LoaderCircle, snapshot_theme_primary(snapshot)),
            GateState::Cancelled => (IconName::CircleX, snapshot_theme_danger(snapshot)),
            _ => (IconName::CircleX, snapshot_row_muted(snapshot)),
        };
        let name = if matches!(
            gate.purpose,
            tact_desktop_core::UiRequestPurpose::Permission
                | tact_desktop_core::UiRequestPurpose::PlanApproval
        ) {
            "approval"
        } else {
            "ask_user"
        };
        // A settled gate keeps the same compact row anatomy as the tools in
        // its group: status glyph, name, summary and the outcome at the edge.
        return h_flex()
            .id(SharedString::from(format!("gate-summary-{request_id}")))
            .debug_selector(move || format!("gate-summary-{request_id}"))
            .role(Role::Status)
            .aria_label(summary.clone())
            .w_full()
            .min_w_0()
            .items_center()
            .gap(px(9.))
            .px(px(12.))
            .min_h(px(37.))
            .child(
                div()
                    .flex_none()
                    .size(px(16.))
                    .flex()
                    .items_center()
                    .justify_center()
                    .child(Icon::new(mark).size(px(13.)).text_color(tone)),
            )
            .child(
                div()
                    .flex_none()
                    .text_size(px(10.))
                    .font_semibold()
                    .font_family(theme::MONO_FONT_FAMILY)
                    .text_color(snapshot_ink(snapshot))
                    .child(name),
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .text_size(px(10.))
                    .text_color(snapshot_row_muted(snapshot))
                    .child(gate_prompt_line(&gate.prompt).to_string()),
            )
            .when_some(settled, |row, outcome| {
                row.child(
                    div()
                        .flex_none()
                        .text_size(px(10.))
                        .font_family(theme::MONO_FONT_FAMILY)
                        .text_color(tone)
                        .child(outcome),
                )
            })
            .into_any_element();
    }
    if gate.kind == GateKind::Select
        && matches!(
            gate.purpose,
            tact_desktop_core::UiRequestPurpose::Permission
                | tact_desktop_core::UiRequestPurpose::PlanApproval
        )
    {
        if read_only {
            let request_id = gate.request_id.0;
            return v_flex()
                .id(SharedString::from(format!(
                    "gate-read-only-{}",
                    gate.request_id.0
                )))
                .debug_selector(move || format!("gate-read-only-{request_id}"))
                .role(Role::Status)
                .aria_label(gate.prompt.to_string())
                .gap_1()
                .p_2()
                .rounded_md()
                .border_1()
                .border_color(theme::palette(snapshot.theme, snapshot.appearance).border)
                .child(
                    div()
                        .text_sm()
                        .child(gate_prompt_line(&gate.prompt).to_string()),
                )
                .child(
                    div()
                        .text_xs()
                        .text_color(
                            theme::palette(snapshot.theme, snapshot.appearance).muted_foreground,
                        )
                        .child(origin),
                )
                .child(
                    div()
                        .text_xs()
                        .child(i18n::text(locale, TextKey::ApprovalInMainTranscript)),
                )
                .into_any_element();
        }
        let request_id = gate.request_id.0;
        let session_epoch = gate.session_epoch;
        let kind_label = match (locale, gate.purpose) {
            (tact_catalog::CatalogLocale::En, tact_desktop_core::UiRequestPurpose::Permission) => {
                "PERMISSION REQUEST"
            }
            (tact_catalog::CatalogLocale::En, _) => "PLAN APPROVAL",
            (tact_catalog::CatalogLocale::Zh, tact_desktop_core::UiRequestPurpose::Permission) => {
                "权限请求"
            }
            (tact_catalog::CatalogLocale::Zh, _) => "计划审批",
        };
        let origin_label = match locale {
            tact_catalog::CatalogLocale::En => origin.to_uppercase(),
            tact_catalog::CatalogLocale::Zh => origin.clone(),
        };
        let palette = theme::palette(snapshot.theme, snapshot.appearance);
        // Every host option is a button: the card decides in one click, and the
        // runtime can offer four choices (allow once, deny, always for this
        // tool, always for this pattern), so a fixed three-button component
        // would hide one.
        let mut actions = h_flex().flex_wrap().items_center().gap(px(6.));
        for (index, label) in gate.options.iter().enumerate() {
            let weak = weak.clone();
            let option_label = label.to_string();
            let deny = option_label.to_lowercase().contains("deny");
            let hint = if index == 0 {
                Some("↵")
            } else if deny {
                Some("esc")
            } else {
                None
            };
            let mut action = gpui_base::Button::new(("gate-option", index as u64))
                .debug_selector({
                    let selector = format!("gate-option-{index}");
                    move || selector.clone()
                })
                .role(Role::Button)
                .aria_label(option_label.clone())
                .h(px(28.))
                .px(px(11.))
                .rounded(px(7.))
                .text_size(px(11.5))
                .focus(|style| {
                    style
                        .border_1()
                        .border_color(snapshot_theme_primary(snapshot))
                })
                .child(
                    h_flex()
                        .items_center()
                        .gap(px(7.))
                        .child(option_label)
                        .when_some(hint, |line, hint| {
                            let hint_color = if index == 0 {
                                palette.primary_foreground
                            } else if deny {
                                snapshot_theme_danger(snapshot)
                            } else {
                                snapshot_row_muted(snapshot)
                            };
                            line.child(
                                div()
                                    .text_size(px(9.5))
                                    .font_family(theme::MONO_FONT_FAMILY)
                                    .text_color(hint_color)
                                    .opacity(0.75)
                                    .rounded(px(3.))
                                    .border_1()
                                    .border_color(hint_color.opacity(0.4))
                                    .px(px(3.))
                                    .child(hint),
                            )
                        }),
                )
                .on_click(move |_, window, cx| {
                    let _ = weak.update(cx, |this, cx| {
                        this.dispatch(DesktopIntent::RespondGate {
                            session_epoch,
                            request_id,
                            response: GateResponse::Select(Some(index)),
                        });
                        this.submitted_gates.insert(request_id);
                        // The row collapses under the click; return focus to
                        // the Review trigger when no newer surface owns it.
                        if this.overlay.is_none() {
                            this.restore_focus(window, cx);
                        }
                    });
                });
            if index == 0 {
                action = action
                    .bg(snapshot_theme_primary(snapshot))
                    .text_color(palette.primary_foreground)
                    .font_semibold();
                if let Some(focus) = gate_focus {
                    action = action.track_focus(focus);
                }
            } else if deny {
                action = action.text_color(snapshot_theme_danger(snapshot));
            } else {
                action = action
                    .border_1()
                    .border_color(snapshot_row_border(snapshot))
                    .bg(snapshot_row_surface(snapshot))
                    .text_color(snapshot_ink(snapshot));
            }
            actions = actions.child(action);
        }
        let prompt_command = preview
            .clone()
            .or_else(|| gate_prompt_command(&gate.prompt));
        let command_description = gate_description(locale, gate_tool_name(snapshot, gate));
        // The warning lives in one small badge and the kicker, not in a heavy
        // outline around the whole card: the decision itself stays ink on a
        // floating surface, the same grammar as every other card in the shell.
        let badge = div()
            .flex_none()
            .size(px(16.))
            .rounded_full()
            .bg(snapshot_theme_warning(snapshot).opacity(0.16))
            .text_size(px(10.))
            .font_semibold()
            .text_color(snapshot_theme_warning(snapshot))
            .flex()
            .items_center()
            .justify_center()
            .child("!");
        let header = h_flex()
            .w_full()
            .min_w_0()
            .items_center()
            .gap(px(6.))
            .child(badge)
            .child(
                div()
                    .flex_none()
                    .text_size(px(10.))
                    .font_semibold()
                    .text_color(snapshot_theme_warning(snapshot))
                    .child(kind_label),
            )
            .child(
                div()
                    .ml_auto()
                    .min_w_0()
                    .truncate()
                    .font_family(theme::MONO_FONT_FAMILY)
                    .text_size(px(9.5))
                    .text_color(snapshot_row_muted(snapshot))
                    .child(origin_label),
            );
        let body = v_flex()
            .w_full()
            .min_w_0()
            .gap(px(8.))
            .child(header)
            .child(
                v_flex()
                    .w_full()
                    .min_w_0()
                    .gap(px(4.))
                    .child(
                        div()
                            .text_size(px(14.))
                            .font_semibold()
                            .line_height(px(19.))
                            .text_color(snapshot_ink(snapshot))
                            .child(gate_prompt_line(&gate.prompt).to_string()),
                    )
                    .when_some(command_description, |column, description| {
                        column.child(
                            div()
                                .text_size(px(11.))
                                .text_color(snapshot_row_muted(snapshot))
                                .child(description),
                        )
                    }),
            )
            .when_some(prompt_command, |card, command| {
                let clamped = command.lines().count() > GATE_COMMAND_PREVIEW_LINES;
                card.child(
                    div()
                        .debug_selector(|| "gate-command-preview".into())
                        .w_full()
                        .min_w_0()
                        .rounded(px(8.))
                        .border_1()
                        .border_color(snapshot_row_border(snapshot))
                        .bg(snapshot_code_bg(snapshot))
                        .when(clamped, |block| block.h(px(GATE_COMMAND_MAX_HEIGHT)))
                        .child(
                            div()
                                .w_full()
                                .overflow_y_scrollbar()
                                .px(px(10.))
                                .py(px(6.))
                                .text_size(px(11.5))
                                .font_family(theme::MONO_FONT_FAMILY)
                                .text_color(snapshot_ink(snapshot))
                                .child(command),
                        ),
                )
            })
            .child(actions);
        return v_flex()
            .id(SharedString::from(format!("gate-inline-{request_id}")))
            .debug_selector(move || format!("gate-inline-{request_id}"))
            .role(Role::Group)
            .aria_label(gate.prompt.to_string())
            .w_full()
            .min_w_0()
            .rounded(px(12.))
            .border_1()
            .border_color(snapshot_row_border(snapshot))
            .bg(snapshot_row_surface(snapshot))
            .shadow(theme::floating_shadow_for(snapshot.appearance))
            .p(px(12.))
            .child(body)
            .into_any_element();
    }
    match gate.kind {
        GateKind::Select => {
            let request_id = gate.request_id.0;
            let session_epoch = gate.session_epoch;
            let weak = weak.clone();
            let selected = match gate.selection {
                GateSelection::Single(index) => index.map(|index| index.to_string()),
                GateSelection::Multiple(ref indexes) => indexes.first().map(ToString::to_string),
            };
            let selected_index = selected
                .as_deref()
                .and_then(|value| value.parse::<usize>().ok());
            let description = match locale {
                tact_catalog::CatalogLocale::En => {
                    "The selected option becomes the answer returned to the tool."
                }
                tact_catalog::CatalogLocale::Zh => "所选选项会作为工具的回答返回。",
            };
            let kicker = match locale {
                tact_catalog::CatalogLocale::En => {
                    format!("ASK_USER · SINGLE SELECT · {}", origin.to_uppercase())
                }
                tact_catalog::CatalogLocale::Zh => {
                    format!("ASK_USER · 单选 · {origin}")
                }
            };
            QuestionFlow::new(
                format!("gate-{}", gate.request_id.0),
                gate.prompt.to_string(),
            )
            .questions([Question::new("answer", description)
                .optional(true)
                .options(gate.options.iter().enumerate().map(|(index, option)| {
                    ChoiceOption::new(index.to_string(), option.to_string())
                }))
                .answered(selected.map(SharedString::from))])
            .question_prefix(match locale {
                tact_catalog::CatalogLocale::En => "Question",
                tact_catalog::CatalogLocale::Zh => "问题",
            })
            .counter_of(match locale {
                tact_catalog::CatalogLocale::En => "of",
                tact_catalog::CatalogLocale::Zh => "/",
            })
            .skip_label(i18n::text(locale, TextKey::Cancel))
            .continue_label(i18n::text(locale, TextKey::Confirm))
            .finish_label(i18n::text(locale, TextKey::Confirm))
            .kicker(kicker)
            .card_options(true)
            .no_selection_label(match locale {
                tact_catalog::CatalogLocale::En => "No selection",
                tact_catalog::CatalogLocale::Zh => "未选择",
            })
            .rounded(px(12.))
            .border_1()
            .border_color(snapshot_row_border(snapshot))
            .bg(snapshot_row_surface(snapshot))
            .p(px(16.))
            .on_event(move |event, window, cx| match event {
                QuestionFlowEvent::Answered { option, .. } => {
                    if let Ok(index) = option.parse::<usize>() {
                        let _ = weak.update(cx, |this, _| {
                            this.dispatch(DesktopIntent::SetGateDraft {
                                session_epoch,
                                request_id,
                                selected: vec![index],
                            });
                        });
                    }
                }
                QuestionFlowEvent::Completed { .. } => {
                    if let Some(index) = selected_index {
                        let _ = weak.update(cx, |this, cx| {
                            this.dispatch(DesktopIntent::RespondGate {
                                session_epoch,
                                request_id,
                                response: GateResponse::Select(Some(index)),
                            });
                            if this.overlay.is_none() {
                                this.restore_focus(window, cx);
                            }
                        });
                    }
                }
                QuestionFlowEvent::Skipped { .. } => {
                    let _ = weak.update(cx, |this, cx| {
                        this.dispatch(DesktopIntent::RespondGate {
                            session_epoch,
                            request_id,
                            response: GateResponse::Select(None),
                        });
                        if this.overlay.is_none() {
                            this.restore_focus(window, cx);
                        }
                    });
                }
                QuestionFlowEvent::Advanced { .. } => {}
            })
            .into_any_element()
        }
        GateKind::MultiSelect => {
            let selected = match &gate.selection {
                GateSelection::Multiple(indexes) => indexes.clone(),
                GateSelection::Single(index) => index.iter().copied().collect(),
            };
            let request_id = gate.request_id.0;
            let session_epoch = gate.session_epoch;
            let initial_selected = selected.clone();
            let live_choices = std::rc::Rc::new(std::cell::RefCell::new(initial_selected.clone()));
            let rows = gate
                .options
                .iter()
                .enumerate()
                .map(|(index, option)| {
                    let weak = weak.clone();
                    let live_choices = live_choices.clone();
                    let on = selected.contains(&index);
                    let toggle = Toggle::new(format!("gate-option-{}", index), option.to_string())
                        .shape(ToggleShape::Check)
                        .on(on)
                        .on_event(move |event, _, cx| {
                            let ToggleEvent::Toggled { on, .. } = event;
                            let mut choices = live_choices.borrow_mut();
                            if *on {
                                choices.push(index);
                                choices.sort_unstable();
                                choices.dedup();
                            } else {
                                choices.retain(|candidate| *candidate != index);
                            }
                            let next = choices.clone();
                            drop(choices);
                            let _ = weak.update(cx, |this, _| {
                                this.dispatch(DesktopIntent::SetGateDraft {
                                    session_epoch,
                                    request_id,
                                    selected: next,
                                });
                            });
                        });
                    div()
                        .flex_1()
                        .min_w(px(160.))
                        .rounded(px(8.))
                        .border_1()
                        .border_color(if on {
                            snapshot_theme_primary(snapshot)
                        } else {
                            snapshot_row_border(snapshot)
                        })
                        .bg(snapshot_row_surface(snapshot))
                        .p(px(10.))
                        .child(toggle)
                        .into_any_element()
                })
                .collect::<Vec<_>>();
            let confirm_weak = weak;
            let default_choices = initial_selected;
            let kicker = match locale {
                tact_catalog::CatalogLocale::En => {
                    format!("ASK_USER · MULTI SELECT · {}", origin.to_uppercase())
                }
                tact_catalog::CatalogLocale::Zh => format!("ASK_USER · 多选 · {origin}"),
            };
            let description = match locale {
                tact_catalog::CatalogLocale::En => {
                    "Choose any number of checks. The tool receives the selected indices."
                }
                tact_catalog::CatalogLocale::Zh => "可选择任意多项，工具会收到选中的序号。",
            };
            let status = match locale {
                tact_catalog::CatalogLocale::En => format!("{} selected", default_choices.len()),
                tact_catalog::CatalogLocale::Zh => format!("已选 {} 项", default_choices.len()),
            };
            v_flex()
                .id(SharedString::from(format!(
                    "gate-multi-{}",
                    gate.request_id.0
                )))
                .debug_selector({
                    let selector = format!("gate-multi-{}", gate.request_id.0);
                    move || selector.clone()
                })
                .role(Role::Alert)
                .aria_label(gate.prompt.to_string())
                .w_full()
                .gap(px(10.))
                .rounded(px(12.))
                .border_1()
                .border_color(snapshot_row_border(snapshot))
                .bg(snapshot_row_surface(snapshot))
                .p(px(16.))
                .child(
                    div()
                        .text_size(px(10.))
                        .font_family(theme::MONO_FONT_FAMILY)
                        .text_color(snapshot_row_muted(snapshot))
                        .child(kicker),
                )
                .child(
                    div()
                        .text_size(px(18.))
                        .font_semibold()
                        .text_color(snapshot_ink(snapshot))
                        .child(gate.prompt.to_string()),
                )
                .child(
                    div()
                        .text_size(px(11.))
                        .text_color(snapshot_row_muted(snapshot))
                        .child(description),
                )
                .child(div().flex().flex_wrap().gap(px(8.)).children(rows))
                .child(
                    h_flex()
                        .items_center()
                        .justify_between()
                        .child(
                            div()
                                .text_size(px(10.))
                                .font_family(theme::MONO_FONT_FAMILY)
                                .text_color(snapshot_row_muted(snapshot))
                                .child(status),
                        )
                        .child(
                            h_flex()
                                .gap(px(8.))
                                .child(
                                    gpui_base::Button::new(format!(
                                        "gate-multi-cancel-{request_id}"
                                    ))
                                    .role(Role::Button)
                                    .tab_stop(true)
                                    .aria_label(i18n::text(locale, TextKey::Cancel))
                                    .px_2()
                                    .py_1()
                                    .text_size(px(11.))
                                    .text_color(snapshot_row_muted(snapshot))
                                    .child(i18n::text(locale, TextKey::Cancel))
                                    .on_click({
                                        let weak = confirm_weak.clone();
                                        move |_, window, cx| {
                                            let _ = weak.update(cx, |this, cx| {
                                                this.dispatch(DesktopIntent::RespondGate {
                                                    session_epoch,
                                                    request_id,
                                                    response: GateResponse::MultiSelect(None),
                                                });
                                                if this.overlay.is_none() {
                                                    this.restore_focus(window, cx);
                                                }
                                            });
                                        }
                                    }),
                                )
                                .child(
                                    gpui_base::Button::new(format!(
                                        "gate-multi-confirm-{request_id}"
                                    ))
                                    .role(Role::Button)
                                    .tab_stop(true)
                                    .aria_label(i18n::text(locale, TextKey::Confirm))
                                    .disabled(default_choices.is_empty())
                                    .rounded(px(5.))
                                    .bg(snapshot_theme_primary(snapshot))
                                    .text_color(
                                        theme::palette(snapshot.theme, snapshot.appearance)
                                            .primary_foreground,
                                    )
                                    .px(px(10.))
                                    .h(px(26.))
                                    .text_size(px(11.))
                                    .child(i18n::text(locale, TextKey::Confirm))
                                    .on_click(
                                        move |_, window, cx| {
                                            let choices = default_choices.clone();
                                            if choices.is_empty() {
                                                return;
                                            }
                                            let _ = confirm_weak.update(cx, |this, cx| {
                                                this.dispatch(DesktopIntent::RespondGate {
                                                    session_epoch,
                                                    request_id,
                                                    response: GateResponse::MultiSelect(Some(
                                                        choices.clone(),
                                                    )),
                                                });
                                                if this.overlay.is_none() {
                                                    this.restore_focus(window, cx);
                                                }
                                            });
                                        },
                                    ),
                                ),
                        ),
                )
                .into_any_element()
        }
    }
}

fn format_elapsed(started: chrono::DateTime<chrono::Utc>) -> String {
    let seconds = chrono::Utc::now()
        .signed_duration_since(started)
        .num_seconds()
        .max(0);
    if seconds >= 3_600 {
        format!("{}h {}m", seconds / 3_600, (seconds % 3_600) / 60)
    } else if seconds >= 60 {
        format!("{}m {}s", seconds / 60, seconds % 60)
    } else {
        format!("{seconds}s")
    }
}

fn snapshot_row_background(snapshot: &DesktopSnapshot) -> gpui::Hsla {
    theme::palette(snapshot.theme, snapshot.appearance).muted
}

fn snapshot_row_border(snapshot: &DesktopSnapshot) -> gpui::Hsla {
    theme::palette(snapshot.theme, snapshot.appearance).border
}

/// Inline code blocks inside a snapshot-rendered card: the quiet well the
/// command preview sits in.
fn snapshot_code_bg(snapshot: &DesktopSnapshot) -> gpui::Hsla {
    theme::palette(snapshot.theme, snapshot.appearance).code_bg
}

/// Groups hook items by source; a source with any pending item needs review.
fn group_hook_sources(
    trusted: &[tact_desktop_core::HookItemSnapshot],
    pending: &[tact_desktop_core::HookItemSnapshot],
) -> Vec<(String, Vec<tact_desktop_core::HookItemSnapshot>, bool)> {
    let mut sources: Vec<(String, Vec<tact_desktop_core::HookItemSnapshot>, bool)> = Vec::new();
    for (items, is_trusted) in [(pending, false), (trusted, true)] {
        for item in items {
            if let Some(entry) = sources
                .iter_mut()
                .find(|(source, _, _)| source == &item.source)
            {
                entry.1.push(item.clone());
                entry.2 = entry.2 && is_trusted;
            } else {
                sources.push((item.source.clone(), vec![item.clone()], is_trusted));
            }
        }
    }
    sources
}

/// Splits the first prompt into a headline and an optional summary line.
/// The scroller wraps every row in `px_3`; the thread and composer share one
/// 900px column, so the row wrapper must not add its own horizontal inset.
/// Whether the Back to bottom pill should carry the New activity cue.
///
/// The cue belongs to unseen transcript content, not to the reader's
/// position: scrolling up by itself, or a run that has finished, must not
/// claim there is something new.
fn next_new_activity(
    previous: bool,
    scrolled_up: bool,
    tail_following: bool,
    transcript_changed: bool,
    running: bool,
    boundary: bool,
) -> bool {
    if boundary || !running {
        false
    } else if transcript_changed && (scrolled_up || !tail_following) {
        true
    } else {
        previous
    }
}

fn transcript_row_style() -> gpui::StyleRefinement {
    let mut style = gpui::StyleRefinement::default();
    style.padding.left = Some(px(0.).into());
    style.padding.right = Some(px(0.).into());
    // The scroller's default 32px row gap reads as a paragraph break between
    // the activity cards of one turn. The shell owns the tighter rhythm and
    // lets each row's own padding separate prose.
    style.padding.bottom = Some(px(12.).into());
    style
}

/// The rail's quick-filter placeholder, short enough for the 250px rail in
/// both locales.
fn rail_search_placeholder(locale: tact_catalog::CatalogLocale) -> &'static str {
    i18n::text(locale, TextKey::FindSession)
}

/// The plan card's status pill.
fn plan_status_label(executing: bool, locale: tact_catalog::CatalogLocale) -> &'static str {
    match (locale, executing) {
        (tact_catalog::CatalogLocale::Zh, true) => "执行中",
        (tact_catalog::CatalogLocale::Zh, false) => "已完成",
        (tact_catalog::CatalogLocale::En, true) => "EXECUTING",
        (tact_catalog::CatalogLocale::En, false) => "COMPLETE",
    }
}

/// The plan card's micro-label, with the singular spelled out.
///
/// A one-step plan read "PLAN / 1 STEPS"; the design's label is a count, so
/// the noun has to agree with it.
fn plan_step_label(steps: usize, locale: tact_catalog::CatalogLocale) -> String {
    match locale {
        tact_catalog::CatalogLocale::En => {
            format!("PLAN / {steps} STEP{}", if steps == 1 { "" } else { "S" })
        }
        tact_catalog::CatalogLocale::Zh => format!("计划 / {steps} 步"),
    }
}

fn split_run_text(text: String) -> (String, Option<String>) {
    // Prompts may start with a blank line. The headline is the first non-empty
    // line and the lede is the next one, matching the design's one-line
    // summary; a long multi-paragraph prompt therefore never overflows the
    // hero header.
    let mut lines = text.lines().map(str::trim).filter(|line| !line.is_empty());
    let Some(headline) = lines.next() else {
        return (String::new(), None);
    };
    (headline.to_string(), lines.next().map(str::to_string))
}

/// Initials for the local account avatar (for example `rg` -> `RG`).
fn local_user_initials() -> &'static str {
    static INITIALS: std::sync::OnceLock<String> = std::sync::OnceLock::new();
    INITIALS.get_or_init(|| {
        let name = std::env::var("USER")
            .or_else(|_| std::env::var("USERNAME"))
            .unwrap_or_default();
        initials_from_name(&name)
    })
}

fn initials_from_name(name: &str) -> String {
    let initials = name
        .chars()
        .filter(|character| character.is_alphanumeric())
        .take(2)
        .collect::<String>()
        .to_uppercase();
    if initials.is_empty() {
        "Y".to_string()
    } else {
        initials
    }
}

fn snapshot_row_surface(snapshot: &DesktopSnapshot) -> gpui::Hsla {
    theme::palette(snapshot.theme, snapshot.appearance).popover
}

/// The design's `--ink`: message labels and the user's avatar fill.
fn snapshot_ink(snapshot: &DesktopSnapshot) -> gpui::Hsla {
    theme::palette(snapshot.theme, snapshot.appearance).foreground
}

/// The design's `--canvas`: the transcript background, used as the user
/// avatar's ink so the mark reads as a solid stamp in both appearances.
fn snapshot_canvas(snapshot: &DesktopSnapshot) -> gpui::Hsla {
    theme::palette(snapshot.theme, snapshot.appearance).background
}

/// The run title drops a leading URL, matching the design's headline.
fn strip_leading_url(text: &str) -> String {
    let trimmed = text.trim_start();
    let rest = trimmed
        .strip_prefix("https://")
        .or_else(|| trimmed.strip_prefix("http://"));
    if let Some(rest) = rest
        && let Some((_, tail)) = rest.split_once(char::is_whitespace)
    {
        return tail.trim_start().to_string();
    }
    text.to_string()
}

fn snapshot_theme_primary(snapshot: &DesktopSnapshot) -> gpui::Hsla {
    theme::palette(snapshot.theme, snapshot.appearance).primary
}

fn snapshot_theme_success(snapshot: &DesktopSnapshot) -> gpui::Hsla {
    theme::palette(snapshot.theme, snapshot.appearance).success
}

fn snapshot_theme_danger(snapshot: &DesktopSnapshot) -> gpui::Hsla {
    theme::palette(snapshot.theme, snapshot.appearance).danger
}

fn snapshot_theme_warning(snapshot: &DesktopSnapshot) -> gpui::Hsla {
    theme::palette(snapshot.theme, snapshot.appearance).warning
}

fn snapshot_row_muted(snapshot: &DesktopSnapshot) -> gpui::Hsla {
    theme::palette(snapshot.theme, snapshot.appearance).muted_foreground
}

fn snapshot_accent(snapshot: &DesktopSnapshot) -> gpui::Hsla {
    theme::palette(snapshot.theme, snapshot.appearance).primary
}

fn goal_create_arguments(objective: &str, criteria: &str) -> CommandArguments {
    let criteria = criteria
        .split([';', '\n'])
        .map(str::trim)
        .filter(|criterion| !criterion.is_empty())
        .collect::<Vec<_>>();
    let mut tokens = vec!["create".to_string(), objective.trim().to_string()];
    if !criteria.is_empty() {
        tokens.push("--".into());
        tokens.push(criteria.join(";"));
    }
    CommandArguments { tokens }
}

fn overlay_width(window: &Window, desired: f32) -> gpui::Pixels {
    px((f32::from(window.viewport_size().width) - 24.0).clamp(280.0, desired))
}

fn overlay_height(window: &Window, desired: f32) -> gpui::Pixels {
    px((f32::from(window.viewport_size().height) - 24.0).clamp(180.0, desired))
}

fn voice_button_visible(voice: VoiceUi) -> bool {
    voice.enabled && !voice.missing_api_key
}

fn composer_voice_button(
    voice: VoiceUi,
    label: &'static str,
    cx: &mut Context<DesktopRoot>,
) -> impl IntoElement {
    let active = voice.listening;
    let color = if active {
        cx.theme().danger
    } else {
        cx.theme().muted_foreground
    };
    gpui_base::Button::new("composer-voice")
        .debug_selector(|| "composer-voice".into())
        .role(Role::Button)
        .tab_stop(true)
        .aria_label(label)
        .cursor_pointer()
        .rounded(px(8.))
        .size(px(24.))
        .flex()
        .items_center()
        .justify_center()
        .when(active, |button| button.bg(cx.theme().danger.opacity(0.14)))
        .hover(|style| style.bg(cx.theme().muted))
        .child(
            Icon::default()
                .path("icons/mic.svg")
                .size(px(14.))
                .text_color(color),
        )
        .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
            if !this.voice.enabled || this.voice.missing_api_key {
                this.show_toast(
                    Toast {
                        title: this.text(TextKey::VoiceInput).into(),
                        body: this.text(TextKey::VoiceInputUnavailable).into(),
                    },
                    false,
                    cx,
                );
                return;
            }
            if this.voice.transcribing {
                return;
            }
            if this.voice.listening {
                this.dispatch(DesktopIntent::Voice(tact_desktop_core::VoiceCommand::Stop));
                this.voice.listening = false;
                this.voice.transcribing = true;
            } else {
                this.dispatch(DesktopIntent::Voice(tact_desktop_core::VoiceCommand::Start));
                this.voice.listening = true;
            }
            cx.notify();
        }))
}

fn composer_insert_button(
    id: &'static str,
    label: &'static str,
    aria_label: &'static str,
    insertion: &'static str,
    cx: &mut Context<DesktopRoot>,
) -> impl IntoElement {
    gpui_base::Button::new(id)
        .role(Role::Button)
        .tab_stop(true)
        .aria_label(aria_label)
        .cursor_pointer()
        .rounded(px(8.))
        .size(px(24.))
        .flex()
        .items_center()
        .justify_center()
        .text_size(px(12.))
        .text_color(cx.theme().muted_foreground)
        .hover(|style| style.bg(cx.theme().muted))
        .child(label)
        .on_click(cx.listener(move |this, _: &ClickEvent, window, cx| {
            this.prompt.update(cx, |prompt, cx| {
                let draft = prompt.draft(cx).to_string();
                prompt.set_draft(format!("{draft}{insertion}"), window, cx);
                prompt.focus(window, cx);
            });
            let draft = this.prompt.read(cx).draft(cx).to_string();
            this.refresh_slash_overlay(&draft, cx);
        }))
}

/// The tab's place in the inspector strip.
///
/// The strip paints this order, the digit shortcuts pick by it, and the
/// content transition reads it to know which way the user travelled.
const fn inspector_tab_position(tab: InspectorTab) -> u64 {
    match tab {
        InspectorTab::Run => 0,
        InspectorTab::Context => 1,
        InspectorTab::Goals => 2,
        InspectorTab::Subagents => 3,
        InspectorTab::Background => 4,
    }
}

/// Cubic ease-out: fast departure, soft landing. The curve the shell's
/// transitions share.
fn ease_out_cubic(t: f32) -> f32 {
    1.0 - (1.0 - t).powi(3)
}

fn next_inspector(tab: InspectorTab) -> InspectorTab {
    match tab {
        InspectorTab::Run => InspectorTab::Context,
        InspectorTab::Context => InspectorTab::Goals,
        InspectorTab::Goals => InspectorTab::Subagents,
        InspectorTab::Subagents => InspectorTab::Background,
        InspectorTab::Background => InspectorTab::Run,
    }
}

fn previous_inspector(tab: InspectorTab) -> InspectorTab {
    match tab {
        InspectorTab::Run => InspectorTab::Background,
        InspectorTab::Context => InspectorTab::Run,
        InspectorTab::Goals => InspectorTab::Context,
        InspectorTab::Subagents => InspectorTab::Goals,
        InspectorTab::Background => InspectorTab::Subagents,
    }
}

fn find_command(key: &str) -> Option<&'static CommandDescriptor> {
    tact_catalog::builtins()
        .entries()
        .find(|entry| command_key(&entry.id) == key)
}

fn command_key(id: &CommandId) -> String {
    match id {
        CommandId::Builtin(command) => format!("builtin:{}", command.name()),
        CommandId::BuiltinPath { path, .. } => format!("builtin:{}", path.join(":")),
        CommandId::Cli(entry) => format!("cli:{}", entry.as_str()),
        CommandId::Setting(entry) => format!("setting:{}", entry.as_str()),
        CommandId::Composer(entry) => format!("composer:{}", entry.as_str()),
        CommandId::DynamicSkill(name) => format!("skill:{name}"),
    }
}

fn choice_values(id: CommandId, snapshot: &DesktopSnapshot) -> Vec<(String, String)> {
    let locale = snapshot.language;
    let source = find_command(&command_key(&id))
        .and_then(|entry| entry.args.first())
        .and_then(|arg| match arg.value {
            ArgumentValue::Choice(source) => Some(source),
            ArgumentValue::FreeText => None,
        });
    match source {
        Some(ChoiceSource::FilesAndImages) => vec![(
            i18n::text(locale, TextKey::ChooseFile).into(),
            "files".into(),
        )],
        Some(ChoiceSource::Skills) => snapshot
            .extensions
            .snapshot
            .skills
            .iter()
            .map(|skill| (skill.name.clone(), skill.name.clone()))
            .collect(),
        Some(ChoiceSource::Plugins) => snapshot
            .extensions
            .snapshot
            .plugins
            .iter()
            .map(|plugin| (plugin.name.clone(), plugin.name.clone()))
            .collect(),
        Some(ChoiceSource::McpServers) => match &snapshot.surface {
            Some(SurfaceSnapshot::McpServers(servers)) => servers
                .iter()
                .map(|server| (server.name.clone(), server.name.clone()))
                .collect(),
            _ => Vec::new(),
        },
        Some(ChoiceSource::HookSources) => match &snapshot.surface {
            Some(SurfaceSnapshot::Hooks(hooks)) => hooks
                .trusted
                .iter()
                .chain(hooks.pending.iter())
                .map(|hook| (hook.source.clone(), hook.source.clone()))
                .collect(),
            _ => Vec::new(),
        },
        Some(ChoiceSource::Goals) => snapshot
            .inspector
            .goals
            .iter()
            .filter_map(|goal| {
                goal.snapshot
                    .as_ref()
                    .map(|goal| (goal.title.clone(), goal.id.clone()))
            })
            .collect(),
        Some(ChoiceSource::Fixed(set)) => match set {
            tact_catalog::FixedChoiceSet::ReasoningEffort => vec![
                (
                    i18n::text(locale, TextKey::ReasoningLow).into(),
                    "low".into(),
                ),
                (
                    i18n::text(locale, TextKey::ReasoningMedium).into(),
                    "medium".into(),
                ),
                (
                    i18n::text(locale, TextKey::ReasoningHigh).into(),
                    "high".into(),
                ),
                (
                    i18n::text(locale, TextKey::ReasoningExtraHigh).into(),
                    "xhigh".into(),
                ),
                (
                    i18n::text(locale, TextKey::ReasoningMax).into(),
                    "max".into(),
                ),
            ],
            tact_catalog::FixedChoiceSet::PermissionMode => vec![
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
            tact_catalog::FixedChoiceSet::Theme => vec![
                (i18n::text(locale, TextKey::Light).into(), "light".into()),
                (i18n::text(locale, TextKey::Dark).into(), "dark".into()),
            ],
            tact_catalog::FixedChoiceSet::ThemeFamily => DesktopTheme::ALL
                .iter()
                .map(|theme| (theme.label().into(), theme.value().into()))
                .collect(),
            tact_catalog::FixedChoiceSet::Language => vec![
                (i18n::text(locale, TextKey::English).into(), "en".into()),
                ("中文".into(), "zh".into()),
            ],
            tact_catalog::FixedChoiceSet::Boolean => {
                vec![
                    (i18n::text(locale, TextKey::On).into(), "true".into()),
                    (i18n::text(locale, TextKey::Off).into(), "false".into()),
                ]
            }
        },
        None => Vec::new(),
    }
}

fn setting_value(id: SettingId, text: &str) -> FormValue {
    match id {
        SettingId::Notifications
        | SettingId::HookOutput
        | SettingId::MicroCompact
        | SettingId::TokioConsole
        | SettingId::SkillBodyAutoInject => FormValue::Setting(
            id,
            SettingValue::Bool(matches!(
                text.trim().to_ascii_lowercase().as_str(),
                "true" | "on" | "yes" | "1"
            )),
        ),
        SettingId::ReasoningEffort
        | SettingId::PermissionMode
        | SettingId::Theme
        | SettingId::ThemeFamily
        | SettingId::Language => FormValue::Setting(id, SettingValue::Choice(text.trim().into())),
        _ => FormValue::Setting(id, SettingValue::Text(text.trim().into())),
    }
}

fn surface_signature(surface: &SurfaceSnapshot) -> String {
    format!("{surface:?}")
}

fn surface_reader_markdown(
    kind: ReaderKind,
    surface: &SurfaceSnapshot,
    locale: tact_catalog::CatalogLocale,
) -> Option<String> {
    match (kind, surface) {
        (ReaderKind::SystemPrompt, SurfaceSnapshot::SystemPrompt(prompt)) => Some(prompt.clone()),
        (ReaderKind::Stats, SurfaceSnapshot::Stats(stats)) => Some(format!(
            "# {}\n\n- {}: {}\n- {}: {}\n- {}: {}\n- {}: {}\n- {}: {}\n- {}: {}\n- {}: {} ms",
            i18n::text(locale, TextKey::SessionStatistics),
            i18n::text(locale, TextKey::Turns),
            stats.turns_taken,
            i18n::text(locale, TextKey::Prompt),
            stats.prompt_tokens,
            i18n::text(locale, TextKey::Completion),
            stats.completion_tokens,
            i18n::text(locale, TextKey::Total),
            stats.total_tokens,
            i18n::text(locale, TextKey::Cached),
            stats.cache_hit_tokens,
            i18n::text(locale, TextKey::Reasoning),
            stats.reasoning_tokens,
            i18n::text(locale, TextKey::Elapsed),
            stats.elapsed_ms
        )),
        (ReaderKind::History, SurfaceSnapshot::History(entries)) => {
            let mut markdown = format!("# {}\n\n", i18n::text(locale, TextKey::TaskHistory));
            for entry in entries {
                markdown.push_str(&format!(
                    "- **{}** — {}\n  - {}\n",
                    entry.timestamp, entry.task, entry.summary
                ));
            }
            Some(markdown)
        }
        _ => None,
    }
}

#[cfg(test)]
mod tests;
