//! Internationalization module — supports English and Chinese toggling,
//! consistent with the theme switching mechanism.

/// Language enum.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Language {
    English,
    Chinese,
}

impl Language {
    /// All supported languages, in cycle order.
    pub fn all() -> &'static [Language] {
        &[Language::English, Language::Chinese]
    }

    /// Cycle to the next language.
    pub fn next(self) -> Self {
        let all = Self::all();
        let idx = all.iter().position(|t| *t == self).unwrap();
        all[(idx + 1) % all.len()]
    }

    /// Returns the display label for the language.
    pub fn label(self) -> &'static str {
        match self {
            Language::English => "EN",
            Language::Chinese => "中文",
        }
    }

    /// The canonical name, for `[ui] language` and messages that name it.
    ///
    /// Deliberately not [`Self::label`]: that one is drawn for the user (and is
    /// `中文` for the language someone already reading Chinese picked), so it
    /// cannot double as the value written to a config file.
    pub fn as_str(self) -> &'static str {
        match self {
            Language::English => "en",
            Language::Chinese => "zh",
        }
    }

    /// Parses a configured name.
    ///
    /// `None` for anything unrecognized, so the caller owns the fallback and a
    /// typo cannot present itself as "the config said English".
    pub fn parse(value: &str) -> Option<Self> {
        match value.trim().to_ascii_lowercase().as_str() {
            "en" | "english" => Some(Language::English),
            "zh" | "cn" | "chinese" => Some(Language::Chinese),
            _ => None,
        }
    }
}

/// All translatable UI strings.
///
/// Naming conventions:
///   `_tmpl` suffix = template strings with `{}` placeholders, filled via `format!()`.
///   Others are static text.
///   `_pl` suffix = strings involving plural forms (can generally be ignored in Chinese).
/// Every field is a `&'static str`, so the whole set is `Copy`: it is cheap to
/// hand to whoever needs to render or measure a row.
#[derive(Clone, Copy, Debug)]
#[allow(non_snake_case, dead_code)]
pub struct Messages {
    // ---- 面板标题 ----
    pub log_title: &'static str,
    /// Card title (no line count — that lives in the bottom bar). The active
    /// and the completed card each get their own string, because the card says
    /// what it *is* doing: `Thinking` while the spinner prefix turns, `Thought`
    /// once the summary is in. One shared string cannot say both, which is how
    /// a finished card came to read "in progress".
    pub thinking_card_title_active: &'static str, // "🧠 Thinking"
    pub thinking_card_title_done: &'static str, // "🧠 Thought"
    /// Thinking card footer while it streams: `⏱ {elapsed} | ↕ {shown}/{total}
    /// lines | {action}` — the elapsed time leads, each label staying on the
    /// readout it names. The action is the **tail**, the same rule a collapsed
    /// tool card's meta row follows, so the cell splits it off by suffix match
    /// rather than searching.
    pub thinking_card_bottom: &'static str,
    /// Footer of a **finished** thinking card: `⏱ {elapsed} | {total} lines |
    /// {action}`.
    ///
    /// One `{}` fewer than [`Self::thinking_card_bottom`]: the card draws no
    /// reasoning rows, so there is no "shown" number to state. A total alone is
    /// what the collapsed tool card says too, and for the same reason.
    pub thinking_card_bottom_done: &'static str,
    /// Singular form of [`Self::thinking_card_bottom_done`] — a one-line
    /// thought is common enough that `1 lines` would be the usual reading.
    pub thinking_card_bottom_done_one: &'static str,
    /// Label of the footer's button — a single click opens the card popup.
    ///
    /// The card itself is the hit target, so unlike
    /// [`Self::tool_collapsed_output_action`] this one is *not* measured back
    /// from the row's end; it is drawn for the affordance, by the same widget
    /// and with the same shape as the tool card's. Brackets come from
    /// `ButtonChrome::Brackets`, so they are never part of this key.
    pub thinking_card_action: &'static str,
    pub diff_card_title: &'static str,  // "+{} {}"
    pub diff_card_bottom: &'static str, // "Click for full code"
    pub tool_error_card_title: &'static str,
    pub tool_error_card_bottom: &'static str,
    pub code_card_bottom: &'static str, // " Click for full code "
    /// Card-bottom prefix shown when a card previews fewer lines than the result
    /// has: `preview`, `total`, then the card's own bottom label.
    pub tool_card_progress_tmpl: &'static str, // " {}/{} lines | {} "
    /// Code-card variant: how many lines the card left out, then the label.
    pub code_card_progress_tmpl: &'static str, // " +{} lines | {}", len
    pub tool_phase_running: &'static str,
    /// A dispatched call whose wave has not started yet.
    pub tool_phase_queued: &'static str,
    pub tool_phase_success: &'static str,
    pub tool_phase_failed: &'static str,
    pub tool_phase_cancelled: &'static str,
    pub tool_cancelled_card_title: &'static str,
    pub tool_cancelled_card_bottom: &'static str,
    pub tool_meta_sep: &'static str,
    pub tool_live_output_title: &'static str, // "Live output" (no line count — it lives in the bottom bar)
    pub tool_live_output_bottom: &'static str,
    /// Meta-row hint for a collapsed command card: first `{}` the line count,
    /// second `{}` the button [`Self::tool_collapsed_output_action`] draws.
    pub tool_collapsed_output_hint: &'static str,
    /// Singular form of [`Self::tool_collapsed_output_hint`] — reachable when
    /// the collapsed text is one line (a background task's summary, say).
    pub tool_collapsed_output_hint_one: &'static str,
    /// Label of the button that opens a collapsed command's output — the whole
    /// single-click target of that card, and the reason the line count left of
    /// it stays inert.
    ///
    /// The brackets around it come from `ButtonChrome::Brackets`, never from
    /// here: the row text wraps this label the same way the widget draws it, so
    /// the glyphs on screen and the glyphs the hit test measures cannot drift.
    /// Keep it to a gesture glyph plus one short word — the icon carries "how",
    /// the word carries "what".
    pub tool_collapsed_output_action: &'static str,
    /// Line count on a subagent popup's tool block (`{}` = lines).
    ///
    /// The popup draws a tool call as a *block* rather than the log's
    /// interactive card — no border, no `[ Open ]` — because opening a popup
    /// from inside a popup is exactly what it must not invite. So the count is
    /// stated rather than offered as a button.
    pub subagent_popup_lines: &'static str,
    /// How many output lines a subagent popup's tool block left out
    /// (`{}` = lines).
    pub subagent_popup_more_lines: &'static str,
    /// The click affordance on that same row: the count alone states a fact,
    /// this states the gesture. A tool block's row reads
    /// `⋯ 12 more lines · ▾ expand`.
    pub subagent_popup_expand_action: &'static str, // "▾ expand" / "▾ 展开"
    /// The same row once that block is expanded, and the gesture is to put the
    /// cap back (`▴ collapse`, with the count appended if even the raised cap
    /// hid something).
    pub subagent_popup_collapse_action: &'static str, // "▴ collapse" / "▴ 收起"
    /// Key hint on the subagent view's breadcrumb — the *bulk* gesture, since a
    /// click on a block's own row is the per-block one.
    ///
    /// The view draws no footer (it is not a popup), so the breadcrumb row is
    /// the only place a real key can be advertised.
    pub subagent_view_expand_hint: &'static str, // "Enter expand all" / "Enter 全部展开"
    /// The same hint once something is expanded. // "Enter collapse all" / "Enter 全部收起"
    pub subagent_view_collapse_hint: &'static str,
    /// Shown left of the key hint while the view holds the keyboard (Normal
    /// mode): the view takes focus on open, so a reader who expects to type
    /// needs to see *why* the input box is not taking keystrokes.
    pub subagent_view_mode_badge: &'static str,
    pub palette_title: &'static str,
    pub file_picker_title: &'static str,
    pub command_title: &'static str,
    pub input_box_title: &'static str,
    /// Shown on the input box's top border, right-aligned, only while the log
    /// is scrolled away from its tail. The badge is the "new activity" half
    /// and is omitted (with its separator) when nothing arrived.
    pub scroll_back_badge: &'static str,
    pub scroll_back_action: &'static str,
    /// Back-to-bottom pill for the subagent view. Its own key rather than
    /// `scroll_back_action`, because the shortcut differs there (`esc` closes
    /// that view; `G` jumps to its tail).
    pub subagent_scroll_back_action: &'static str,
    pub input_box_placeholder: &'static str,
    pub voice_idle: &'static str,
    pub voice_stop: &'static str,
    pub voice_transcribing: &'static str,
    pub voice_missing_config: &'static str,
    pub voice_error: &'static str,
    pub voice_cancelled: &'static str,
    pub history_title: &'static str,
    pub help_title: &'static str,
    pub diff_popup_title: &'static str,      // "{}" (file path)
    pub tool_popup_read_error: &'static str, // "{}" (path)
    pub tool_popup_empty: &'static str,

    // ---- 状态栏 ----
    pub mode_normal: &'static str,
    pub mode_insert: &'static str,
    pub mode_palette: &'static str,
    pub mode_select: &'static str,
    pub mode_file_picker: &'static str,
    pub theme_dark: &'static str,
    pub theme_light: &'static str,
    pub theme_solarized_dark: &'static str,
    pub theme_solarized_light: &'static str,
    pub theme_gruvbox_dark: &'static str,
    pub theme_nord: &'static str,
    pub theme_retro: &'static str,
    pub theme_kawaii: &'static str,
    pub theme_japanese: &'static str,
    pub theme_brutal: &'static str,
    pub theme_ink: &'static str,
    pub theme_ink_light: &'static str,
    pub theme_claude: &'static str,
    pub theme_claude_dark: &'static str,
    pub status_idle_tmpl: &'static str,
    pub status_planning: &'static str,
    pub status_executing_tmpl: &'static str,
    pub status_running_tmpl: &'static str,
    pub status_done_tmpl: &'static str,

    // ---- 底部栏 ----
    pub bottom_tips_log: &'static str,
    pub bottom_branch_unknown: &'static str,
    pub bottom_model_unknown: &'static str,
    pub bottom_uptime: &'static str,
    pub bottom_out: &'static str,
    pub bottom_think: &'static str,
    pub bottom_ctx: &'static str,
    pub bottom_avg: &'static str,
    pub bottom_permission_default: &'static str,
    pub bottom_permission_plan: &'static str,
    pub bottom_permission_auto: &'static str,

    // ---- 弹窗通用 ----
    pub popup_copy_hint: &'static str,
    /// Shown in place of the copy hint for a moment after a copy lands.
    pub popup_copy_done: &'static str,
    pub popup_close_hint: &'static str,
    pub popup_scroll_hint: &'static str,
    pub palette_empty: &'static str,
    pub select_empty: &'static str,
    /// Shown instead of `select_empty` when a filter is active and matches
    /// nothing — "no options" would be a lie about a list that has options.
    pub select_no_match: &'static str,
    pub select_arrow: &'static str,
    /// Select popup footer hints (keys are rendered in accent, labels muted).
    pub select_hint_nav: &'static str,
    pub select_hint_confirm: &'static str,
    pub select_hint_cancel: &'static str,
    pub select_hint_toggle: &'static str,
    /// Label for the `a-z` hint on filterable (local) picks.
    pub select_hint_filter: &'static str,
    /// Grey text inside an empty filter line, so the line reads as a search
    /// box rather than as another row of the list.
    pub select_filter_placeholder: &'static str,
    pub pending_cancel_btn: &'static str,
    pub subagent_cancel_btn: &'static str,

    // ---- 帮助面板 ---
    pub help_header_shortcuts: &'static str,
    pub help_normal_header: &'static str,
    pub help_jk: &'static str,
    pub help_gg: &'static str,
    pub help_G: &'static str,
    pub help_y: &'static str,
    pub help_t: &'static str,
    /// `z` folds or unfolds the tool run at the top of the viewport.
    pub help_z: &'static str,
    pub help_colon: &'static str,
    pub help_insert_header: &'static str,
    pub help_type_task: &'static str,
    pub help_queued_submit: &'static str,
    pub help_ctrl_z: &'static str,
    pub help_global_header: &'static str,
    pub help_yn: &'static str,
    pub help_ctrl_h: &'static str,
    pub help_ctrl_t: &'static str,
    pub help_ctrl_l: &'static str,
    pub help_ctrl_qmark: &'static str,
    pub help_q: &'static str,
    pub help_mouse_header: &'static str,
    pub help_click_drag: &'static str,
    pub help_scroll: &'static str,
    pub help_y_copy: &'static str,
    pub help_voice_record_tmpl: &'static str,

    // ---- 剪贴板 ----
    pub copied_tmpl: &'static str,
    pub copied_terminal_tmpl: &'static str,
    pub copied_internal_tmpl: &'static str,
    /// Stands in for the preview when the copy has no preview to quote: how
    /// much was copied, as `{}` lines and a `{}` human-readable size.
    pub copied_summary_tmpl: &'static str,
    /// Singular form of [`Self::copied_summary_tmpl`] — one line, so the count
    /// is spelled out rather than substituted.
    pub copied_summary_one_tmpl: &'static str,
    /// Report after pasted clipboard files were written into
    /// `.tact/attachments` before being referenced: `{}` counts the files.
    ///
    /// Only used when a copy actually happened — a reference to a file already
    /// inside the workspace needs no notice, because it shows up in the input
    /// box the user is looking at.
    pub pasted_attachment_tmpl: &'static str,

    // ---- 用户操作反馈 ----
    pub no_options: &'static str,
    pub selected_tmpl: &'static str,
    pub selection_cancelled: &'static str,
    pub log_saved_tmpl: &'static str,
    pub log_save_failed: &'static str,

    // ---- /model ----
    pub model_select_prompt_tmpl: &'static str,
    pub model_list_empty_tmpl: &'static str,
    pub model_config_unavailable: &'static str,
    pub model_switched_tmpl: &'static str,
    pub model_switch_failed_tmpl: &'static str,
    pub model_no_config_file: &'static str,
    pub model_persist_prompt: &'static str,
    pub persist_yes: &'static str,
    pub persist_no: &'static str,
    pub model_persisted_tmpl: &'static str,
    pub model_persist_failed_tmpl: &'static str,
    pub model_session_only: &'static str,
    pub model_thinking_budget_prompt: &'static str,
    pub model_thinking_budget_off: &'static str,
    pub model_thinking_budget_low: &'static str,
    pub model_thinking_budget_medium: &'static str,
    pub model_thinking_budget_high: &'static str,
    pub model_thinking_budget_max: &'static str,
    pub model_switched_with_budget_tmpl: &'static str,
    pub model_persist_with_budget_prompt: &'static str,
    pub model_persisted_with_budget_tmpl: &'static str,
    pub model_session_only_with_budget_tmpl: &'static str,

    // ---- effort semantics (openai / deepseek / kimi k3) ----
    pub model_effort_prompt: &'static str,
    pub model_effort_minimal: &'static str,
    pub model_effort_low: &'static str,
    pub model_effort_medium: &'static str,
    pub model_effort_high: &'static str,
    pub model_effort_xhigh: &'static str,
    pub model_effort_max: &'static str,
    pub model_effort_switched_tmpl: &'static str,
    pub model_persist_with_effort_prompt: &'static str,
    pub model_persisted_with_effort_tmpl: &'static str,
    pub model_session_only_with_effort_tmpl: &'static str,

    // ---- 命令面板描述 ----
    pub cmd_theme: &'static str,
    pub cmd_model: &'static str,
    pub cmd_model_subagent: &'static str,
    pub cmd_permission: &'static str,
    pub cmd_view_system_prompt: &'static str,
    pub cmd_save: &'static str,
    pub cmd_compact: &'static str,
    pub cmd_cancel: &'static str,
    pub cmd_subagent_cancel: &'static str,
    pub cmd_quit: &'static str,
    pub cmd_help: &'static str,
    pub cmd_history: &'static str,
    pub cmd_balance: &'static str,
    pub cmd_lang: &'static str,
    pub cmd_skill: &'static str,
    pub cmd_plugin: &'static str,
    pub cmd_mcp: &'static str,
    pub cmd_hooks: &'static str,
    pub cmd_hook_output: &'static str,
    pub cmd_fold_commentary: &'static str,
    pub cmd_prompt_queue: &'static str,
    pub cmd_tasks_dag: &'static str,
    pub cmd_trajectory: &'static str,
    pub cmd_stats: &'static str,
    pub cmd_background: &'static str,
    /// `/goal` — durable supervised Goal lifecycle.
    pub cmd_goal: &'static str,
    pub cmd_try_again: &'static str,

    // ---- /model-subagent ----
    pub model_subagent_select_prompt_tmpl: &'static str,
    pub model_subagent_list_empty_tmpl: &'static str,
    pub model_subagent_switched_tmpl: &'static str,
    pub model_subagent_switch_failed_tmpl: &'static str,
    pub model_subagent_switched_with_budget_tmpl: &'static str,
    pub model_subagent_persist_with_budget_prompt: &'static str,
    pub model_subagent_persisted_with_budget_tmpl: &'static str,
    pub model_subagent_session_only_with_budget_tmpl: &'static str,
    pub model_subagent_not_configured: &'static str,
    pub permission_select_prompt: &'static str,
    pub permission_option_default: &'static str,
    pub permission_option_plan: &'static str,
    pub permission_option_auto: &'static str,
    pub permission_set_tmpl: &'static str,
    pub plugin_request_queued: &'static str,
    pub plugin_worker_unavailable: &'static str,
    pub plugin_usage: &'static str,
    pub skill_usage: &'static str,
    pub mcp_usage: &'static str,
    pub mcp_prompt_argument_syntax: &'static str,
    pub hooks_usage: &'static str,
    pub mcp_auth_started_tmpl: &'static str,
    pub plugin_completed_tmpl: &'static str,
    pub plugin_reload_failed_tmpl: &'static str,
    pub plugin_worker_failed_tmpl: &'static str,
    pub plugin_installed_tmpl: &'static str,
    pub plugin_uninstalled_tmpl: &'static str,
    pub plugin_updated_tmpl: &'static str,
    pub plugin_up_to_date_tmpl: &'static str,
    pub plugin_list_empty: &'static str,
    pub plugin_list_title_tmpl: &'static str,
    pub plugin_list_header: &'static str,
    pub plugin_reloaded_tmpl: &'static str,
    pub marketplace_added_tmpl: &'static str,
    pub marketplace_list_empty: &'static str,
    pub marketplace_list_title_tmpl: &'static str,
    pub marketplace_list_header: &'static str,
    pub marketplace_updated_tmpl: &'static str,
    pub marketplace_removed_tmpl: &'static str,
    pub plugin_operation_install: &'static str,
    pub plugin_operation_uninstall: &'static str,
    pub plugin_operation_update: &'static str,
    pub plugin_operation_list: &'static str,
    pub plugin_operation_reload: &'static str,
    pub plugin_operation_marketplace_add: &'static str,
    pub plugin_operation_marketplace_list: &'static str,
    pub plugin_operation_marketplace_update: &'static str,
    pub plugin_operation_marketplace_remove: &'static str,
    pub plugin_operation_failed_tmpl: &'static str,
    pub skill_reloaded_tmpl: &'static str,
    pub skill_reload_failed_tmpl: &'static str,
    pub slash_section_commands: &'static str,
    pub slash_section_skills: &'static str,
    pub slash_title_mixed: &'static str,

    // ---- 系统消息 ----
    pub step_started_tmpl: &'static str,
    pub step_success_prefix: &'static str,
    pub step_fail_prefix: &'static str,
    pub step_finished_simple_tmpl: &'static str,
    pub step_finished_args_tmpl: &'static str,
    pub step_bytes_tmpl: &'static str,
    pub step_ms_tmpl: &'static str,
    pub step_sec_tmpl: &'static str,
    pub step_failed_tmpl: &'static str,
    pub error_tmpl: &'static str,
    /// Popup title, by state — the popup is opened from a running card as
    /// readily as from a finished one, so it needs both strings too.
    pub thinking_title_active: &'static str, // "(╭ರ_•́) Thinking..."
    pub thinking_title_done: &'static str, // "(╭ರ_•́) Thought"
    pub thinking_line_prefix: &'static str,
    pub user_msg_prefix: &'static str,
    pub user_msg_cont: &'static str,
    pub theme_select_prompt: &'static str,
    pub theme_persist_prompt: &'static str,
    pub theme_persisted_tmpl: &'static str,
    pub theme_persist_failed_tmpl: &'static str,
    pub theme_session_only_tmpl: &'static str,
    /// `/lang` second step — offer to write `[ui] language`, the same question
    /// `/theme` asks, so a chosen locale can outlive the session.
    pub lang_persist_prompt: &'static str,
    pub lang_persisted_tmpl: &'static str,
    pub lang_persist_failed_tmpl: &'static str,
    pub lang_session_only_tmpl: &'static str,
    /// `/hook-output` report — the same two halves `/theme` carries: what the
    /// switch is now, and whether it outlives the session. Two templates
    /// because the state is the half the reader has to be able to see at a
    /// glance; the outcome is the shared `{}`.
    pub hook_output_shown_tmpl: &'static str,
    pub hook_output_hidden_tmpl: &'static str,
    pub hook_output_persisted: &'static str,
    pub hook_output_session_only: &'static str,
    /// `/fold-commentary` report — same two halves `/hook-output` carries.
    pub fold_commentary_folded_tmpl: &'static str,
    pub fold_commentary_open_tmpl: &'static str,
    pub fold_commentary_persisted: &'static str,
    pub fold_commentary_session_only: &'static str,
    pub fold_commentary_persist_failed_tmpl: &'static str,
    pub hook_output_persist_failed_tmpl: &'static str,
    /// `/prompt-queue` report — same two halves `/hook-output` carries.
    pub prompt_queue_follow_tmpl: &'static str,
    pub prompt_queue_steer_tmpl: &'static str,
    pub prompt_queue_persisted: &'static str,
    pub prompt_queue_session_only: &'static str,
    pub prompt_queue_persist_failed_tmpl: &'static str,
    /// `/skill disable <name>` / `/skill enable <name>` report — the same two
    /// halves `/hook-output` carries: what the catalog now excludes, and
    /// whether it outlives the session. The name fills the first `{}`, the
    /// outcome the second.
    pub skill_catalog_hidden_tmpl: &'static str,
    pub skill_catalog_shown_tmpl: &'static str,
    pub skill_catalog_persisted: &'static str,
    pub skill_catalog_session_only: &'static str,
    pub skill_catalog_persist_failed_tmpl: &'static str,
    /// The same subcommand asked twice — no write, no ceremony.
    pub skill_already_hidden_tmpl: &'static str,
    pub skill_already_shown_tmpl: &'static str,
    /// A name that resolves to nothing. Deliberately **not** the usage hint:
    /// the popup teaches the syntax, and this fires mid-command.
    pub skill_unknown_tmpl: &'static str,

    // ---- 输入限制 ----
    pub input_too_long_tmpl: &'static str,
    pub skill_task_too_long_tmpl: &'static str,
    pub input_busy_msg: &'static str,
    pub pending_submit_hint: &'static str,
    pub cancel_noop_msg: &'static str,
    pub subagent_cancel_usage_msg: &'static str,
    pub goal_usage_msg: &'static str,

    // ---- 持久任务进度 ----
    pub tasks_sticky_title: &'static str,
    pub goals_sticky_title: &'static str,
    pub subagents_sticky_title: &'static str,
    pub background_sticky_title: &'static str,
    /// Count of background tasks still on the strip after finishing
    /// ("2 done" / "2 已完成").
    pub background_sticky_done: &'static str,
    pub tasks_log_created_tmpl: &'static str, // "Tasks · {}/{} created"
    pub tasks_log_updated_tmpl: &'static str, // "Tasks · {}/{} updated"

    // ---- 启动/退出 ----
    pub startup_welcome: &'static str,
    pub startup_mode_hint: &'static str,
    pub startup_quotes: &'static [&'static str],
    pub exit_bye: &'static str,

    // ---- 派对模式 ----

    // ---- 其他 ----
    pub scroll_indicator_tmpl: &'static str,

    // ---- 任务统计行 ----
    pub task_stats_prefix: &'static str, // "Task stats:" / "任务统计：" (no emoji — it rendered too wide)
    pub task_stats_copy_btn: &'static str, // "⎘" — an icon, so it is locale-independent

    // ---- hook 注入的上下文 ----
    /// Provenance label drawn above hook-injected context.
    ///
    /// A hook's stdout is neither a user turn nor a notice Tact wrote, but once
    /// the `<hook-context>` framing is stripped both render as system markdown.
    /// This label is the only thing that tells the reader which one it is.
    pub hook_context_label: &'static str, // "hook context" / "hook 上下文"
    /// Tail of a truncated hook block: `… {} more lines · {}`.
    ///
    /// The second `{}` is the bracketed expand action, not a hand-written
    /// hint: a hook block's tail and a collapsed tool block's meta row spell
    /// the same gesture with the same glyphs
    /// ([`crate::widgets::tool_widget::collapsed_action_text`]).
    pub hook_context_more_tmpl: &'static str, // "… {} more lines · {}" / "… 还有 {} 行 · {}"
    /// Names a plugin hook's progress line: `▎ ⌁ {label} · <source> · …`.
    pub hook_status_label: &'static str, // "hook" / "hook"

    // ---- Fold summaries (tool runs and activity regions) ----
    //
    // A folded run reads `5 tools · 2 failed · Read ×3 · Bash`; a folded
    // activity region prefixes a thought count: `2 thoughts · 5 tools · …`.
    // The pieces are separate keys rather than one template because each has
    // its own singular form and its own natural order per language — Japanese
    // and Chinese do not pluralize, and a language may want the failure count
    // before or after the tool count.
    /// `"{} tools"` — the tool count that opens a run's line.
    pub fold_tools: &'static str,
    /// Singular of [`Self::fold_tools`].
    pub fold_tools_one: &'static str,
    /// `"{} failed"` — how many calls ended without succeeding. Appended right
    /// after the tool count so a fold can never hide a failure behind the
    /// labels.
    pub fold_failed: &'static str,
    /// `"{} thoughts"` — a region's thinking-card count, prepended.
    pub fold_thoughts: &'static str,
    /// Singular of [`Self::fold_thoughts`].
    pub fold_thoughts_one: &'static str,
    /// `"{} notes"` — how many narration paragraphs a region swallowed.
    ///
    /// A folded region that hid assistant commentary has to say so: the reader
    /// is looking at one row where a paragraph used to be.
    pub fold_notes: &'static str,
    /// Singular of [`Self::fold_notes`].
    pub fold_notes_one: &'static str,
    /// Separator between two summary parts (`" · "`).
    pub fold_sep: &'static str,
    /// `"{} ×{}"` — a repeated tool label and how many times it ran.
    pub fold_repeat: &'static str,
}

impl Messages {
    /// Returns the string set for the given language.
    pub fn by_language(lang: Language) -> Self {
        match lang {
            Language::English => Self::english(),
            Language::Chinese => Self::chinese(),
        }
    }

    fn english() -> Self {
        Self {
            log_title: " [Log] ",
            thinking_card_title_active: " 🧠 Thinking ",
            thinking_card_title_done: " 🧠 Thought ",
            thinking_card_bottom: " ⏱ {} | ↕ {}/{} lines | {}",
            thinking_card_bottom_done: " ⏱ {} | {} lines | {}",
            thinking_card_bottom_done_one: " ⏱ {} | {} line | {}",
            // Nerd Font gesture icon for "how", the word for "what" — the same
            // pair the collapsed tool card draws.
            thinking_card_action: "󰜼 Open",
            diff_card_title: "+{} {}",
            diff_card_bottom: " Click for full code ",
            tool_error_card_title: " Error ",
            tool_error_card_bottom: " Click for full error ",
            code_card_bottom: " Click for full code ",
            tool_card_progress_tmpl: " {}/{} lines | {} ",
            code_card_progress_tmpl: " +{} lines | {}",
            tool_phase_running: "Running",
            tool_phase_queued: "Queued",
            tool_phase_success: "Success",
            tool_phase_failed: "Failed",
            tool_phase_cancelled: "Cancelled",
            tool_cancelled_card_title: " Cancelled ",
            tool_cancelled_card_bottom: " Click for details ",
            tool_meta_sep: " · ",
            tool_live_output_title: "Live output",
            tool_live_output_bottom: " Click for buffered output ",
            tool_collapsed_output_hint: "{} lines · {}",
            tool_collapsed_output_hint_one: "{} line · {}",
            // The gesture icon says "how", the word says "what"; the brackets
            // around it are the chrome's.
            tool_collapsed_output_action: "󰜼 Open",
            subagent_popup_lines: "{} lines",
            subagent_popup_more_lines: "⋯ {} more lines",
            subagent_popup_expand_action: "▾ expand",
            subagent_popup_collapse_action: "▴ collapse",
            subagent_view_expand_hint: "Enter expand all",
            subagent_view_collapse_hint: "Enter collapse all",
            subagent_view_mode_badge: "normal · esc back",
            palette_title: " Palette /{} ",
            file_picker_title: " Attach file ",
            command_title: " ⌘ Command ",
            input_box_title: " ❯ Input (Shift/Alt+Enter=newline) ",
            scroll_back_badge: "New activity",
            scroll_back_action: "↓ Back to bottom · esc",
            subagent_scroll_back_action: "↓ Back to bottom · G",
            input_box_placeholder: "Type a task and press Enter…",
            voice_idle: "⏺ Voice",
            voice_stop: "⏹ Stop",
            voice_transcribing: "… Transcribing",
            voice_missing_config: "[voice].api_key is not configured",
            voice_error: "Voice input failed",
            voice_cancelled: "Voice input cancelled",
            history_title: " Task History (Enter to retry, Esc to close) ",
            help_title: " Help (Esc to close) ",
            diff_popup_title: " {} ",
            tool_popup_read_error: "Could not read file: {}",
            tool_popup_empty: "No content available.",

            mode_normal: " NORMAL ",
            mode_insert: " INSERT ",
            mode_palette: " PALETTE ",
            mode_select: " SELECT ",
            mode_file_picker: " FILES ",
            theme_dark: "Dark",
            theme_light: "Light",
            theme_solarized_dark: "SolarizedDark",
            theme_solarized_light: "SolarizedLight",
            theme_gruvbox_dark: "GruvboxDark",
            theme_nord: "Nord",
            theme_retro: "Retro",
            theme_kawaii: "Kawaii",
            theme_japanese: "Wa",
            theme_brutal: "Brutal",
            theme_ink: "Ink",
            theme_ink_light: "InkLight",
            theme_claude: "Claude",
            theme_claude_dark: "Claude Dark",
            // Four placeholders, filled in this order: mode, focused panel,
            // theme, language. The focused-panel slot mirrors the other
            // `render_status_bar` arms (`{mode} {focus} │ …`).
            status_idle_tmpl: "{} {} │ ⌨H Hist │ 🎨 {} │ 🌐 {} │ ? Help │ ✕ Quit",
            status_planning: "Planning...",
            status_executing_tmpl: "Executing step {}",
            status_running_tmpl: "running {}",
            status_done_tmpl: "{} {} | ✅ Task completed",

            bottom_tips_log: "[j/k scroll] [g/G top/bottom] [y copy] [Y copy code]",
            bottom_branch_unknown: "unknown",
            bottom_model_unknown: "-",
            bottom_uptime: "Up",
            bottom_out: "out",
            bottom_think: "think",
            bottom_ctx: "ctx",
            bottom_avg: "avg",
            bottom_permission_default: "default",
            bottom_permission_plan: "plan",
            bottom_permission_auto: "auto",

            popup_copy_hint: " [y] Copy ",
            popup_copy_done: " ✓ Copied ",
            popup_close_hint: " [Esc] Close ",
            popup_scroll_hint: " [j/k] Scroll ",
            palette_empty: "No matching commands",
            select_empty: "No options",
            select_no_match: "No matching options",
            select_arrow: "▶ ",
            select_hint_nav: " Select ",
            select_hint_confirm: " Confirm ",
            select_hint_cancel: " Cancel ",
            select_hint_toggle: " Toggle ",
            select_hint_filter: " Filter ",
            select_filter_placeholder: "type to filter",
            pending_cancel_btn: "Cancel",
            subagent_cancel_btn: "Cancel",

            help_header_shortcuts: "⌨️  Keyboard Shortcuts:",
            help_normal_header: "  🔤 Normal Mode (Esc from Insert)",
            help_jk: "    j/k         Scroll log",
            help_gg: "    gg          Go to top of log",
            help_G: "    G           Go to bottom of log",
            help_y: "    y           Copy selected to clipboard",
            help_z: "    z           Fold/unfold the first tool run in view",
            help_t: "    t           Open/close thinking card popup",
            help_colon: "    /           Command palette (commands & skills)",
            help_insert_header: "  ✏️  Insert Mode (i or Enter from Normal)",
            help_type_task: "    Type task or /skill, Enter to submit, @ to attach file",
            help_queued_submit: "    Enter while running  Queue (follow) or steer (/prompt-queue to switch; [Cancel] drops)",
            help_ctrl_z: "    Ctrl+Z/Y    Undo/redo input",
            help_global_header: "  🌐 Global",
            help_yn: "    ↑↓/j/k      Move in select popup; Enter/Esc confirm/cancel",
            help_ctrl_h: "    Ctrl+H      Show history",
            help_ctrl_t: "    Ctrl+T      Toggle theme",
            help_ctrl_l: "    Ctrl+L      Toggle language",
            help_ctrl_qmark: "    Ctrl+?      This help",
            help_q: "    q           Quit",
            help_mouse_header: "  🖱️  Mouse",
            help_click_drag: "    Click/Drag     Select (2x:word, 3x:line)",
            help_scroll: "    Scroll wheel   Scroll panel",
            help_y_copy: "    y              Copy selection to clipboard",
            help_voice_record_tmpl: "    {}    Voice recording (start/stop)",

            copied_tmpl: "📋 Copied: {}",
            copied_terminal_tmpl: "📋 Copied to terminal clipboard: {}",
            copied_internal_tmpl: "📋 Copied to internal buffer (clipboard unavailable): {}",
            copied_summary_tmpl: "{} lines · {}",
            copied_summary_one_tmpl: "1 line · {}",
            pasted_attachment_tmpl: "📎 Copied {} pasted file(s) into .tact/attachments",

            no_options: "⚠ No options available",
            selected_tmpl: "✓ Selected: {}",
            selection_cancelled: "✗ Selection cancelled",
            log_saved_tmpl: "Log saved to {}",
            log_save_failed: "Failed to save log",

            model_select_prompt_tmpl: "Select model ({})",
            model_list_empty_tmpl: "No models configured. Add models = [...] under [llm.providers.{}]",
            model_config_unavailable: "Config not loaded; cannot switch model",
            model_switched_tmpl: "✓ Model switched to {}",
            model_switch_failed_tmpl: "✗ Failed to switch model: {}",
            model_no_config_file: "No config file to update (session-only)",
            model_persist_prompt: "Save to config?",
            persist_yes: "Yes",
            persist_no: "No",
            model_persisted_tmpl: "✓ Saved model = \"{}\" to config",
            model_persist_failed_tmpl: "✗ Failed to save model: {}",
            model_session_only: "Session-only; restart restores config model",
            model_thinking_budget_prompt: "Thinking budget",
            model_thinking_budget_off: "Off (0)",
            model_thinking_budget_low: "Low (8K)",
            model_thinking_budget_medium: "Medium (32K)",
            model_thinking_budget_high: "High (64K)",
            model_thinking_budget_max: "Max (128K)",
            model_switched_with_budget_tmpl: "✓ Model set to {}; thinking budget set to {}",
            model_persist_with_budget_prompt: "Save this model and thinking budget to config?",
            model_persisted_with_budget_tmpl: "✓ Saved model {} and thinking budget {} to config",
            model_session_only_with_budget_tmpl: "Model {} and thinking budget {} apply only to this session",

            model_effort_prompt: "Reasoning effort",
            model_effort_minimal: "Minimal",
            model_effort_low: "Low",
            model_effort_medium: "Medium",
            model_effort_high: "High",
            model_effort_xhigh: "X-High",
            model_effort_max: "Max",
            model_effort_switched_tmpl: "✓ Model set to {}; reasoning effort set to {}",
            model_persist_with_effort_prompt: "Save this model and reasoning effort to config?",
            model_persisted_with_effort_tmpl: "✓ Saved model {} and reasoning effort {} to config",
            model_session_only_with_effort_tmpl: "Model {} and reasoning effort {} apply only to this session",

            // ---- /model-subagent ----
            model_subagent_select_prompt_tmpl: "Select subagent model ({})",
            model_subagent_list_empty_tmpl: "No models configured for subagent. Add models = [...] under [llm.providers.{}]",
            model_subagent_switched_tmpl: "✓ Subagent model switched to {}",
            model_subagent_switch_failed_tmpl: "✗ Failed to switch subagent model: {}",
            model_subagent_switched_with_budget_tmpl: "✓ Subagent model set to {}; thinking budget set to {}",
            model_subagent_persist_with_budget_prompt: "Save this subagent model and thinking budget to config?",
            model_subagent_persisted_with_budget_tmpl: "✓ Saved subagent model {} and thinking budget {} to config",
            model_subagent_session_only_with_budget_tmpl: "Subagent model {} and thinking budget {} apply only to this session",
            model_subagent_not_configured: "Subagent provider not configured. Add [agent.subagent] to your config.",

            cmd_theme: tact_catalog::BuiltinCommand::Theme.description().en,
            cmd_model: tact_catalog::BuiltinCommand::Model.description().en,
            cmd_model_subagent: tact_catalog::BuiltinCommand::ModelSubagent.description().en,
            cmd_permission: tact_catalog::BuiltinCommand::Permission.description().en,
            cmd_view_system_prompt: tact_catalog::BuiltinCommand::ViewSystemPrompt
                .description()
                .en,
            cmd_save: tact_catalog::BuiltinCommand::Save.description().en,
            cmd_compact: tact_catalog::BuiltinCommand::Compact.description().en,
            cmd_cancel: tact_catalog::BuiltinCommand::Cancel.description().en,
            cmd_subagent_cancel: tact_catalog::BuiltinCommand::SubagentCancel
                .description()
                .en,
            cmd_quit: tact_catalog::BuiltinCommand::Quit.description().en,
            cmd_help: tact_catalog::BuiltinCommand::Help.description().en,
            cmd_history: tact_catalog::BuiltinCommand::History.description().en,
            cmd_balance: tact_catalog::BuiltinCommand::Balance.description().en,
            cmd_lang: tact_catalog::BuiltinCommand::Lang.description().en,
            cmd_skill: tact_catalog::BuiltinCommand::Skill.description().en,
            cmd_plugin: tact_catalog::BuiltinCommand::Plugin.description().en,
            cmd_mcp: tact_catalog::BuiltinCommand::Mcp.description().en,
            cmd_hooks: tact_catalog::BuiltinCommand::Hooks.description().en,
            cmd_hook_output: tact_catalog::BuiltinCommand::HookOutput.description().en,
            cmd_fold_commentary: tact_catalog::BuiltinCommand::FoldCommentary
                .description()
                .en,
            cmd_prompt_queue: tact_catalog::BuiltinCommand::PromptQueue.description().en,
            cmd_tasks_dag: tact_catalog::BuiltinCommand::TasksDag.description().en,
            cmd_trajectory: tact_catalog::BuiltinCommand::Trajectory.description().en,
            cmd_stats: tact_catalog::BuiltinCommand::Stats.description().en,
            cmd_background: tact_catalog::BuiltinCommand::Background.description().en,
            cmd_goal: tact_catalog::BuiltinCommand::Goal.description().en,
            cmd_try_again: tact_catalog::BuiltinCommand::TryAgain.description().en,
            permission_select_prompt: "Permission mode",
            permission_option_default: "Default — ask for writes",
            permission_option_plan: "Plan — read only",
            permission_option_auto: "Auto — allow all (incl. high)",
            permission_set_tmpl: "✓ Permission mode set to {}",
            plugin_request_queued: "▶ Plugin request queued…",
            plugin_worker_unavailable: "⚠ Plugin worker is unavailable",
            plugin_usage: "Usage: /plugin list | /plugin reload | /plugin uninstall <name> | /plugin update <name> | /plugin marketplace list",
            skill_usage: "Usage: /skill list — list available skills. /skill reload — rescan the skill roots without restarting. /skill <name> [args] — run a skill. (Skills are no longer first-level commands; `/<name>` still works.)",
            mcp_usage: "Usage: /mcp auth <server> (or /mcp login <server>) — authorize a remote (OAuth) MCP server. /mcp list — show configured servers and their live status (idle only). /mcp prompts [server] — list the prompts the servers publish. /mcp prompt <server> <name> [key=value ...] — run one. Manage servers from the CLI: `tact-ui mcp list|get|add|remove|login|logout`.",
            mcp_prompt_argument_syntax: "arguments after <server> <name> must be key=value, e.g. /mcp prompt basic-memory search_knowledge_base query=notes — got `{}`",
            mcp_auth_started_tmpl: "🔐 Starting MCP authorization for {} (watch for the URL below)...",
            hooks_usage: "Usage: /hooks list — show every configured hook and whether it has been reviewed (idle only). /hooks trust --all | /hooks trust --source <label> — approve the exact definitions that will run, from the next session onward. /hooks forget --all — revoke every approval. The same review is available as `tact-ui hooks list|trust|forget`.",
            plugin_completed_tmpl: "plugin completed: {}",
            plugin_reload_failed_tmpl: "plugin skill refresh failed: {}",
            plugin_worker_failed_tmpl: "plugin error: {}",
            plugin_installed_tmpl: "✓ Installed plugin {} from {}",
            plugin_uninstalled_tmpl: "✓ Uninstalled plugin {}",
            plugin_updated_tmpl: "✓ Updated plugin {} from {} ({})",
            plugin_up_to_date_tmpl: "✓ Plugin {} is up to date ({}@{})",
            plugin_list_empty: "(no plugins installed)",
            plugin_list_title_tmpl: "🔌 Installed plugins ({})",
            plugin_list_header: "| Plugin | Marketplace | Skills | Cmds | Hooks | MCP |",
            plugin_reloaded_tmpl: "✓ Reloaded {} installed plugin(s)",
            marketplace_added_tmpl: "added marketplace {}",
            marketplace_list_empty: "(no marketplaces)",
            marketplace_list_title_tmpl: "🔌 Marketplaces ({})",
            marketplace_list_header: "| Name | Root / Source |",
            marketplace_updated_tmpl: "updated marketplace {} ({} plugin(s))",
            marketplace_removed_tmpl: "removed marketplace {}",
            plugin_operation_install: "install plugin",
            plugin_operation_uninstall: "uninstall plugin",
            plugin_operation_update: "update plugin",
            plugin_operation_list: "list plugins",
            plugin_operation_reload: "reload plugins",
            plugin_operation_marketplace_add: "add marketplace",
            plugin_operation_marketplace_list: "list marketplaces",
            plugin_operation_marketplace_update: "update marketplace",
            plugin_operation_marketplace_remove: "remove marketplace",
            plugin_operation_failed_tmpl: "{} failed: {}",
            skill_reloaded_tmpl: "📋 Reloaded {} skill(s)",
            skill_reload_failed_tmpl: "⚠ Failed to reload skills: {}",
            slash_section_commands: "Commands",
            slash_section_skills: "Skills",
            slash_title_mixed: "Commands / Skills",

            step_started_tmpl: "▶ Executing: {}",
            step_success_prefix: "✓",
            step_fail_prefix: "✗",
            step_finished_simple_tmpl: "{} Step {}: {}",
            step_finished_args_tmpl: "{} Step {}: {}({})",
            step_bytes_tmpl: " [{}B]",
            step_ms_tmpl: " [{}ms]",
            step_sec_tmpl: " [{}s]",
            step_failed_tmpl: "✗ Step {} failed: {}",
            error_tmpl: "❌ Error: {}",
            thinking_title_active: "(╭ರ_•́) Thinking...",
            thinking_title_done: "(╭ರ_•́) Thought",
            thinking_line_prefix: "│ {}",
            user_msg_prefix: "💬 {}",
            user_msg_cont: "  {}",
            theme_select_prompt: "Select theme",
            theme_persist_prompt: "Save theme to config?",
            theme_persisted_tmpl: "✓ Saved theme = \"{}\" to config",
            theme_persist_failed_tmpl: "✗ Failed to save theme: {}",
            theme_session_only_tmpl: "🎨 Theme: {} (this session only)",
            lang_persist_prompt: "Save language to config?",
            lang_persisted_tmpl: "✓ Saved language = \"{}\" to config",
            lang_persist_failed_tmpl: "✗ Failed to save language: {}",
            lang_session_only_tmpl: "🌐 Language: {} (this session only)",
            hook_output_shown_tmpl: "👁 Hook output: shown in the log ({})",
            hook_output_hidden_tmpl: "🙈 Hook output: hidden from the log ({})",
            fold_commentary_folded_tmpl: "▸ Narration: folded into one row ({})",
            fold_commentary_open_tmpl: "▾ Narration: shown in full ({})",
            hook_output_persisted: "saved to config",
            hook_output_session_only: "this session only",
            fold_commentary_persisted: "saved to config",
            fold_commentary_session_only: "this session only",
            hook_output_persist_failed_tmpl: "✗ Failed to save hook output: {}",
            fold_commentary_persist_failed_tmpl: "✗ Failed to save the narration fold: {}",
            prompt_queue_follow_tmpl: "⏳ Prompt queue: follow — busy input waits for the current task ({})",
            prompt_queue_steer_tmpl: "⏩ Prompt queue: steer — busy input joins the running task ({})",
            prompt_queue_persisted: "saved to config",
            prompt_queue_session_only: "this session only",
            prompt_queue_persist_failed_tmpl: "✗ Failed to save the prompt queue mode: {}",
            skill_catalog_hidden_tmpl: "🚫 `{}` is hidden from the catalog ({})",
            skill_catalog_shown_tmpl: "✅ `{}` is back in the catalog ({})",
            skill_catalog_persisted: "saved to config",
            skill_catalog_session_only: "this session only",
            skill_catalog_persist_failed_tmpl: "✗ Failed to save the skill catalog: {}",
            skill_already_hidden_tmpl: "`{}` is already hidden from the catalog.",
            skill_already_shown_tmpl: "`{}` is already in the catalog.",
            skill_unknown_tmpl: "✗ Unknown skill `{}` — /skill list shows what is available.",

            input_too_long_tmpl: "⚠ Input too long (max {} characters). Please shorten your message.",
            skill_task_too_long_tmpl: "⚠ Skill payload too long (max {} characters). Shorten the skill body or args.",
            input_busy_msg: "⏳ Still processing previous prompt, please wait...",
            pending_submit_hint: "Message will be submitted after the current task finishes",
            cancel_noop_msg: "Nothing to cancel",
            subagent_cancel_usage_msg: "Usage: /subagent_cancel <child-id>",
            goal_usage_msg: "Usage: /goal create <objective> (creates and starts a run) | list [--all] | show <goal-id> | steer [<goal-id>] <text> | pause <goal-id> | resume <goal-id> | cancel <goal-id> | accept <goal-id> <text> | archive <goal-id> (file a finished Goal away) | unarchive <goal-id>",

            tasks_sticky_title: "Tasks",
            goals_sticky_title: "Goals",
            tasks_log_created_tmpl: "Tasks · {}/{} created",
            tasks_log_updated_tmpl: "Tasks · {}/{} updated",
            subagents_sticky_title: "Subagent",
            background_sticky_title: "Background",
            background_sticky_done: "done",

            startup_welcome: "Agent TUI started. Press 'i' for insert mode, '/' for commands.",
            startup_mode_hint: "Current mode: Insert. Type a task and press Enter. Shift+Enter for new line.",
            startup_quotes: &[
                "  thoughtful communication",
                "  🧠 think before you act",
                "  ⚡ code at the speed of thought",
                "  🔨 build something great",
                "  🌟 every line counts",
                "  🎯 focus on what matters",
                "  🚀 ship it",
                "  🤖 beep boop, let's code",
                "  🌱 grow your ideas",
            ],
            exit_bye: "Bye! 🔔",

            scroll_indicator_tmpl: "↕ {}/{} ",
            task_stats_prefix: "Task stats:",
            task_stats_copy_btn: "⎘",
            hook_context_label: "hook context",
            hook_context_more_tmpl: "… {} more lines · {}",
            hook_status_label: "hook",
            fold_tools: "{} tools",
            fold_tools_one: "{} tool",
            fold_failed: "{} failed",
            fold_thoughts: "{} thoughts",
            fold_thoughts_one: "{} thought",
            fold_notes: "{} notes",
            fold_notes_one: "{} note",
            fold_sep: " · ",
            fold_repeat: "{} ×{}",
        }
    }

    fn chinese() -> Self {
        Self {
            log_title: " [日志] ",
            thinking_card_title_active: " 🧠 思考 ",
            thinking_card_title_done: " 🧠 已思考 ",
            thinking_card_bottom: " ⏱ {} | ↕ {}/{} 行 | {}",
            thinking_card_bottom_done: " ⏱ {} | {} 行 | {}",
            thinking_card_bottom_done_one: " ⏱ {} | {} 行 | {}",
            // 与英文同一枚字形（`md-gesture_double_tap`，U+F073C），中文只换动词。
            thinking_card_action: "󰜼 打开",
            diff_card_title: "+{} {}",
            diff_card_bottom: " 点击查看完整代码 ",
            tool_error_card_title: " 错误 ",
            tool_error_card_bottom: " 点击查看完整错误 ",
            code_card_bottom: " 点击查看完整代码 ",
            tool_card_progress_tmpl: " {}/{} 行 | {} ",
            code_card_progress_tmpl: " +{} 行 | {}",
            tool_phase_running: "运行中",
            tool_phase_queued: "排队中",
            tool_phase_success: "成功",
            tool_phase_failed: "失败",
            tool_phase_cancelled: "已取消",
            tool_cancelled_card_title: " 已取消 ",
            tool_cancelled_card_bottom: " 点击查看详情 ",
            tool_meta_sep: " · ",
            tool_live_output_title: "实时输出",
            tool_live_output_bottom: " 点击查看已缓冲输出 ",
            tool_collapsed_output_hint: "{} 行 · {}",
            tool_collapsed_output_hint_one: "{} 行 · {}",
            // 与英文同一枚字形（`md-gesture_double_tap`，U+F073C），中文只换动词。
            tool_collapsed_output_action: "󰜼 打开",
            subagent_popup_lines: "{} 行",
            subagent_popup_more_lines: "⋯ 还有 {} 行",
            subagent_popup_expand_action: "▾ 展开",
            subagent_popup_collapse_action: "▴ 收起",
            subagent_view_expand_hint: "Enter 全部展开",
            subagent_view_collapse_hint: "Enter 全部收起",
            subagent_view_mode_badge: "normal · esc 返回",
            palette_title: " 命令面板 /{} ",
            file_picker_title: " 附加文件 ",
            command_title: " ⌘ 命令 ",
            input_box_title: " ❯ 输入 (Shift/Alt+Enter 换行) ",
            scroll_back_badge: "新活动",
            scroll_back_action: "↓ 回到最新 · esc",
            subagent_scroll_back_action: "↓ 回到最新 · G",
            input_box_placeholder: "输入任务，按 Enter 提交…",
            voice_idle: "⏺ 语音",
            voice_stop: "⏹ 停止",
            voice_transcribing: "… 转写中",
            voice_missing_config: "未配置 [voice].api_key",
            voice_error: "语音输入失败",
            voice_cancelled: "已取消语音输入",
            history_title: " 任务历史 (Enter 重试, Esc 关闭) ",
            help_title: " 帮助 (Esc 关闭) ",
            diff_popup_title: " {} ",
            tool_popup_read_error: "无法读取文件: {}",
            tool_popup_empty: "没有可显示的内容。",

            mode_normal: " 普通 ",
            mode_insert: " 插入 ",
            mode_palette: " 面板 ",
            mode_select: " 选择 ",
            mode_file_picker: " 文件 ",
            theme_dark: "暗色",
            theme_light: "亮色",
            theme_solarized_dark: "Solarized暗",
            theme_solarized_light: "Solarized亮",
            theme_gruvbox_dark: "Gruvbox暗",
            theme_nord: "Nord",
            theme_retro: "复古",
            theme_kawaii: "可爱",
            theme_japanese: "和風",
            theme_brutal: "粗野",
            theme_ink: "墨色",
            theme_ink_light: "墨色亮",
            theme_claude: "Claude",
            theme_claude_dark: "Claude 暗",
            status_idle_tmpl: "{} {} │ H 历史 │ 🎨 {} │ 🌐 {} │ ? 帮助 │ ✕ 退出",
            status_planning: "规划中...",
            status_executing_tmpl: "正在执行步骤 {}",
            status_running_tmpl: "并行中 {}",
            status_done_tmpl: "{} {} | ✅ 任务完成",

            bottom_tips_log: "[j/k 滚动] [g/G 顶部/底部] [y 复制] [Y 复制代码]",
            bottom_branch_unknown: "未知",
            bottom_model_unknown: "-",
            bottom_uptime: "运行",
            bottom_out: "输出",
            bottom_think: "思考",
            bottom_ctx: "ctx",
            bottom_avg: "均",
            bottom_permission_default: "默认",
            bottom_permission_plan: "计划",
            bottom_permission_auto: "自动",

            popup_copy_hint: " [y] 复制 ",
            popup_copy_done: " ✓ 已复制 ",
            popup_close_hint: " [Esc] 关闭 ",
            popup_scroll_hint: " [j/k] 滚动 ",
            palette_empty: "没有匹配的命令",
            select_empty: "无选项",
            select_no_match: "没有匹配的选项",
            select_arrow: "▶ ",
            select_hint_nav: " 选择 ",
            select_hint_confirm: " 确认 ",
            select_hint_cancel: " 取消 ",
            select_hint_toggle: " 勾选 ",
            select_hint_filter: " 筛选 ",
            select_filter_placeholder: "输入以筛选",
            pending_cancel_btn: "取消",
            subagent_cancel_btn: "取消",

            help_header_shortcuts: "⌨️  键盘快捷键:",
            help_normal_header: "  🔤 普通模式 (在插入模式按 Esc)",
            help_jk: "    j/k         滚动日志",
            help_gg: "    gg          跳到日志顶部",
            help_G: "    G           跳到日志底部",
            help_y: "    y           复制选中内容到剪贴板",
            help_z: "    z           折叠/展开视野内第一个工具组",
            help_t: "    t           打开/关闭思考卡片弹窗",
            help_colon: "    /           命令面板 (内置命令与 Skills)",
            help_insert_header: "  ✏️  插入模式 (在普通模式按 i 或 Enter)",
            help_type_task: "    输入任务或 /skill，Enter 提交，@ 附加文件",
            help_queued_submit: "    运行中输入按 Enter 排队（follow）或引导（/prompt-queue 切换；[取消] 丢弃）",
            help_ctrl_z: "    Ctrl+Z/Y    撤销/重做输入",
            help_global_header: "  🌐 全局",
            help_yn: "    ↑↓/j/k      选择弹窗移动；Enter/Esc 确认/取消",
            help_ctrl_h: "    Ctrl+H      显示历史",
            help_ctrl_t: "    Ctrl+T      切换主题",
            help_ctrl_l: "    Ctrl+L      切换语言",
            help_ctrl_qmark: "    Ctrl+?      显示帮助",
            help_q: "    q           退出",
            help_mouse_header: "  🖱️  鼠标",
            help_click_drag: "    双击/三击    选词/选行, 拖拽选择",
            help_scroll: "    滚轮         滚动面板",
            help_y_copy: "    y            复制选中内容到剪贴板",
            help_voice_record_tmpl: "    {}    语音录制 (开始/停止)",

            copied_tmpl: "📋 已复制: {}",
            copied_terminal_tmpl: "📋 已复制到终端剪贴板: {}",
            copied_internal_tmpl: "📋 已复制到内部缓冲区 (剪贴板不可用): {}",
            copied_summary_tmpl: "{} 行 · {}",
            copied_summary_one_tmpl: "1 行 · {}",
            pasted_attachment_tmpl: "📎 已把 {} 个粘贴的文件复制到 .tact/attachments",

            no_options: "⚠ 无可用选项",
            selected_tmpl: "✓ 已选择: {}",
            selection_cancelled: "✗ 选择已取消",
            log_saved_tmpl: "日志已保存到 {}",
            log_save_failed: "保存日志失败",

            model_select_prompt_tmpl: "选择模型 ({})",
            model_list_empty_tmpl: "未配置模型列表。请在 [llm.providers.{}] 下添加 models = [...]",
            model_config_unavailable: "配置未加载，无法切换模型",
            model_switched_tmpl: "✓ 已切换模型为 {}",
            model_switch_failed_tmpl: "✗ 切换模型失败: {}",
            model_no_config_file: "没有可更新的配置文件（仅本次会话生效）",
            model_persist_prompt: "保存到配置文件？",
            persist_yes: "是",
            persist_no: "否",
            model_persisted_tmpl: "✓ 已将 model = \"{}\" 写入配置",
            model_persist_failed_tmpl: "✗ 保存模型失败: {}",
            model_session_only: "仅本次会话生效；重启后恢复配置中的 model",
            model_thinking_budget_prompt: "思考预算",
            model_thinking_budget_off: "关闭 (0)",
            model_thinking_budget_low: "低 (8K)",
            model_thinking_budget_medium: "中 (32K)",
            model_thinking_budget_high: "高 (64K)",
            model_thinking_budget_max: "最大 (128K)",
            model_switched_with_budget_tmpl: "✓ 模型已设为 {}；思考预算已设为 {}",
            model_persist_with_budget_prompt: "将此模型和思考预算保存到配置文件？",
            model_persisted_with_budget_tmpl: "✓ 已将模型 {} 和思考预算 {} 保存到配置文件",
            model_session_only_with_budget_tmpl: "模型 {} 和思考预算 {} 仅在当前会话生效",

            model_effort_prompt: "推理强度 (effort)",
            model_effort_minimal: "Minimal",
            model_effort_low: "Low",
            model_effort_medium: "Medium",
            model_effort_high: "High",
            model_effort_xhigh: "X-High",
            model_effort_max: "Max",
            model_effort_switched_tmpl: "✓ 模型已设为 {}；推理强度已设为 {}",
            model_persist_with_effort_prompt: "将此模型和推理强度保存到配置文件？",
            model_persisted_with_effort_tmpl: "✓ 已将模型 {} 和推理强度 {} 保存到配置文件",
            model_session_only_with_effort_tmpl: "模型 {} 和推理强度 {} 仅在当前会话生效",

            // ---- /model-subagent ----
            model_subagent_select_prompt_tmpl: "选择 Subagent 模型 ({})",
            model_subagent_list_empty_tmpl: "未配置 Subagent 模型。在 [llm.providers.{}] 中添加 models = [...]",
            model_subagent_switched_tmpl: "✓ Subagent 模型已切换到 {}",
            model_subagent_switch_failed_tmpl: "✗ Subagent 模型切换失败: {}",
            model_subagent_switched_with_budget_tmpl: "✓ Subagent 模型已设为 {}；思考预算已设为 {}",
            model_subagent_persist_with_budget_prompt: "保存此 Subagent 模型和思考预算到配置文件？",
            model_subagent_persisted_with_budget_tmpl: "✓ 已将 Subagent 模型 {} 和思考预算 {} 保存到配置文件",
            model_subagent_session_only_with_budget_tmpl: "Subagent 模型 {} 和思考预算 {} 仅在当前会话生效",
            model_subagent_not_configured: "未配置 Subagent 提供者。在配置文件中添加 [agent.subagent]。",

            cmd_theme: tact_catalog::BuiltinCommand::Theme.description().zh,
            cmd_model: tact_catalog::BuiltinCommand::Model.description().zh,
            cmd_model_subagent: tact_catalog::BuiltinCommand::ModelSubagent.description().zh,
            cmd_permission: tact_catalog::BuiltinCommand::Permission.description().zh,
            cmd_view_system_prompt: tact_catalog::BuiltinCommand::ViewSystemPrompt
                .description()
                .zh,
            cmd_save: tact_catalog::BuiltinCommand::Save.description().zh,
            cmd_compact: tact_catalog::BuiltinCommand::Compact.description().zh,
            cmd_cancel: tact_catalog::BuiltinCommand::Cancel.description().zh,
            cmd_subagent_cancel: tact_catalog::BuiltinCommand::SubagentCancel
                .description()
                .zh,
            cmd_quit: tact_catalog::BuiltinCommand::Quit.description().zh,
            cmd_help: tact_catalog::BuiltinCommand::Help.description().zh,
            cmd_history: tact_catalog::BuiltinCommand::History.description().zh,
            cmd_balance: tact_catalog::BuiltinCommand::Balance.description().zh,
            cmd_lang: tact_catalog::BuiltinCommand::Lang.description().zh,
            cmd_skill: tact_catalog::BuiltinCommand::Skill.description().zh,
            cmd_plugin: tact_catalog::BuiltinCommand::Plugin.description().zh,
            cmd_mcp: tact_catalog::BuiltinCommand::Mcp.description().zh,
            cmd_hooks: tact_catalog::BuiltinCommand::Hooks.description().zh,
            cmd_hook_output: tact_catalog::BuiltinCommand::HookOutput.description().zh,
            cmd_fold_commentary: tact_catalog::BuiltinCommand::FoldCommentary
                .description()
                .zh,
            cmd_prompt_queue: tact_catalog::BuiltinCommand::PromptQueue.description().zh,
            cmd_tasks_dag: tact_catalog::BuiltinCommand::TasksDag.description().zh,
            cmd_trajectory: tact_catalog::BuiltinCommand::Trajectory.description().zh,
            cmd_stats: tact_catalog::BuiltinCommand::Stats.description().zh,
            cmd_background: tact_catalog::BuiltinCommand::Background.description().zh,
            cmd_goal: tact_catalog::BuiltinCommand::Goal.description().zh,
            cmd_try_again: tact_catalog::BuiltinCommand::TryAgain.description().zh,
            permission_select_prompt: "权限模式",
            permission_option_default: "默认 — 写入需确认",
            permission_option_plan: "只读 — 阻止所有写操作",
            permission_option_auto: "自动 — 放行全部操作（含高危）",
            permission_set_tmpl: "✓ 权限模式已设为 {}",
            plugin_request_queued: "▶ 插件请求已加入队列…",
            plugin_worker_unavailable: "⚠ 插件工作线程不可用",
            plugin_usage: "用法：/plugin list | /plugin reload | /plugin uninstall <名称> | /plugin update <名称> | /plugin marketplace list",
            skill_usage: "用法：/skill list —— 列出可用技能。/skill reload —— 重新扫描技能根目录，无需重启。/skill <名称> [参数] —— 运行技能。（技能不再是一级命令，`/<名称>` 仍可用。）",
            mcp_usage: "用法：/mcp auth <服务器名>（或 /mcp login <服务器名>）—— 为远程（OAuth）MCP 服务器授权。/mcp list —— 列出已配置服务器及其当前状态（仅空闲时）。/mcp prompts [服务器名] —— 列出服务器发布的 prompt。/mcp prompt <服务器名> <名称> [key=value ...] —— 运行其中一个。用 CLI 管理服务器：`tact-ui mcp list|get|add|remove|login|logout`。",
            mcp_prompt_argument_syntax: "<服务器名> <名称> 之后的参数必须是 key=value，例如 /mcp prompt basic-memory search_knowledge_base query=notes —— 收到 `{}`",
            mcp_auth_started_tmpl: "🔐 正在为 {} 启动 MCP 授权（请留意下方链接）...",
            hooks_usage: "用法：/hooks list —— 列出所有已配置的 hook 及是否已审核（仅空闲时）。/hooks trust --all | /hooks trust --source <标签> —— 批准即将运行的确切定义，从下一个会话起生效。/hooks forget --all —— 撤销全部批准。同样的审核也可用 `tact-ui hooks list|trust|forget`。",
            plugin_completed_tmpl: "插件操作完成：{}",
            plugin_reload_failed_tmpl: "插件技能刷新失败：{}",
            plugin_worker_failed_tmpl: "插件错误：{}",
            plugin_installed_tmpl: "✓ 已安装插件 {}（来自 {}）",
            plugin_uninstalled_tmpl: "✓ 已卸载插件 {}",
            plugin_updated_tmpl: "✓ 已更新插件 {}（来自 {}，{}）",
            plugin_up_to_date_tmpl: "✓ 插件 {} 已是最新（{}@{}）",
            plugin_list_empty: "（未安装任何插件）",
            plugin_list_title_tmpl: "🔌 已安装插件（{}）",
            plugin_list_header: "| 插件 | 市场 | 技能 | 命令 | 钩子 | MCP |",
            plugin_reloaded_tmpl: "✓ 已重新加载 {} 个已安装插件",
            marketplace_added_tmpl: "已添加市场 {}",
            marketplace_list_empty: "（未注册任何市场）",
            marketplace_list_title_tmpl: "🔌 市场（{}）",
            marketplace_list_header: "| 名称 | 根目录 / 源 |",
            marketplace_updated_tmpl: "已更新市场 {}（{} 个插件）",
            marketplace_removed_tmpl: "已移除市场 {}",
            plugin_operation_install: "安装插件",
            plugin_operation_uninstall: "卸载插件",
            plugin_operation_update: "更新插件",
            plugin_operation_list: "列出插件",
            plugin_operation_reload: "重新加载插件",
            plugin_operation_marketplace_add: "添加市场",
            plugin_operation_marketplace_list: "列出市场",
            plugin_operation_marketplace_update: "更新市场",
            plugin_operation_marketplace_remove: "移除市场",
            plugin_operation_failed_tmpl: "{}失败：{}",
            skill_reloaded_tmpl: "📋 重新加载了 {} 个技能",
            skill_reload_failed_tmpl: "⚠ 重新加载技能失败：{}",
            slash_section_commands: "命令",
            slash_section_skills: "技能",
            slash_title_mixed: "命令 / 技能",

            step_started_tmpl: "▶ 正在执行: {}",
            step_success_prefix: "✓",
            step_fail_prefix: "✗",
            step_finished_simple_tmpl: "{} 步骤 {}: {}",
            step_finished_args_tmpl: "{} 步骤 {}: {}({})",
            step_bytes_tmpl: " [{}字节]",
            step_ms_tmpl: " [{}毫秒]",
            step_sec_tmpl: " [{}秒]",
            step_failed_tmpl: "✗ 步骤 {} 失败: {}",
            error_tmpl: "❌ 错误: {}",
            thinking_title_active: "(╭ರ_•́) 思考...",
            thinking_title_done: "(╭ರ_•́) 已思考",
            thinking_line_prefix: "│ {}",
            user_msg_prefix: "💬 {}",
            user_msg_cont: "  {}",
            theme_select_prompt: "选择主题",
            theme_persist_prompt: "将主题保存到配置文件？",
            theme_persisted_tmpl: "✓ 已将 theme = \"{}\" 写入配置",
            theme_persist_failed_tmpl: "✗ 保存主题失败: {}",
            theme_session_only_tmpl: "🎨 主题: {}（仅本次会话）",
            lang_persist_prompt: "将语言保存到配置文件？",
            lang_persisted_tmpl: "✓ 已将 language = \"{}\" 写入配置",
            lang_persist_failed_tmpl: "✗ 保存语言失败: {}",
            lang_session_only_tmpl: "🌐 语言: {}（仅本次会话）",
            hook_output_shown_tmpl: "👁 hook 输出：在日志中显示（{}）",
            fold_commentary_folded_tmpl: "▸ 助手叙述：折叠成一行（{}）",
            fold_commentary_open_tmpl: "▾ 助手叙述：完整显示（{}）",
            hook_output_hidden_tmpl: "🙈 hook 输出：不在日志中显示（{}）",
            hook_output_persisted: "已写入配置",
            hook_output_session_only: "仅本次会话",
            fold_commentary_persisted: "已保存到配置",
            fold_commentary_session_only: "仅本次会话",
            hook_output_persist_failed_tmpl: "✗ 保存 hook 输出开关失败: {}",
            fold_commentary_persist_failed_tmpl: "✗ 保存叙述折叠开关失败: {}",
            prompt_queue_follow_tmpl: "⏳ 提示队列：follow — 忙时输入等待当前任务结束（{}）",
            prompt_queue_steer_tmpl: "⏩ 提示队列：steer — 忙时输入直接注入当前运行（{}）",
            prompt_queue_persisted: "已写入配置",
            prompt_queue_session_only: "仅本次会话",
            prompt_queue_persist_failed_tmpl: "✗ 保存提示队列模式失败: {}",
            skill_catalog_hidden_tmpl: "🚫 `{}` 已从目录中隐藏（{}）",
            skill_catalog_shown_tmpl: "✅ `{}` 已回到目录中（{}）",
            skill_catalog_persisted: "已写入配置",
            skill_catalog_session_only: "仅本次会话",
            skill_catalog_persist_failed_tmpl: "✗ 保存 skill 目录设置失败: {}",
            skill_already_hidden_tmpl: "`{}` 已经不在目录里了。",
            skill_already_shown_tmpl: "`{}` 已经在目录里了。",
            skill_unknown_tmpl: "✗ 未知 skill `{}` —— `/skill list` 会列出可用的。",

            input_too_long_tmpl: "⚠ 输入过长（最多 {} 个字符），请缩短后再发送。",
            skill_task_too_long_tmpl: "⚠ 技能内容过长（最多 {} 个字符），请缩短技能正文或参数。",
            input_busy_msg: "⏳ 上一个任务还在处理中，请稍候...",
            pending_submit_hint: "消息将在当前任务结束后自动提交",
            cancel_noop_msg: "当前没有可取消的任务",
            subagent_cancel_usage_msg: "用法：/subagent_cancel <child-id>",
            goal_usage_msg: "用法：/goal create <目标>（创建后立即开始执行） | list [--all] | show <goal-id> | steer [<goal-id>] <文本> | pause <goal-id> | resume <goal-id> | cancel <goal-id> | accept <goal-id> <文本> | archive <goal-id>（把已结束的 Goal 归档） | unarchive <goal-id>",

            tasks_sticky_title: "任务",
            goals_sticky_title: "目标",
            tasks_log_created_tmpl: "任务 · {}/{} 已创建",
            tasks_log_updated_tmpl: "任务 · {}/{} 已更新",
            subagents_sticky_title: "子代理",
            background_sticky_title: "后台任务",
            background_sticky_done: "已完成",

            startup_welcome: "Agent TUI 已启动。按 'i' 进入插入模式, '/' 打开命令面板。",
            startup_mode_hint: "当前模式: 插入。输入任务并按 Enter 提交。Shift+Enter 换行。",
            startup_quotes: &[
                "  thoughtful communication",
                "  🧠 三思而后行",
                "  ⚡ 以思维的速度编码",
                "  🔨 构建伟大的东西",
                "  🌟 每一行都重要",
                "  🎯 专注于重要的事",
                "  🚀 出发吧",
                "  🤖 哔啵哔啵，来写代码吧",
            ],
            exit_bye: "再见! 🔔",

            scroll_indicator_tmpl: "↕ {}/{} ",
            task_stats_prefix: "任务统计：",
            task_stats_copy_btn: "⎘",
            hook_context_label: "hook 上下文",
            hook_context_more_tmpl: "… 还有 {} 行 · {}",
            hook_status_label: "hook",
            fold_tools: "{} 个工具",
            fold_tools_one: "{} 个工具",
            fold_failed: "{} 个失败",
            fold_thoughts: "{} 段思考",
            fold_thoughts_one: "{} 段思考",
            fold_notes: "{} 段说明",
            fold_notes_one: "{} 段说明",
            fold_sep: " · ",
            fold_repeat: "{} ×{}",
        }
    }
}
