//! Interactive session chooser for `tact-ui resume`.
//!
//! This runs *before* the agent TUI: it lists the project's persisted sessions
//! in recency order, lets the user filter by title or id, and returns the
//! selected id. Keeping it outside the main TUI loop means the chosen session
//! is known before a host session is locked and an agent is built.

use std::io::{self, IsTerminal};

use agent_tui_kit::widgets::list_popup::window_offset;
use chrono::{DateTime, Utc};
use crossterm::{
    cursor::{Hide, Show},
    event::{Event, KeyCode, KeyEvent, KeyEventKind, KeyModifiers, read},
    execute,
    terminal::{EnterAlternateScreen, LeaveAlternateScreen, disable_raw_mode, enable_raw_mode},
};
use ratatui::{
    Frame, Terminal,
    backend::CrosstermBackend,
    layout::{Alignment, Constraint, Direction, Layout, Rect},
    style::{Modifier, Style},
    text::{Line, Span},
    widgets::{Block, Borders, Paragraph},
};
use tact::store::SessionSummary;
use unicode_width::{UnicodeWidthChar, UnicodeWidthStr};

use crate::{i18n::Language, theme::Theme};

/// Pick one session interactively.
///
/// Returns the chosen session id, or `None` when the user cancels (Esc/Ctrl+C
/// or EOF). A non-interactive stdin/stdout is rejected with a hint to pass an
/// id or `--last` instead.
pub async fn pick_session(sessions: Vec<SessionSummary>) -> anyhow::Result<Option<String>> {
    if sessions.is_empty() {
        return Ok(None);
    }
    if !io::stdin().is_terminal() || !io::stdout().is_terminal() {
        anyhow::bail!(
            "interactive session picker needs a terminal; pass SESSION_ID or --last instead"
        );
    }

    let settings = tact::config::try_settings();
    let theme_name = crate::theme_detection::resolve_theme(
        settings
            .as_ref()
            .map(|settings| settings.ui.theme.as_str())
            .unwrap_or(""),
    );
    let theme = Theme::from(theme_name);
    let language = settings
        .as_ref()
        .and_then(|settings| Language::parse(&settings.ui.language))
        .unwrap_or(Language::English);

    let mut state = SessionPickerState::new(sessions);
    let mut terminal = PickerTerminal::enter()?;

    loop {
        let now = Utc::now();
        terminal.terminal.draw(|frame| {
            render_session_picker(frame, frame.area(), &state, &theme, language, now);
        })?;

        // A one-shot blocking read per event: aborting a long-lived EventStream
        // reader on the way into the agent TUI could otherwise leave a second
        // consumer racing for stdin.
        let event = tokio::task::spawn_blocking(read).await??;
        if let Event::Key(key) = event {
            match handle_picker_key(&mut state, key) {
                PickerAction::Continue => {}
                PickerAction::Confirm => {
                    return Ok(state.selected_session().map(|session| session.id.clone()));
                }
                PickerAction::Cancel => return Ok(None),
            }
        }
    }
}

/// Owns raw mode + the alternate screen so every exit path restores the
/// terminal, including errors while drawing or reading input.
struct PickerTerminal {
    terminal: Terminal<CrosstermBackend<io::Stdout>>,
}

impl PickerTerminal {
    fn enter() -> anyhow::Result<Self> {
        enable_raw_mode()?;
        let mut stdout = io::stdout();
        if let Err(error) = execute!(stdout, EnterAlternateScreen, Hide) {
            let _ = disable_raw_mode();
            return Err(error.into());
        }
        match Terminal::new(CrosstermBackend::new(stdout)) {
            Ok(terminal) => Ok(Self { terminal }),
            Err(error) => {
                let _ = disable_raw_mode();
                let _ = execute!(io::stdout(), LeaveAlternateScreen, Show);
                Err(error.into())
            }
        }
    }
}

impl Drop for PickerTerminal {
    fn drop(&mut self) {
        let _ = disable_raw_mode();
        let _ = execute!(self.terminal.backend_mut(), LeaveAlternateScreen, Show);
        let _ = self.terminal.show_cursor();
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum PickerAction {
    Continue,
    Confirm,
    Cancel,
}

/// The filtered session list and its cursor.
#[derive(Debug, Clone)]
pub(crate) struct SessionPickerState {
    /// All sessions, ordered by most recent activity first.
    sessions: Vec<SessionSummary>,
    /// Indices into `sessions` matching the current query, in display order.
    visible: Vec<usize>,
    /// Cursor position inside `visible`.
    selected: usize,
    query: String,
}

impl SessionPickerState {
    pub(crate) fn new(mut sessions: Vec<SessionSummary>) -> Self {
        // The store already returns recency order; sorting here keeps the
        // picker's order deterministic if another caller hands us a different
        // order or two sessions share a timestamp.
        sessions.sort_by(|left, right| {
            right
                .updated_at
                .cmp(&left.updated_at)
                .then_with(|| left.id.cmp(&right.id))
        });
        let mut state = Self {
            sessions,
            visible: Vec::new(),
            selected: 0,
            query: String::new(),
        };
        state.refilter();
        state
    }

    fn refilter(&mut self) {
        self.visible.clear();
        if self.query.trim().is_empty() {
            self.visible.extend(0..self.sessions.len());
        } else {
            let mut matches: Vec<(i32, usize)> = self
                .sessions
                .iter()
                .enumerate()
                .filter_map(|(index, session)| {
                    let title = session.title.as_deref().unwrap_or("");
                    let score = tact_catalog::fuzzy_score(&self.query, title)
                        .into_iter()
                        .chain(tact_catalog::fuzzy_score(&self.query, &session.id))
                        .max()?;
                    Some((score, index))
                })
                .collect();
            matches.sort_by(|(left_score, left_index), (right_score, right_index)| {
                right_score
                    .cmp(left_score)
                    .then_with(|| left_index.cmp(right_index))
            });
            self.visible
                .extend(matches.into_iter().map(|(_, index)| index));
        }
        if self.visible.is_empty() {
            self.selected = 0;
        } else if self.selected >= self.visible.len() {
            self.selected = self.visible.len() - 1;
        }
    }

    pub(crate) fn query(&self) -> &str {
        &self.query
    }

    pub(crate) fn push_query(&mut self, ch: char) {
        self.query.push(ch);
        self.selected = 0;
        self.refilter();
    }

    pub(crate) fn pop_query(&mut self) {
        if self.query.pop().is_some() {
            self.selected = 0;
            self.refilter();
        }
    }

    pub(crate) fn clear_query(&mut self) {
        if !self.query.is_empty() {
            self.query.clear();
            self.selected = 0;
            self.refilter();
        }
    }

    pub(crate) fn visible_len(&self) -> usize {
        self.visible.len()
    }

    /// Move the cursor by `delta`, clamped to the visible rows.
    pub(crate) fn move_by(&mut self, delta: i32) {
        if self.visible.is_empty() {
            self.selected = 0;
            return;
        }
        let last = (self.visible.len() - 1) as i32;
        self.selected = (self.selected as i32 + delta).clamp(0, last) as usize;
    }

    pub(crate) fn selected_session(&self) -> Option<&SessionSummary> {
        self.visible
            .get(self.selected)
            .and_then(|index| self.sessions.get(*index))
    }

    pub(crate) fn visible_sessions(&self) -> impl Iterator<Item = &SessionSummary> {
        self.visible
            .iter()
            .filter_map(|index| self.sessions.get(*index))
    }
}

/// Handle one key event for the picker.
pub(crate) fn handle_picker_key(state: &mut SessionPickerState, key: KeyEvent) -> PickerAction {
    if key.kind != KeyEventKind::Press {
        return PickerAction::Continue;
    }
    let control = key.modifiers.contains(KeyModifiers::CONTROL);
    let alt = key.modifiers.contains(KeyModifiers::ALT);
    match key.code {
        KeyCode::Esc => {
            if state.query().is_empty() {
                PickerAction::Cancel
            } else {
                // First Esc clears the filter, second Esc leaves the picker.
                state.clear_query();
                PickerAction::Continue
            }
        }
        KeyCode::Char('c') | KeyCode::Char('C') if control => PickerAction::Cancel,
        KeyCode::Char('u') | KeyCode::Char('U') if control => {
            state.clear_query();
            PickerAction::Continue
        }
        KeyCode::Char('p') | KeyCode::Char('P') if control => {
            state.move_by(-1);
            PickerAction::Continue
        }
        KeyCode::Char('n') | KeyCode::Char('N') if control => {
            state.move_by(1);
            PickerAction::Continue
        }
        KeyCode::Up => {
            state.move_by(-1);
            PickerAction::Continue
        }
        KeyCode::Down => {
            state.move_by(1);
            PickerAction::Continue
        }
        KeyCode::PageUp => {
            state.move_by(-10);
            PickerAction::Continue
        }
        KeyCode::PageDown => {
            state.move_by(10);
            PickerAction::Continue
        }
        KeyCode::Home => {
            state.move_by(-(state.visible_len() as i32));
            PickerAction::Continue
        }
        KeyCode::End => {
            state.move_by(state.visible_len() as i32);
            PickerAction::Continue
        }
        KeyCode::Backspace => {
            state.pop_query();
            PickerAction::Continue
        }
        KeyCode::Enter => {
            if state.selected_session().is_some() {
                PickerAction::Confirm
            } else {
                PickerAction::Continue
            }
        }
        KeyCode::Char(ch) if !control && !alt => {
            state.push_query(ch);
            PickerAction::Continue
        }
        _ => PickerAction::Continue,
    }
}

struct PickerText {
    language: Language,
}

impl PickerText {
    fn title(&self) -> &'static str {
        match self.language {
            Language::English => " Resume a session ",
            Language::Chinese => " 恢复会话 ",
        }
    }

    fn filter_placeholder(&self) -> &'static str {
        match self.language {
            Language::English => "type to filter by title or id",
            Language::Chinese => "输入以按标题或 ID 筛选",
        }
    }

    fn hint_nav(&self) -> &'static str {
        match self.language {
            Language::English => " Select ",
            Language::Chinese => " 选择 ",
        }
    }

    fn hint_filter(&self) -> &'static str {
        match self.language {
            Language::English => " Filter ",
            Language::Chinese => " 筛选 ",
        }
    }

    fn hint_resume(&self) -> &'static str {
        match self.language {
            Language::English => " Resume ",
            Language::Chinese => " 恢复 ",
        }
    }

    fn hint_cancel(&self) -> &'static str {
        match self.language {
            Language::English => " Cancel ",
            Language::Chinese => " 取消 ",
        }
    }

    fn no_match(&self) -> &'static str {
        match self.language {
            Language::English => "No matching sessions",
            Language::Chinese => "没有匹配的会话",
        }
    }

    fn new_session(&self) -> &'static str {
        match self.language {
            Language::English => "New session",
            Language::Chinese => "新会话",
        }
    }

    fn untitled_session(&self) -> &'static str {
        match self.language {
            Language::English => "Untitled session",
            Language::Chinese => "未命名会话",
        }
    }

    fn locked(&self) -> &'static str {
        match self.language {
            Language::English => "open elsewhere",
            Language::Chinese => "其他进程占用",
        }
    }

    fn updated_label(&self) -> &'static str {
        match self.language {
            Language::English => "Updated",
            Language::Chinese => "更新于",
        }
    }

    fn message_count(&self, count: i64) -> String {
        match self.language {
            Language::English => format!("{count} msgs"),
            Language::Chinese => format!("{count} 条"),
        }
    }

    fn relative_time(&self, updated: DateTime<Utc>, now: DateTime<Utc>) -> String {
        let seconds = now.signed_duration_since(updated).num_seconds().max(0);
        match seconds {
            0..=59 => match self.language {
                Language::English => "just now".into(),
                Language::Chinese => "刚刚".into(),
            },
            60..=3_599 => {
                let minutes = seconds / 60;
                match self.language {
                    Language::English => format!("{minutes}m ago"),
                    Language::Chinese => format!("{minutes} 分钟前"),
                }
            }
            3_600..=86_399 => {
                let hours = seconds / 3_600;
                match self.language {
                    Language::English => format!("{hours}h ago"),
                    Language::Chinese => format!("{hours} 小时前"),
                }
            }
            86_400..=172_799 => match self.language {
                Language::English => "Yesterday".into(),
                Language::Chinese => "昨天".into(),
            },
            172_800..=604_799 => {
                let days = seconds / 86_400;
                match self.language {
                    Language::English => format!("{days}d ago"),
                    Language::Chinese => format!("{days} 天前"),
                }
            }
            _ => match self.language {
                Language::English => updated.format("%b %-d").to_string(),
                Language::Chinese => updated.format("%m-%d").to_string(),
            },
        }
    }
}

fn picker_footer(text: &PickerText, theme: &Theme) -> Line<'static> {
    let accent = theme.accent;
    let muted = theme.muted;
    let push_hint = |spans: &mut Vec<Span<'static>>, key: &'static str, label: &'static str| {
        if !spans.is_empty() {
            spans.push(Span::styled(" | ", Style::default().fg(muted)));
        }
        spans.push(Span::styled(
            key,
            Style::default().fg(accent).add_modifier(Modifier::BOLD),
        ));
        spans.push(Span::styled(label, Style::default().fg(muted)));
    };
    let mut spans = Vec::new();
    push_hint(&mut spans, "↑↓", text.hint_nav());
    push_hint(&mut spans, "a-z", text.hint_filter());
    push_hint(&mut spans, "Enter", text.hint_resume());
    push_hint(&mut spans, "Esc", text.hint_cancel());
    Line::from(spans).alignment(Alignment::Center)
}

pub(crate) fn render_session_picker(
    frame: &mut Frame,
    area: Rect,
    state: &SessionPickerState,
    theme: &Theme,
    language: Language,
    now: DateTime<Utc>,
) {
    let text = PickerText { language };
    // Paint the full surface before any inner widget so every cell owns a
    // background from the active theme.
    frame.render_widget(
        Block::default().style(Style::default().bg(theme.bg).fg(theme.fg)),
        area,
    );
    if area.width < 4 || area.height < 4 {
        return;
    }

    let panel = Block::default()
        .borders(Borders::ALL)
        .border_type(theme.block_border_type())
        .border_style(Style::default().fg(theme.border))
        .style(Style::default().bg(theme.bg).fg(theme.fg))
        .title(Line::from(Span::styled(
            text.title(),
            Style::default()
                .fg(theme.accent)
                .add_modifier(Modifier::BOLD),
        )))
        .title_bottom(picker_footer(&text, theme));
    let inner = panel.inner(area);
    frame.render_widget(panel, area);
    if inner.width == 0 || inner.height == 0 {
        return;
    }

    let chunks = Layout::default()
        .direction(Direction::Vertical)
        .constraints([
            Constraint::Length(1),
            Constraint::Length(1),
            Constraint::Min(1),
            Constraint::Length(1),
        ])
        .split(inner);

    render_filter_line(frame, chunks[0], state, theme, &text);
    let separator = "─".repeat(chunks[1].width as usize);
    frame.render_widget(
        Paragraph::new(Line::from(Span::styled(
            separator,
            Style::default().fg(theme.border),
        )))
        .style(Style::default().bg(theme.bg)),
        chunks[1],
    );
    render_session_list(frame, chunks[2], state, theme, &text, now);
    render_detail_line(frame, chunks[3], state, theme, &text);
}

fn render_filter_line(
    frame: &mut Frame,
    area: Rect,
    state: &SessionPickerState,
    theme: &Theme,
    text: &PickerText,
) {
    let caret = Span::styled(" ", Style::default().bg(theme.fg).fg(theme.bg));
    let mut spans = vec![Span::styled("🔍 ", Style::default().fg(theme.accent))];
    if state.query().is_empty() {
        spans.push(caret);
        spans.push(Span::styled(
            text.filter_placeholder(),
            Style::default().fg(theme.muted),
        ));
    } else {
        let max_query_width = area.width.saturating_sub(4) as usize;
        spans.push(Span::styled(
            tail_to_width(state.query(), max_query_width),
            Style::default().fg(theme.fg),
        ));
        spans.push(caret);
    }
    frame.render_widget(
        Paragraph::new(Line::from(spans)).style(Style::default().bg(theme.bg).fg(theme.fg)),
        area,
    );
}

fn render_session_list(
    frame: &mut Frame,
    area: Rect,
    state: &SessionPickerState,
    theme: &Theme,
    text: &PickerText,
    now: DateTime<Utc>,
) {
    let row_count = area.height as usize;
    if row_count == 0 {
        return;
    }
    let total = state.visible_len();
    if total == 0 {
        frame.render_widget(
            Paragraph::new(Line::from(Span::styled(
                text.no_match(),
                Style::default().fg(theme.muted),
            )))
            .style(Style::default().bg(theme.bg)),
            area,
        );
        return;
    }

    let offset = window_offset(total, state.selected, row_count);
    let visible: Vec<&SessionSummary> = state.visible_sessions().collect();
    for (row, session) in visible.iter().skip(offset).take(row_count).enumerate() {
        let index = offset + row;
        let focused = index == state.selected;
        let row_area = Rect::new(area.x, area.y + row as u16, area.width, 1);
        let background = if focused { theme.highlight } else { theme.bg };
        frame.render_widget(
            Block::default().style(Style::default().bg(background)),
            row_area,
        );
        let spans = session_row_spans(session, focused, theme, text, now, area.width);
        frame.render_widget(
            Paragraph::new(Line::from(spans)).style(Style::default().bg(background).fg(theme.fg)),
            row_area,
        );
    }
}

fn render_detail_line(
    frame: &mut Frame,
    area: Rect,
    state: &SessionPickerState,
    theme: &Theme,
    text: &PickerText,
) {
    let detail = state
        .selected_session()
        .map_or_else(String::new, |session| {
            let updated = session
                .updated_at
                .with_timezone(&chrono::Local)
                .format("%Y-%m-%d %H:%M:%S");
            format!("ID {} · {} {}", session.id, text.updated_label(), updated)
        });
    frame.render_widget(
        Paragraph::new(Line::from(Span::styled(
            truncate_to_width(&detail, area.width as usize),
            Style::default().fg(theme.muted),
        )))
        .style(Style::default().bg(theme.bg)),
        area,
    );
}

fn session_title(session: &SessionSummary, text: &PickerText) -> String {
    match session
        .title
        .as_deref()
        .map(str::trim)
        .filter(|title| !title.is_empty())
    {
        Some(title) => title.to_string(),
        None if session.message_count == 0 => text.new_session().to_string(),
        None => text.untitled_session().to_string(),
    }
}

fn short_session_id(id: &str) -> String {
    id.chars().take(8).collect()
}

fn session_meta(
    session: &SessionSummary,
    text: &PickerText,
    now: DateTime<Utc>,
    include_id: bool,
) -> String {
    let mut parts = Vec::new();
    if include_id {
        parts.push(short_session_id(&session.id));
    }
    parts.push(text.relative_time(session.updated_at, now));
    parts.push(text.message_count(session.message_count));
    if session.locked {
        parts.push(text.locked().to_string());
    }
    parts.join(" · ")
}

fn session_row_spans(
    session: &SessionSummary,
    focused: bool,
    theme: &Theme,
    text: &PickerText,
    now: DateTime<Utc>,
    width: u16,
) -> Vec<Span<'static>> {
    let marker = if focused { "▶ " } else { "  " };
    let content_width = (width as usize).saturating_sub(2);
    if content_width == 0 {
        return vec![Span::styled(marker, Style::default().fg(theme.fg))];
    }

    let full_meta = session_meta(session, text, now, true);
    let compact_meta = session_meta(session, text, now, false);
    let meta = if UnicodeWidthStr::width(full_meta.as_str()) + 10 <= content_width {
        full_meta
    } else if UnicodeWidthStr::width(compact_meta.as_str()) + 8 <= content_width {
        compact_meta
    } else {
        text.relative_time(session.updated_at, now)
    };
    let meta_width = UnicodeWidthStr::width(meta.as_str());
    let (title_max, meta) = if content_width > meta_width + 4 {
        (content_width - meta_width - 1, meta)
    } else if content_width > 4 {
        let title_max = content_width / 2;
        (
            title_max,
            truncate_to_width(&meta, content_width - title_max - 1),
        )
    } else {
        (content_width, String::new())
    };

    let title = truncate_to_width(&session_title(session, text), title_max);
    let title_width = UnicodeWidthStr::width(title.as_str());
    let meta_width = UnicodeWidthStr::width(meta.as_str());
    let padding = content_width.saturating_sub(title_width + meta_width);

    let marker_fg = if focused { theme.fg } else { theme.muted };
    let title_fg = theme.fg;
    let meta_fg = if focused { theme.fg } else { theme.muted };

    vec![
        Span::styled(marker, Style::default().fg(marker_fg)),
        Span::styled(title, Style::default().fg(title_fg)),
        Span::raw(" ".repeat(padding)),
        Span::styled(meta, Style::default().fg(meta_fg)),
    ]
}

fn truncate_to_width(value: &str, max_width: usize) -> String {
    if max_width == 0 {
        return String::new();
    }
    if UnicodeWidthStr::width(value) <= max_width {
        return value.to_string();
    }
    if max_width == 1 {
        return "…".to_string();
    }
    let mut out = String::new();
    let mut width = 0usize;
    for ch in value.chars() {
        let ch_width = UnicodeWidthChar::width(ch).unwrap_or(0);
        if width + ch_width + 1 > max_width {
            break;
        }
        out.push(ch);
        width += ch_width;
    }
    out.push('…');
    out
}

fn tail_to_width(value: &str, max_width: usize) -> String {
    if max_width == 0 {
        return String::new();
    }
    if UnicodeWidthStr::width(value) <= max_width {
        return value.to_string();
    }
    if max_width == 1 {
        return "…".to_string();
    }
    let mut kept = Vec::new();
    let mut width = 0usize;
    for ch in value.chars().rev() {
        let ch_width = UnicodeWidthChar::width(ch).unwrap_or(0);
        if width + ch_width + 1 > max_width {
            break;
        }
        kept.push(ch);
        width += ch_width;
    }
    kept.reverse();
    let mut out = String::from("…");
    out.extend(kept);
    out
}

#[cfg(test)]
mod tests {
    use chrono::{Duration, TimeZone};
    use ratatui::{Terminal, backend::TestBackend};

    use super::*;
    use crate::theme::ThemeName;

    fn now() -> DateTime<Utc> {
        Utc.with_ymd_and_hms(2026, 12, 14, 12, 0, 0).unwrap()
    }

    fn minutes_ago(minutes: i64) -> DateTime<Utc> {
        now() - Duration::minutes(minutes)
    }

    fn session(id: &str, title: Option<&str>, offset_minutes: i64) -> SessionSummary {
        SessionSummary {
            id: id.to_string(),
            root_dir: "/proj".to_string(),
            title: title.map(str::to_string),
            created_at: minutes_ago(offset_minutes + 30),
            updated_at: minutes_ago(offset_minutes),
            archived_at: None,
            pinned_at: None,
            locked: false,
            message_count: 4,
        }
    }

    fn key(code: KeyCode) -> KeyEvent {
        KeyEvent::new(code, KeyModifiers::NONE)
    }

    fn ctrl(ch: char) -> KeyEvent {
        KeyEvent::new(KeyCode::Char(ch), KeyModifiers::CONTROL)
    }

    fn render(state: &SessionPickerState, language: Language, width: u16, height: u16) -> String {
        let theme = Theme::from(ThemeName::Dark);
        let backend = TestBackend::new(width, height);
        let mut terminal = Terminal::new(backend).expect("terminal");
        terminal
            .draw(|frame| {
                render_session_picker(frame, frame.area(), state, &theme, language, now());
            })
            .expect("draw");
        let buffer = terminal.backend().buffer();
        let mut text = String::new();
        for y in 0..height {
            for x in 0..width {
                text.push_str(buffer[(x, y)].symbol());
            }
            text.push('\n');
        }
        text
    }

    #[test]
    fn sessions_sort_newest_first_and_filter_fuzzily() {
        let mut state = SessionPickerState::new(vec![
            session("aaaa1111-older", Some("Fix auth retry"), 30),
            session("bbbb2222-newest", Some("Update dashboard"), 2),
            session("cccc3333-untitled", None, 15),
        ]);
        assert_eq!(
            state.selected_session().map(|s| s.id.as_str()),
            Some("bbbb2222-newest"),
            "the most recently updated session starts selected"
        );

        state.push_query('d');
        state.push_query('s');
        state.push_query('h');
        assert_eq!(state.visible_len(), 1);
        assert_eq!(
            state.selected_session().map(|s| s.id.as_str()),
            Some("bbbb2222-newest"),
            "a fuzzy subsequence reaches 'dashboard'"
        );

        state.clear_query();
        state.push_query('a');
        state.push_query('u');
        state.push_query('t');
        assert_eq!(
            state.selected_session().map(|s| s.id.as_str()),
            Some("aaaa1111-older"),
            "titles are searched case-insensitively"
        );

        state.clear_query();
        state.push_query('z');
        state.push_query('z');
        assert_eq!(state.visible_len(), 0);
        assert!(state.selected_session().is_none());
        assert_eq!(
            handle_picker_key(&mut state, key(KeyCode::Enter)),
            PickerAction::Continue,
            "Enter on an empty result must not confirm a phantom row"
        );
    }

    #[test]
    fn filtering_can_match_the_session_id() {
        let mut state = SessionPickerState::new(vec![
            session("abcd1234-first", Some("Update dashboard"), 1),
            session("ffff9999-second", Some("Fix auth retry"), 2),
        ]);
        for ch in "ffff".chars() {
            state.push_query(ch);
        }
        assert_eq!(state.visible_len(), 1);
        assert_eq!(
            state.selected_session().map(|s| s.id.as_str()),
            Some("ffff9999-second")
        );
    }

    #[test]
    fn navigation_clamps_and_confirm_returns_selected_id() {
        let mut state = SessionPickerState::new(vec![
            session("aaa", Some("First"), 1),
            session("bbb", Some("Second"), 2),
            session("ccc", Some("Third"), 3),
        ]);
        assert_eq!(state.selected_session().map(|s| s.id.as_str()), Some("aaa"));

        assert_eq!(
            handle_picker_key(&mut state, key(KeyCode::Up)),
            PickerAction::Continue
        );
        assert_eq!(
            state.selected_session().map(|s| s.id.as_str()),
            Some("aaa"),
            "Up on the first row clamps"
        );

        handle_picker_key(&mut state, key(KeyCode::Down));
        handle_picker_key(&mut state, key(KeyCode::Down));
        assert_eq!(state.selected_session().map(|s| s.id.as_str()), Some("ccc"));
        handle_picker_key(&mut state, key(KeyCode::Down));
        assert_eq!(
            state.selected_session().map(|s| s.id.as_str()),
            Some("ccc"),
            "Down on the last row clamps"
        );

        handle_picker_key(&mut state, key(KeyCode::PageUp));
        assert_eq!(state.selected_session().map(|s| s.id.as_str()), Some("aaa"));
        handle_picker_key(&mut state, key(KeyCode::End));
        assert_eq!(state.selected_session().map(|s| s.id.as_str()), Some("ccc"));
        assert_eq!(
            handle_picker_key(&mut state, key(KeyCode::Enter)),
            PickerAction::Confirm
        );
    }

    #[test]
    fn escape_clears_the_filter_before_cancelling() {
        let mut state = SessionPickerState::new(vec![
            session("aaa", Some("Fix auth retry"), 1),
            session("bbb", Some("Update dashboard"), 2),
        ]);
        for ch in "auth".chars() {
            state.push_query(ch);
        }
        assert_eq!(state.visible_len(), 1);
        assert_eq!(
            handle_picker_key(&mut state, key(KeyCode::Esc)),
            PickerAction::Continue
        );
        assert!(state.query().is_empty());
        assert_eq!(state.visible_len(), 2);
        assert_eq!(
            handle_picker_key(&mut state, key(KeyCode::Esc)),
            PickerAction::Cancel
        );
        assert_eq!(
            handle_picker_key(&mut state, ctrl('c')),
            PickerAction::Cancel
        );
    }

    #[test]
    fn render_shows_title_metadata_filter_and_footer_hints() {
        let state = SessionPickerState::new(vec![
            session("aaaa1111-older", Some("Fix auth retry"), 30),
            session("bbbb2222-newest", Some("Update dashboard"), 2),
        ]);
        let rendered = render(&state, Language::English, 90, 12);
        assert!(rendered.contains("Resume a session"), "{rendered}");
        assert!(rendered.contains("Update dashboard"), "{rendered}");
        assert!(rendered.contains("Fix auth retry"), "{rendered}");
        assert!(rendered.contains("bbbb2222"), "{rendered}");
        assert!(rendered.contains("2m ago"), "{rendered}");
        assert!(rendered.contains("4 msgs"), "{rendered}");
        assert!(rendered.contains("type to filter"), "{rendered}");
        assert!(rendered.contains("Enter"), "{rendered}");
        assert!(rendered.contains("Esc"), "{rendered}");
        assert!(rendered.contains("▶ Update dashboard"), "{rendered}");
        assert!(rendered.contains("ID bbbb2222-newest"), "{rendered}");
    }

    #[test]
    fn render_shows_no_match_and_scrolls_a_long_list() {
        let sessions: Vec<SessionSummary> = (0..30)
            .map(|index| {
                session(
                    &format!("session-{index:02}"),
                    Some(&format!("Session number {index:02}")),
                    index as i64,
                )
            })
            .collect();
        let mut state = SessionPickerState::new(sessions);
        handle_picker_key(&mut state, key(KeyCode::End));
        let rendered = render(&state, Language::English, 80, 10);
        assert!(
            rendered.contains("Session number 29"),
            "the selected last row stays visible:\n{rendered}"
        );
        assert!(
            !rendered.contains("Session number 00"),
            "the window scrolls past the top row:\n{rendered}"
        );

        for ch in "zzzz".chars() {
            state.push_query(ch);
        }
        let empty = render(&state, Language::English, 80, 10);
        assert!(empty.contains("No matching sessions"), "{empty}");
    }

    #[test]
    fn unfinished_sessions_get_placeholder_titles() {
        let state = SessionPickerState::new(vec![
            session("empty", None, 1),
            session("untitled", None, 2),
        ]);
        let rendered = render(&state, Language::English, 80, 10);
        assert!(rendered.contains("Untitled session"), "{rendered}");

        let mut state = state;
        // A zero-message row reads as a new session rather than an untitled
        // old one.
        state.sessions.iter_mut().for_each(|s| s.message_count = 1);
        state.sessions[0].message_count = 0;
        let rendered = render(&state, Language::English, 80, 10);
        assert!(rendered.contains("New session"), "{rendered}");
    }

    #[test]
    fn chinese_labels_follow_configured_language() {
        let state = SessionPickerState::new(vec![session("aaaa1111", Some("修复登录重试"), 5)]);
        let rendered = render(&state, Language::Chinese, 90, 10);
        let compact: String = rendered.chars().filter(|ch| !ch.is_whitespace()).collect();
        assert!(compact.contains("恢复会话"), "{rendered}");
        assert!(compact.contains("输入以按标题或ID筛选"), "{rendered}");
        assert!(compact.contains("5分钟前"), "{rendered}");
        assert!(compact.contains("4条"), "{rendered}");
    }

    #[test]
    fn truncation_helpers_respect_display_width() {
        assert_eq!(truncate_to_width("hello", 5), "hello");
        assert_eq!(truncate_to_width("hello world", 6), "hello…");
        assert!(UnicodeWidthStr::width(truncate_to_width("修复登录重试", 5).as_str()) <= 5);
        assert_eq!(tail_to_width("abcdefgh", 4), "…fgh");
        assert!(tail_to_width("abcdefgh", 0).is_empty());
        assert_eq!(truncate_to_width("abc", 0), "");
    }
}
