use ratatui::{
    Frame,
    layout::Rect,
    style::Style,
    text::{Line, Span},
    widgets::Borders,
};

use crate::{
    render::{renderable::Renderable, util::wrap_line},
    theme::Theme,
    widgets::state::App,
};

use agent_tui_kit::render::log::render_log_panel_pure;
use agent_tui_kit::state::{LogCoordinator, LogItemKind, LogScroll, SkillEntry, log_indent_at};

/// Rows of the panel's content area given up above the first log row.
///
/// The log can pin the current turn's prompt as a header so it stays readable
/// once a long turn pushes it off the top. When it is shown, the scrollable
/// viewport starts one row lower and is one row shorter — nothing else in the
/// panel moves.
///
/// `log_scroll.height` is the one value the renderer and the pointer path both
/// read, so the reservation is expressed by shortening it. A click is then
/// mapped by `log_hit` against exactly the rows that were drawn.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
enum PinnedRow {
    /// No header: the viewport starts at the content area's first row.
    #[default]
    None,
    /// A one-line header owns the content area's first row.
    Prompt,
}

impl PinnedRow {
    const fn rows(self) -> u16 {
        match self {
            Self::None => 0,
            Self::Prompt => 1,
        }
    }
}

/// Whether the current turn's prompt has scrolled out of the viewport.
///
/// Only the *current* turn's prompt is pinned. An earlier turn's prompt is
/// ordinary history: re-showing it would claim the reader is still working on
/// it, and the header has exactly one row to give.
/// The physical rows of the current turn's prompt, first row first.
///
/// A prompt is stored one [`LogItemKind::User`] item per input line, so the
/// last `User` row is the prompt's *tail*, not its start. Walk back over the
/// contiguous run to find where the reader's words begin — the header shows the
/// first line, and a tail would show the end of a pasted block.
fn current_prompt_rows(app: &App) -> Option<std::ops::RangeInclusive<usize>> {
    // A header is only meaningful while the turn it describes is in flight.
    // `task_start_time` is the same field the live stats row reads, so the two
    // turn-boundary affordances cannot disagree about whether a turn is
    // running. Without this, scrolling up after a turn finished pinned the
    // *previous* turn's prompt — exactly the claim the doc above forbids.
    app.task_start_time?;
    let last = app
        .log
        .items
        .iter()
        .rposition(|item| item.kind == LogItemKind::User)?;
    let mut first = last;
    while first > 0 && app.log.items[first - 1].kind == LogItemKind::User {
        first -= 1;
    }
    Some(first..=last)
}

fn prompt_needs_pinning(app: &App, reserve: u16, area: Rect) -> bool {
    let Some(rows) = current_prompt_rows(app) else {
        return false;
    };
    let phys = *rows.start();
    // Too short to give up a row: keep the body readable instead.
    let content = area
        .height
        .saturating_sub(2)
        .saturating_sub(reserve)
        .saturating_sub(1);
    if content < PINNED_MIN_BODY_ROWS {
        return false;
    }
    // Only when that row has actually scrolled above the viewport — whether the
    // reader is following the tail or has scrolled back into history. If it is
    // still visible, the header would repeat a row the reader can already see.
    //
    // The index cache can be one frame behind (a just-added prompt is not in
    // last frame's visible_indices yet); return false until the cache catches
    // up rather than pinning a row that is still on screen.
    let Some(logical) = app
        .log_scroll
        .visible_indices()
        .iter()
        .position(|&p| p == phys)
    else {
        return false;
    };
    let Some(visual_start) = app.log_scroll.visual_start_at(logical) else {
        return false;
    };
    visual_start < app.log_viewport_top()
}

/// Body rows that must remain below a pinned prompt before it is worth drawing.
const PINNED_MIN_BODY_ROWS: u16 = 2;

/// Render the Log panel: wrapping, scrolling, and mouse selection.
///
/// # Pipeline overview
///
/// ```text
///  Phase 0          Phase 1              Phase 2           Phase 3
///  physical ──→     logical ──→          visual viewport   TextCell + render
///  messages         wrap_line            scroll clip       + overlays
///       │                │                     │                  │
///       ▼                ▼                     ▼                  ▼
///  visible_indices   visual_cache         visual_scroll      LogColumnRenderer
/// ```
///
/// Phase 0-2 (cache rebuild) is the mutable `prepare_log_frame`; Phase 3 is the
/// pure `render_log_panel_pure` (reads the built caches), now hosted in
/// `agent_tui_kit::render::log`.
pub(crate) fn render_log_panel(frame: &mut Frame, area: Rect, app: &mut App) {
    render_log_panel_with_borders(frame, area, app, Borders::ALL);
}

/// Like [`render_log_panel`], but allows omitting the bottom border so a sticky
/// task strip can continue the same chrome under the Log.
pub(crate) fn render_log_panel_with_borders(
    frame: &mut Frame,
    area: Rect,
    app: &mut App,
    borders: Borders,
) {
    let messages = app.msgs();
    // Field-level disjoint borrows: `app.stream()` (a whole-`App` method)
    // cannot coexist with `&mut app.log_scroll`, so read the parse state
    // straight off the session field.
    let stream_buffer = app.session.stream().buffer.as_str();
    // While a task is in flight the kit draws the live stats line on the Log's
    // last content row; the viewport gives that row up so no log line hides
    // behind it. Read straight off the field — `render_ctx()` would borrow the
    // whole `App` against `prepare_log_frame`'s `&mut app.log_scroll`.
    let reserve = agent_tui_kit::render::stats_line::live_stats_reserve(
        area,
        borders,
        app.task_start_time.is_some(),
    );
    // Decided once, before the caches are rebuilt: `prepare_log_frame` shrinks
    // the viewport by this row and the pointer path maps against the same
    // value, so the two cannot disagree about where the first log row is.
    let pinned = if prompt_needs_pinning(app, reserve, area) {
        PinnedRow::Prompt
    } else {
        PinnedRow::None
    };
    // Pinning takes a row out of the viewport. When the reader is following
    // the tail, re-arm the bottom sentinel so the newest row stays visible;
    // without this the one-row height change leaves the viewport above the
    // tail until the next append.
    if pinned == PinnedRow::Prompt && app.log_scroll.follow {
        app.log_scroll.visual_top = usize::MAX;
    }
    // Fold decisions are captured in one pass: turn boundaries, card spans,
    // narration runs, then the fold table. They used to be computed in two
    // different frames (`FoldLayout::capture` read the set that
    // `prepare_log_frame` only then rebuilt), which let a turn that had just
    // ended fold as if it were still open.
    let projection = app.log_projection();
    prepare_log_frame(
        &mut app.log_scroll,
        &app.log,
        stream_buffer,
        &app.skills_data,
        &app.theme,
        messages,
        area,
        borders,
        reserve,
        pinned,
        &projection,
    );
    app.log_scroll.set_projection(projection);
    let row_hits = app.build_log_hit_map();
    let output = {
        let ctx = app.render_ctx();
        render_log_panel_pure(frame, area, &ctx, borders)
    };
    app.mouse
        .replace_log_frame_hits(row_hits, output.open_actions, output.cancel_buttons);
    if pinned == PinnedRow::Prompt {
        draw_pinned_prompt(frame, area, app);
    }
}

/// Draw the current turn's prompt on the row reserved above the log.
///
/// One row only, so a multi-line prompt is flattened: the first line is kept
/// and the rest is elided. The `💬` prefix the log row carries is dropped — the
/// header already reads as the reader's own words, and the glyph would cost two
/// columns of a line that is short by definition.
fn draw_pinned_prompt(frame: &mut Frame, area: Rect, app: &App) {
    let Some(rows) = current_prompt_rows(app) else {
        return;
    };
    let raw = app.log.items[*rows.start()].raw.trim_start();
    let raw = raw.strip_prefix('💬').unwrap_or(raw).trim_start();
    if raw.is_empty() {
        return;
    }

    let theme = app.theme;
    let width = area.width.saturating_sub(3) as usize; // borders + leading space
    // `> ` costs two columns of the row, so the text gets what is left.
    let text = elide_to_width(raw, width.saturating_sub(2));
    let line = Line::from(vec![
        Span::styled("> ", Style::default().fg(theme.accent)),
        Span::styled(text, Style::default().fg(theme.fg)),
    ]);
    frame.render_widget(
        ratatui::widgets::Paragraph::new(line),
        Rect::new(area.x + 1, area.y + 1, area.width.saturating_sub(2), 1),
    );
}

/// Truncate `text` to `max` display columns, ending with `…` when it does not
/// fit. Counts display width, not chars, so a CJK prompt does not overflow.
fn elide_to_width(text: &str, max: usize) -> String {
    use unicode_width::{UnicodeWidthChar, UnicodeWidthStr};

    if max == 0 {
        return String::new();
    }
    if text.width() <= max {
        return text.to_string();
    }
    let budget = max.saturating_sub(1); // the ellipsis
    let mut used = 0;
    let mut out = String::new();
    for ch in text.chars() {
        let w = ch.width().unwrap_or(0);
        if used + w > budget {
            break;
        }
        used += w;
        out.push(ch);
    }
    out.push('…');
    out
}

/// Phase 0-2: rebuild the scroll/layout caches (mutable). Runs once per frame
/// before the pure render pass.
///
/// Arguments mirror the disjoint `App` fields it reads; they will be grouped
/// into a prepare-input struct once the remaining panels migrate.
#[allow(clippy::too_many_arguments)]
fn prepare_log_frame(
    log_scroll: &mut LogScroll,
    log: &LogCoordinator,
    stream_buffer: &str,
    skills_data: &[SkillEntry],
    theme: &Theme,
    messages: agent_tui_kit::i18n::Messages,
    area: Rect,
    borders: Borders,
    reserve: u16,
    pinned: PinnedRow,
    projection: &agent_tui_kit::render::projection::LogProjection,
) {
    let top = u16::from(borders.contains(Borders::TOP));
    let bottom = u16::from(borders.contains(Borders::BOTTOM));
    let left = u16::from(borders.contains(Borders::LEFT));
    let right = u16::from(borders.contains(Borders::RIGHT));

    // 这行是算**面板内容区的实际可用高度**。
    // area.height = Border Block 的整个矩形高度
    // ┌─ Log ──────────────┐  ← area.y + 0  (上边框，占 1 行)
    // │                     │  ← area.y + 1  (内容区第 1 行)
    // │   actual content    │  ← ...
    // │                     │  ← area.y + area.height - 2 (内容区最后一行)
    // └─────────────────────┘  ← area.y + area.height - 1 (下边框，占 1 行)
    // area.height.saturating_sub(top+bottom) = 内容区可用行数 = visible_height
    // `reserve` is the live stats line's row: it is *inside* the box, on the
    // content area's last row, so it comes out of the scrollable height while
    // the border stays where it is.
    log_scroll.height = area
        .height
        .saturating_sub(top + bottom + reserve + pinned.rows());
    // Published before anything draws: the pointer path reads this to map a
    // click back to a log row, so it must already be set by the time the next
    // event arrives.
    log_scroll.pinned_top_inset = if borders.contains(Borders::TOP) {
        pinned.rows()
    } else {
        0
    };
    let visible_height = log_scroll.height as usize;
    // 两行做两件事：
    // 和 `height` 同样的 `saturating_sub`：
    // area.width = 整个 Block 的列宽
    // ┌─ Log ──────────────────┐
    // │                        │  ← area.width - left - right = 内容区可用列宽
    // └────────────────────────┘
    //     ↑ 左边框         ↑ 右边框
    let max_width = area.width.saturating_sub(left + right) as usize;
    // 防止 `wrap_line` 拿到 0 宽度：
    let wrap_width = if max_width > 0 { max_width } else { 1 };
    // Remember the content width: streamed tables are laid out against this
    // width at build time so they never need post-hoc char wrapping.
    log_scroll.width = wrap_width as u16;

    let generation = agent_tui_kit::state::LogGeneration {
        items: log.items.len(),
        fold_rev: projection.rev,
    };
    // Rebuild the logical→physical index and reverse map as one operation so
    // their generation keys can never drift apart.
    log_scroll.rebuild_visible_indices(generation, log.items.len(), |phys| projection.hides(phys));
    let mut total_logical = log_scroll.visible_len();
    // Stream buffer occupies the last logical row while tokens are arriving.
    if !stream_buffer.is_empty() {
        total_logical += 1;
    }

    // Every stored row carries its source kind, so the render path never has
    // to infer user/system ownership from raw prefixes or indentation.

    // Phase 1: logical → visual wrap cache.
    //
    // ```text
    //  logical 0: "hello world this is very long"
    //       │ wrap_line(width)
    //       ▼
    //  visual  [0]"hello world " [1]"this is " [2]"very long"
    //
    //  visual_start_cache = [0, 3, 5, ...]   ← prefix sum: logical i starts at visual[j]
    //  visual_cache       = [line0, line1, line2, ...]
    // ```
    //
    // Rebuild when message count, panel width, or theme changes.
    let cache_key = agent_tui_kit::state::VisualCacheKey {
        generation,
        width: wrap_width as u16,
        theme: theme.name,
    };
    let cache_valid = log_scroll.visual_cache_matches(cache_key);

    if !cache_valid {
        let mut visual_cache = Vec::new();
        let mut visual_start_cache = vec![0];

        // Build once for the whole rebuild — not once per line.
        let skill_names = super::slash_style::skill_name_set(skills_data);
        let user_prefix_tmpl = messages.user_msg_prefix;
        let user_cont_tmpl = messages.user_msg_cont;

        for logical_i in 0..total_logical {
            // Whole-Markdown messages reserve one logical row; its visual
            // height comes from the cached MarkdownCell (parsed once per
            // width), and the rows are blank placeholders so the prefix-sum
            // cache stays consistent (same pattern as tool placeholder rows).
            if let Some(phys_idx) = log_scroll.visible_index(logical_i)
                && let Some(cell) = log
                    .items
                    .get(phys_idx)
                    .and_then(|item| item.markdown_cell.as_ref())
            {
                let rows = cell.height(wrap_width as u16) as usize;
                visual_cache.extend(std::iter::repeat_n(Line::default(), rows));
                visual_start_cache.push(visual_cache.len());
                continue;
            }

            let line = if let Some(phys_idx) = log_scroll.visible_index(logical_i) {
                let item = &log.items[phys_idx];
                if super::cells::separator::is_task_end_separator(&item.raw)
                    || item.line.spans.is_empty()
                {
                    Line::default()
                } else {
                    super::log_style::restyle_log_line_with_skills(
                        &item.line,
                        &item.raw,
                        theme,
                        item.kind,
                        &skill_names,
                        user_prefix_tmpl,
                        user_cont_tmpl,
                    )
                }
            } else {
                // Last logical row: live stream text. Uses the same fg as the
                // final flushed rows so completing a reply does not recolor it.
                Line::from(Span::styled(stream_buffer, theme.fg))
            };
            let wrapped = if let Some(phys_idx) = log_scroll.visible_index(logical_i) {
                if super::cells::separator::is_task_end_separator(&log.items[phys_idx].raw) {
                    vec![Line::default()]
                } else {
                    let item = &log.items[phys_idx];
                    let indent = log_indent_at(log, phys_idx) as usize;
                    // A row that wears a bar pays for it out of the same budget
                    // the indent comes from, and gets the bar on **every** row
                    // it wraps into: the bar is the container's left rail, so a
                    // continuation without it is a hole in the rail. A Markdown
                    // row does this itself (`MarkdownCell::with_gutter`); this
                    // is the text-row half of the same rule.
                    let gutter = item.gutter;
                    let gutter_cols = gutter.map_or(0, |g| g.cols()) as usize;
                    // A task-stats row is centered like the live band that
                    // preceded it, and the pad is baked **into the line only**:
                    // `raw` is what the `⎘` byte mapping reads, so padding it
                    // would shift that hit test. The click path recomputes the
                    // same pad through `stats_line::stats_row_pad`.
                    let pad = if crate::widgets::state::is_task_stats_line(&item.raw) {
                        agent_tui_kit::render::stats_line::stats_row_pad(
                            wrap_width,
                            indent as u16,
                            unicode_width::UnicodeWidthStr::width(item.raw.as_str()),
                        ) as usize
                    } else {
                        0
                    };
                    let mut wrapped = wrap_line(
                        &line,
                        wrap_width.saturating_sub(indent + gutter_cols + pad).max(1),
                    );
                    if pad > 0 && !wrapped.is_empty() {
                        // `render_line` gives a bg-less span the row's surface
                        // colour, so plain spaces are enough here.
                        wrapped[0].spans.insert(0, Span::raw(" ".repeat(pad)));
                    }
                    if let Some(gutter) = gutter {
                        let bar = Span::styled(
                            gutter.glyph,
                            Style::default().fg(gutter.color).bg(theme.bg),
                        );
                        for line in &mut wrapped {
                            line.spans.insert(0, bar.clone());
                        }
                    }
                    wrapped
                }
            } else {
                // The stream row uses the same reply indent as its TextCell.
                let indent = (super::util::LOG_THINKING_INDENT + 1) as usize;
                wrap_line(&line, wrap_width.saturating_sub(indent).max(1))
            };
            // A folded run is one logical row: the summary cell paints over
            // the row it starts at, exactly like a tool cell paints over its
            // placeholder rows. Reserve its height here so the prefix sum
            // matches what will be drawn.
            let wrapped_rows = wrapped.len();
            if let Some(phys_idx) = log_scroll.visible_index(logical_i)
                && let Some(rows) = projection.folded_rows_at(phys_idx)
            {
                // A folded fold — a tool run or a mixed activity region — is one
                // logical row whose summary cell paints over it. Reserving its
                // height here keeps the prefix sum matching what will be drawn.
                visual_cache.extend(std::iter::repeat_n(Line::default(), rows));
            } else {
                let _ = wrapped_rows;
                visual_cache.extend(wrapped);
            }
            visual_start_cache.push(visual_cache.len());
        }
        log_scroll.set_visual_layout(cache_key, visual_cache, visual_start_cache);
    }

    // Phase 2: map logical scroll offset to a visual viewport.
    //
    // ```text
    //  total_visual = 1200 lines, visible_height = 20, offset = 15 (logical)
    //
    //  visual lines:  ... [178][179][180]...[199][200] ...
    //                              └──── viewport ────┘
    //  visual_scroll = visual_start_cache[15] = 180
    //  end_visual    = visual_scroll + visible_height = 200
    // ```
    let total_visual = *log_scroll.visual_starts().last().unwrap_or(&0);
    let max_visual_scroll = total_visual.saturating_sub(visible_height);
    // The visual position is authoritative: clamp the bottom sentinel
    // (`usize::MAX`) and out-of-range values to the true visual bottom.
    let visual_scroll = if log_scroll.visual_top == usize::MAX {
        max_visual_scroll
    } else {
        log_scroll.visual_top.min(max_visual_scroll)
    };
    log_scroll.visual_top = visual_scroll;
    let vs_cache = log_scroll.visual_starts();
    // Derive the logical offset mirror (row containing the viewport top) for
    // read-only consumers such as mouse hit-testing and the code-card popup.
    let logical_scroll = vs_cache
        .partition_point(|&start| start <= visual_scroll)
        .saturating_sub(1)
        .min(total_logical.saturating_sub(1));
    log_scroll.offset = logical_scroll.min(u16::MAX as usize) as u16;
}
