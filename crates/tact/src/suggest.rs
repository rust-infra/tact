//! Post-turn prompt suggestions.
//!
//! The host builds a [`TurnDigest`] from the canonical transcript after a
//! successful user turn; [`suggest`] turns it into at most
//! [`MAX_SUGGESTIONS`] next-prompt candidates. Everything here is pure: no
//! store, no provider, no UI. That keeps the rules table testable and leaves a
//! later model-backed engine a drop-in behind the same input/output.
//!
//! The rules are deliberately conservative. A coding turn that only answered
//! a question has done its work in the transcript itself; inventing "continue"
//! there costs the reader more than showing nothing. An empty result is a
//! valid answer, and the transport treats it as "withdraw the previous list".

use std::collections::{HashMap, HashSet};

use serde_json::Value;
use tact_agent_api::{AgentContentBlock, AgentMessage, MessageOrigin, ToolResultStatus};

/// At most this many candidates per turn.
pub const MAX_SUGGESTIONS: usize = 3;
/// Only the most recent tool outcomes inform a suggestion.
const MAX_TOOL_OUTCOMES: usize = 12;
/// A shell command longer than this is truncated in the chip text.
const MAX_LABEL_CHARS: usize = 48;

/// What a suggestion asks the reader to do next.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SuggestionKind {
    ReviewDiff,
    RunTests,
    FixFailure,
    ContinuePlan,
    VerifyGoal,
    /// A candidate produced by the model-backed suggester.
    Custom,
}

/// One next-prompt candidate.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Suggestion {
    pub text: String,
    pub kind: SuggestionKind,
}

/// A completed tool call, paired from its `ToolUse` and `ToolResult` blocks.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ToolOutcome {
    pub name: String,
    pub input: Value,
    pub status: ToolResultStatus,
}

/// The facts one user turn left behind.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct TurnDigest {
    pub user_text: String,
    pub final_text: String,
    pub tools: Vec<ToolOutcome>,
    /// The next open step on the session's task list, when there is one.
    pub plan_next: Option<String>,
    /// The next unmet required criterion of the active Goal, when there is one.
    pub goal_next: Option<String>,
    /// Suggestions already shown for this session, newest first. The caller
    /// passes what it knows; the rules skip exact repeats.
    pub recent: Vec<String>,
}

impl TurnDigest {
    /// Build a digest for the **last** user turn.
    ///
    /// Restricting to the last user message matters: a turn that answered a
    /// question after an earlier edit must not suggest "review the diff" for
    /// work three turns old. The slice starts at the last `User` origin and
    /// keeps every tool pair after it.
    pub fn from_transcript(transcript: &[AgentMessage], recent: &[String]) -> Self {
        let start = transcript
            .iter()
            .rposition(|message| message.origin == MessageOrigin::User)
            .unwrap_or(0);
        let turn = &transcript[start..];

        let user_text = turn
            .iter()
            .find(|message| message.origin == MessageOrigin::User)
            .map(AgentMessage::text_content)
            .unwrap_or_default();

        let final_text = turn
            .iter()
            .rev()
            .find(|message| {
                message.origin == MessageOrigin::Assistant
                    && !message.text_content().trim().is_empty()
            })
            .map(AgentMessage::text_content)
            .unwrap_or_default();

        let mut pending: HashMap<String, (String, Value)> = HashMap::new();
        let mut tools = Vec::new();
        for message in turn {
            for block in &message.content {
                match block {
                    AgentContentBlock::ToolUse { id, name, input } => {
                        pending.insert(id.clone(), (name.clone(), input.clone()));
                    }
                    AgentContentBlock::ToolResult {
                        tool_use_id,
                        status,
                        ..
                    } => {
                        if let Some((name, input)) = pending.remove(tool_use_id) {
                            tools.push(ToolOutcome {
                                name,
                                input,
                                status: *status,
                            });
                        }
                    }
                    _ => {}
                }
            }
        }
        if tools.len() > MAX_TOOL_OUTCOMES {
            tools.drain(..tools.len() - MAX_TOOL_OUTCOMES);
        }

        Self {
            user_text,
            final_text,
            tools,
            plan_next: None,
            goal_next: None,
            recent: recent.to_vec(),
        }
    }
}

/// Rule-based next-prompt candidates, in display order.
pub fn suggest(turn: &TurnDigest) -> Vec<Suggestion> {
    let zh = prefers_chinese(&turn.user_text);
    let failures: Vec<&ToolOutcome> = turn
        .tools
        .iter()
        .filter(|tool| {
            tool.status == ToolResultStatus::Failed
                && matches!(tool.name.as_str(), "bash" | "edit_file" | "write_file")
        })
        .collect();
    let edited = turn
        .tools
        .iter()
        .any(|tool| is_edit_tool(&tool.name) && tool.status == ToolResultStatus::Success);
    let tested = turn.tools.iter().any(is_test_command);

    let mut out = Vec::new();
    if let Some(failed) = failures.first() {
        out.push(Suggestion {
            text: if zh {
                format!("修复“{}”的失败", tool_label(failed))
            } else {
                format!("Fix the failure from “{}”", tool_label(failed))
            },
            kind: SuggestionKind::FixFailure,
        });
    }
    if edited {
        if !tested {
            out.push(Suggestion {
                text: if zh {
                    "运行相关测试".to_string()
                } else {
                    "Run the tests".to_string()
                },
                kind: SuggestionKind::RunTests,
            });
        }
        out.push(Suggestion {
            text: if zh {
                "查看这次改动的 diff".to_string()
            } else {
                "Review the diff".to_string()
            },
            kind: SuggestionKind::ReviewDiff,
        });
    } else if failures.is_empty() {
        // No immediate artifact to review or fix: fall through to the plan and
        // the active Goal. Their steps are broader than this turn, so they rank
        // behind an edit or a failure the reader can act on right now.
        if let Some(plan) = turn.plan_next.as_deref() {
            out.push(Suggestion {
                text: if zh {
                    format!("继续“{}”", truncate_label(plan))
                } else {
                    format!("Continue with “{}”", truncate_label(plan))
                },
                kind: SuggestionKind::ContinuePlan,
            });
        }
        if let Some(goal) = turn.goal_next.as_deref() {
            out.push(Suggestion {
                text: if zh {
                    format!("验证“{}”", truncate_label(goal))
                } else {
                    format!("Verify “{}”", truncate_label(goal))
                },
                kind: SuggestionKind::VerifyGoal,
            });
        }
    }

    dedupe(&mut out, &turn.recent);
    out.truncate(MAX_SUGGESTIONS);
    out
}

fn is_edit_tool(name: &str) -> bool {
    matches!(name, "edit_file" | "write_file")
}

/// A compact, tool-content-free brief for the model-backed suggester.
///
/// It carries the last user/assistant text and each tool's name, status, and
/// path/command — never the tool input itself, because a `write_file` input
/// carries the whole file. The caller caps it further with `max_tokens`.
pub fn model_brief(turn: &TurnDigest) -> String {
    let mut brief = String::from("<turn>\nuser:\n");
    brief.push_str(&truncate_text(&turn.user_text, 1_500));
    brief.push_str("\nassistant:\n");
    brief.push_str(&truncate_text(&turn.final_text, 2_500));
    if !turn.tools.is_empty() {
        brief.push_str("\ntools:\n");
        for tool in turn.tools.iter().rev().take(8).rev() {
            let status = match tool.status {
                ToolResultStatus::Success => "ok",
                ToolResultStatus::Failed => "failed",
                ToolResultStatus::Cancelled => "cancelled",
                ToolResultStatus::Unknown => "unknown",
            };
            brief.push_str(&format!("- {} {status} {}\n", tool.name, tool_label(tool)));
        }
    }
    if let Some(plan) = turn.plan_next.as_deref() {
        brief.push_str(&format!("plan next: {}\n", truncate_text(plan, 200)));
    }
    if let Some(goal) = turn.goal_next.as_deref() {
        brief.push_str(&format!("goal next: {}\n", truncate_text(goal, 200)));
    }
    brief.push_str("</turn>");
    brief
}

/// Parse the model's JSON array.
///
/// `None` means the reply was unusable and the caller should fall back to the
/// rules; `Some(vec![])` is a valid "nothing is clearly useful" answer and must
/// withdraw the previous list rather than resurrect it.
pub fn parse_model_suggestions(text: &str) -> Option<Vec<Suggestion>> {
    let start = text.find('[')?;
    let end = text.rfind(']')?;
    if end < start {
        return None;
    }
    let values: Vec<String> = serde_json::from_str(&text[start..=end]).ok()?;
    let mut out = Vec::new();
    for value in values {
        let value = value.split_whitespace().collect::<Vec<_>>().join(" ");
        if value.is_empty() || value.chars().count() > 200 || is_unsafe_suggestion(&value) {
            continue;
        }
        out.push(Suggestion {
            text: value,
            kind: SuggestionKind::Custom,
        });
    }
    dedupe(&mut out, &[]);
    out.truncate(MAX_SUGGESTIONS);
    Some(out)
}

fn is_unsafe_suggestion(text: &str) -> bool {
    let text = text.to_lowercase();
    [
        "rm -rf",
        "sudo ",
        "git push --force",
        "git push -f",
        "mkfs",
        "curl | sh",
        "curl|sh",
        "wget | sh",
        "wget|sh",
        ":(){",
    ]
    .iter()
    .any(|probe| text.contains(probe))
}

fn is_test_command(tool: &ToolOutcome) -> bool {
    if tool.name != "bash" {
        return false;
    }
    let Some(command) = tool.input.get("command").and_then(Value::as_str) else {
        return false;
    };
    let command = command.to_lowercase();
    [
        "cargo test",
        "pytest",
        "npm test",
        "npm run test",
        "bun test",
        "go test",
        "make test",
        "vitest",
        "jest",
        "gradle test",
        "mvn test",
        "scripts/check-rust.sh",
    ]
    .iter()
    .any(|probe| command.contains(probe))
}

fn tool_label(tool: &ToolOutcome) -> String {
    let raw = match tool.name.as_str() {
        "bash" => tool
            .input
            .get("command")
            .and_then(Value::as_str)
            .unwrap_or(tool.name.as_str()),
        "edit_file" | "write_file" => tool
            .input
            .get("path")
            .and_then(Value::as_str)
            .unwrap_or(tool.name.as_str()),
        _ => tool.name.as_str(),
    };
    truncate_label(raw)
}

fn truncate_label(text: &str) -> String {
    let one_line = text.split_whitespace().collect::<Vec<_>>().join(" ");
    if one_line.chars().count() <= MAX_LABEL_CHARS {
        return one_line;
    }
    let mut out = one_line
        .chars()
        .take(MAX_LABEL_CHARS.saturating_sub(1))
        .collect::<String>();
    out.push('…');
    out
}

fn truncate_text(text: &str, max_chars: usize) -> String {
    if text.chars().count() <= max_chars {
        return text.to_string();
    }
    let mut out = text
        .chars()
        .take(max_chars.saturating_sub(1))
        .collect::<String>();
    out.push('…');
    out
}

fn prefers_chinese(text: &str) -> bool {
    text.chars()
        .filter(|character| ('\u{4e00}'..='\u{9fff}').contains(character))
        .take(2)
        .count()
        >= 2
}

fn normalize(text: &str) -> String {
    text.split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .to_lowercase()
}

/// Drop candidates already shown for this session.
///
/// Model mode does not go through [`suggest`], so the host applies the same
/// recent filter to both engines before publishing.
pub fn filter_recent(suggestions: &mut Vec<Suggestion>, recent: &[String]) {
    dedupe(suggestions, recent);
}

fn dedupe(suggestions: &mut Vec<Suggestion>, recent: &[String]) {
    let recent: HashSet<String> = recent.iter().map(|text| normalize(text)).collect();
    let mut seen = HashSet::new();
    suggestions.retain(|suggestion| {
        let key = normalize(&suggestion.text);
        !key.is_empty() && !recent.contains(&key) && seen.insert(key)
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use tact_agent_api::AgentRole;

    fn user(text: &str) -> AgentMessage {
        AgentMessage::text(AgentRole::User, MessageOrigin::User, text)
    }

    fn assistant(text: &str) -> AgentMessage {
        AgentMessage::text(AgentRole::Assistant, MessageOrigin::Assistant, text)
    }

    fn tool_use(id: &str, name: &str, input: Value) -> AgentMessage {
        AgentMessage::new(
            AgentRole::Assistant,
            MessageOrigin::Assistant,
            vec![AgentContentBlock::ToolUse {
                id: id.into(),
                name: name.into(),
                input,
            }],
        )
    }

    fn tool_result(id: &str, status: ToolResultStatus) -> AgentMessage {
        AgentMessage::new(
            AgentRole::User,
            MessageOrigin::ToolResult,
            vec![AgentContentBlock::ToolResult {
                tool_use_id: id.into(),
                content: String::new(),
                status,
            }],
        )
    }

    fn edit_turn(user_text: &str) -> Vec<AgentMessage> {
        vec![
            user(user_text),
            tool_use("e1", "edit_file", serde_json::json!({"path": "src/lib.rs"})),
            tool_result("e1", ToolResultStatus::Success),
            assistant("Done."),
        ]
    }

    #[test]
    fn an_edit_offers_review_and_tests() {
        let digest = TurnDigest::from_transcript(&edit_turn("change the parser"), &[]);
        let suggestions = suggest(&digest);
        assert_eq!(
            suggestions
                .iter()
                .map(|suggestion| suggestion.kind)
                .collect::<Vec<_>>(),
            vec![SuggestionKind::RunTests, SuggestionKind::ReviewDiff]
        );
    }

    #[test]
    fn a_passing_test_run_does_not_repeat_run_tests() {
        let mut transcript = edit_turn("change the parser");
        transcript.insert(
            3,
            tool_use("t1", "bash", serde_json::json!({"command": "cargo test"})),
        );
        transcript.insert(4, tool_result("t1", ToolResultStatus::Success));
        let digest = TurnDigest::from_transcript(&transcript, &[]);
        assert_eq!(
            suggest(&digest)
                .iter()
                .map(|suggestion| suggestion.kind)
                .collect::<Vec<_>>(),
            vec![SuggestionKind::ReviewDiff]
        );
    }

    #[test]
    fn a_failed_test_is_fixed_first() {
        let transcript = vec![
            user("fix the test"),
            tool_use(
                "t1",
                "bash",
                serde_json::json!({"command": "cargo test -p tact"}),
            ),
            tool_result("t1", ToolResultStatus::Failed),
            assistant("The test still fails."),
        ];
        let digest = TurnDigest::from_transcript(&transcript, &[]);
        let suggestions = suggest(&digest);
        assert_eq!(suggestions.len(), 1);
        assert_eq!(suggestions[0].kind, SuggestionKind::FixFailure);
        assert!(
            suggestions[0].text.contains("cargo test -p tact"),
            "{}",
            suggestions[0].text
        );
    }

    #[test]
    fn a_question_turn_offers_nothing() {
        let transcript = vec![
            user("what does this function do?"),
            tool_use("r1", "read_file", serde_json::json!({"path": "src/lib.rs"})),
            tool_result("r1", ToolResultStatus::Success),
            assistant("It parses the input."),
        ];
        let digest = TurnDigest::from_transcript(&transcript, &[]);
        assert!(suggest(&digest).is_empty());
    }

    #[test]
    fn chinese_prompt_gets_chinese_suggestions() {
        let digest = TurnDigest::from_transcript(&edit_turn("请修改解析器"), &[]);
        let texts = suggest(&digest)
            .into_iter()
            .map(|suggestion| suggestion.text)
            .collect::<Vec<_>>();
        assert_eq!(texts, vec!["运行相关测试", "查看这次改动的 diff"]);
    }

    #[test]
    fn previous_turn_tools_do_not_leak_into_the_next() {
        let transcript = vec![
            user("edit it"),
            tool_use("e1", "edit_file", serde_json::json!({"path": "src/lib.rs"})),
            tool_result("e1", ToolResultStatus::Success),
            assistant("Edited."),
            user("thanks, what changed?"),
            assistant("The parser now accepts commas."),
        ];
        let digest = TurnDigest::from_transcript(&transcript, &[]);
        assert!(digest.tools.is_empty(), "{:?}", digest.tools);
        assert!(suggest(&digest).is_empty());
    }

    #[test]
    fn recent_suggestions_are_not_repeated() {
        let digest = TurnDigest::from_transcript(
            &edit_turn("change the parser"),
            &["Review the diff".to_string()],
        );
        assert_eq!(
            suggest(&digest)
                .iter()
                .map(|suggestion| suggestion.kind)
                .collect::<Vec<_>>(),
            vec![SuggestionKind::RunTests]
        );
    }

    fn question_digest() -> TurnDigest {
        TurnDigest::from_transcript(
            &[
                user("what should happen next?"),
                assistant("The edit is done."),
            ],
            &[],
        )
    }

    #[test]
    fn a_pending_plan_is_the_next_prompt() {
        let mut digest = question_digest();
        digest.plan_next = Some("wire the composer".into());
        let suggestions = suggest(&digest);
        assert_eq!(suggestions.len(), 1);
        assert_eq!(suggestions[0].kind, SuggestionKind::ContinuePlan);
        assert_eq!(suggestions[0].text, "Continue with “wire the composer”");
    }

    #[test]
    fn an_active_goal_criterion_is_the_next_prompt() {
        let mut digest = question_digest();
        digest.goal_next = Some("the suite passes".into());
        let suggestions = suggest(&digest);
        assert_eq!(suggestions.len(), 1);
        assert_eq!(suggestions[0].kind, SuggestionKind::VerifyGoal);
        assert_eq!(suggestions[0].text, "Verify “the suite passes”");
    }

    #[test]
    fn an_edit_outranks_the_plan() {
        let mut digest = TurnDigest::from_transcript(&edit_turn("change the parser"), &[]);
        digest.plan_next = Some("wire the composer".into());
        assert!(
            suggest(&digest)
                .iter()
                .all(|suggestion| suggestion.kind != SuggestionKind::ContinuePlan)
        );
    }

    #[test]
    fn a_chinese_plan_is_localized() {
        let mut digest =
            TurnDigest::from_transcript(&[user("下一步做什么"), assistant("已完成。")], &[]);
        digest.plan_next = Some("接通输入框".into());
        assert_eq!(suggest(&digest)[0].text, "继续“接通输入框”");
    }

    #[test]
    fn long_commands_are_truncated_in_the_chip() {
        let transcript = vec![
            user("run it"),
            tool_use(
                "t1",
                "bash",
                serde_json::json!({"command": "cargo test --workspace --all-features -- --nocapture and-a-very-long-suffix"}),
            ),
            tool_result("t1", ToolResultStatus::Failed),
        ];
        let digest = TurnDigest::from_transcript(&transcript, &[]);
        let text = &suggest(&digest)[0].text;
        assert!(text.chars().count() <= MAX_LABEL_CHARS + 40, "{text}");
    }

    #[test]
    fn model_brief_omits_tool_input_content() {
        let transcript = vec![
            user("write a file"),
            tool_use(
                "w1",
                "write_file",
                serde_json::json!({"path": "note.txt", "content": "SECRET BODY"}),
            ),
            tool_result("w1", ToolResultStatus::Success),
            assistant("done"),
        ];
        let digest = TurnDigest::from_transcript(&transcript, &[]);
        let brief = model_brief(&digest);
        assert!(brief.contains("note.txt"), "{brief}");
        assert!(
            !brief.contains("SECRET BODY"),
            "tool input content must not reach the suggester: {brief}"
        );
    }

    #[test]
    fn model_suggestions_parse_a_fenced_array() {
        let suggestions =
            parse_model_suggestions("```json\n[\"Review the diff\", \"Run the tests\"]\n```")
                .expect("a JSON array is parseable");
        assert_eq!(suggestions.len(), 2);
        assert_eq!(suggestions[0].kind, SuggestionKind::Custom);
        assert_eq!(suggestions[0].text, "Review the diff");
    }

    #[test]
    fn model_suggestions_drop_blank_and_unsafe_items() {
        let suggestions = parse_model_suggestions(
            r#"["Review the diff", "   ", "Run rm -rf /", "Deploy the fix", "  "]"#,
        )
        .expect("a JSON array is parseable");
        assert_eq!(
            suggestions
                .iter()
                .map(|suggestion| suggestion.text.as_str())
                .collect::<Vec<_>>(),
            vec!["Review the diff", "Deploy the fix"]
        );
    }

    #[test]
    fn model_suggestions_reject_an_unparseable_reply() {
        assert!(parse_model_suggestions("I would review the diff").is_none());
        assert!(parse_model_suggestions("[not json]").is_none());
    }

    #[test]
    fn model_suggestions_accept_an_empty_array() {
        assert_eq!(parse_model_suggestions("[]"), Some(Vec::new()));
    }
}
