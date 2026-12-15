//! Running a case through `tact-ui headless`, as a separate process.
//!
//! This is the black-box path. It works against a release binary, a container,
//! or a machine that only has `tact-ui` installed, and it is the same shape the
//! scheduled-review workflow already uses.
//!
//! What it can see: the final answer on stdout, one line per event on stderr,
//! and the exit status. From that log it reads the turn count and infers a few
//! stop reasons: `EmptyTurn`, `BlockedByHook`, `MaxTurns`, and `Completed` for
//! a clean exit with an answer. Other typed stops are reported as unknown
//! rather than guessed; cache-hit and reasoning tokens never cross the process
//! boundary. Unknown fields stay `None`, so a suite mixing both runners cannot
//! average a guess into its numbers.

use std::path::PathBuf;
use std::time::{Duration, Instant};

use tokio::process::Command;

use crate::case::EvalCase;
use crate::options::RunOptions;
use crate::runner::{
    RunArtifact, RunFailure, RunOutcome, Runner, StopView, TokenTotals, ToolRecord, ToolStatus,
};

/// Where the CLI binary comes from when the caller does not name one.
///
/// `TACT_EVAL_BINARY` exists so a release binary or a container image can be
/// pointed at without a flag, which is how CI runs this.
pub fn default_cli_binary() -> PathBuf {
    std::env::var_os("TACT_EVAL_BINARY")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("tact-ui"))
}

/// Runs cases by spawning `tact-ui headless`.
#[derive(Debug, Clone)]
pub struct CliRunner {
    binary: PathBuf,
    options: RunOptions,
}

impl CliRunner {
    /// The binary is resolved to an absolute path here, because every attempt
    /// spawns it from the case's own working directory: a relative
    /// `./target/debug/tact-ui` would resolve there instead of here, and fail
    /// with a bare "No such file or directory".
    pub fn new(binary: impl Into<PathBuf>) -> Self {
        let binary = binary.into();
        let binary = std::fs::canonicalize(&binary).unwrap_or(binary);
        Self {
            binary,
            options: RunOptions::default(),
        }
    }

    pub fn with_options(mut self, mut options: RunOptions) -> Self {
        // Every attempt spawns the binary from the case's own directory, so a
        // relative `--config` would resolve there and fail on every case. The
        // binary is canonicalized in `new` for the same reason.
        if let Some(config) = options.config.take() {
            options.config = Some(std::fs::canonicalize(&config).unwrap_or(config));
        }
        self.options = options;
        self
    }
}

#[async_trait::async_trait]
impl Runner for CliRunner {
    fn kind(&self) -> crate::runner::RunnerKind {
        crate::runner::RunnerKind::Cli
    }

    fn identity(&self) -> crate::runner::RunIdentity {
        // The child applies the same precedence this process can resolve
        // read-only, so a `--config`-only run names the model it really used
        // instead of leaving both fields absent — which made every such report
        // `incomparable` to every other, including a rerun of itself.
        //
        // Falling back to the flags when resolution fails keeps a broken config
        // file from turning an identity into an error at report time: the child
        // will fail on it anyway, and the run's own failure records that.
        let resolved = tact::config::resolve_without_installing(&self.options.to_cli_args()).ok();
        crate::runner::RunIdentity {
            model: resolved
                .as_ref()
                .map(|settings| settings.agent.model.clone())
                .or_else(|| self.options.model.clone()),
            base_url: resolved
                .as_ref()
                .map(|settings| settings.llm.base_url.clone())
                .or_else(|| self.options.base_url.clone()),
            permission_mode: self.options.permission_mode,
        }
    }

    async fn run(&self, case: &EvalCase, attempt: u32) -> RunOutcome {
        let start = Instant::now();
        let mut artifact = RunArtifact {
            case_id: case.id.clone(),
            attempt,
            session_id: None,
            answer: String::new(),
            tools: Vec::new(),
            tokens: Default::default(),
            duration_ms: 0,
            stop: None,
            failure: None,
            turns: None,
        };

        // The work dir is kept even when the attempt fails, so the caller can
        // grade whatever half-finished state the run left behind.
        let work_dir = match crate::suite::prepare_work_dir(case) {
            Ok(dir) => dir,
            Err(error) => {
                artifact.failure = Some(RunFailure::harness(error.to_string()));
                return RunOutcome {
                    artifact,
                    work_dir: std::env::temp_dir().join("tact-eval").join("unprepared"),
                };
            }
        };

        // One budget for the whole case, not one per turn. A three-turn case
        // with `timeout_secs = 120` means two minutes of work, not six; giving
        // each turn its own budget would make a conversation's cost grow with
        // its length in a way the case file does not say.
        // `checked_add` and not `+`: a library caller can build an `EvalCase`
        // whose `timeout_secs` overflows this platform's `Instant`, and
        // `validate_shape` is not on that path. Overflowing here would panic
        // the whole suite over one malformed case; clamping to "no deadline
        // soon" lets that case fail on its own terms instead.
        let now = Instant::now();
        let budget = Duration::from_secs(case.timeout_secs.min(crate::case::MAX_TIMEOUT_SECS));
        let deadline = now.checked_add(budget).unwrap_or(now);
        let mut sessions: Option<String> = None;

        for (index, prompt) in case.turns().into_iter().enumerate() {
            let Some(remaining) = deadline.checked_duration_since(Instant::now()) else {
                artifact.failure = Some(RunFailure::Timeout {
                    limit_secs: case.timeout_secs,
                });
                break;
            };

            let mut command = Command::new(&self.binary);
            command
                .args(self.options.to_flags())
                .arg("--notifications=false");
            // Every turn after the first resumes the session the previous one
            // wrote, which is what makes a multi-turn case a conversation
            // rather than N unrelated runs sharing a directory.
            if let Some(session) = &sessions {
                command
                    .arg("resume")
                    .arg(session)
                    .arg("--headless")
                    .arg(prompt);
            } else {
                command.arg("headless").arg(prompt);
            }
            command.current_dir(&work_dir);

            let outcome = match crate::process::run_child(command, remaining).await {
                Ok(outcome) => outcome,
                Err(error) => {
                    artifact.failure = Some(RunFailure::startup(error.to_string()));
                    break;
                }
            };

            let stderr_lines: Vec<String> = outcome.stderr.lines().map(str::to_string).collect();
            // The first turn names the session; later turns print the id they
            // resumed, so any of them can supply it.
            sessions = parse_session_id(&stderr_lines).or(sessions);
            artifact.tools.extend(parse_tools(&stderr_lines));
            merge_tokens(&mut artifact.tokens, parse_tokens(&stderr_lines));
            // The turn counter restarts inside each process, so the case's turn
            // count is the sum, not the last turn's number.
            artifact.turns = match (artifact.turns, parse_turns(&stderr_lines)) {
                (Some(total), Some(one)) => Some(total + one),
                (None, one) => one,
                (total, None) => total,
            };
            artifact.answer = outcome.stdout.trim_end().to_string();

            if outcome.timed_out() {
                artifact.failure = Some(RunFailure::Timeout {
                    limit_secs: case.timeout_secs,
                });
                break;
            }

            let stop = parse_stop(&stderr_lines, outcome.end);
            // A later turn's verdict replaces an earlier one: the case is
            // judged on where it ended up.
            artifact.stop = stop;

            if !outcome.succeeded() {
                artifact.failure = Some(RunFailure::harness(format!(
                    "tact-ui ended {:?} on turn {}: {}",
                    outcome.end,
                    index + 1,
                    tail(&outcome.stderr)
                )));
                break;
            }

            // A turn that produced no answer ends the conversation. Running the
            // next prompt into a session whose last turn was empty would grade
            // the wrong failure.
            if stop == Some(StopView::EmptyTurn) {
                break;
            }
        }

        artifact.session_id = sessions;
        artifact.duration_ms = crate::runner::elapsed_ms(start);

        RunOutcome { artifact, work_dir }
    }
}

/// Add one turn's usage to the case's running totals.
///
/// `parse_tokens` returns `None` for a count the log did not carry, and a later
/// turn that does carry it must not turn the earlier unknown into a zero:
/// presence is sticky, absence never is.
fn merge_tokens(total: &mut TokenTotals, one: TokenTotals) {
    total.prompt += one.prompt;
    total.completion += one.completion;
    total.cache_hit = match (total.cache_hit, one.cache_hit) {
        (Some(sum), Some(turn)) => Some(sum + turn),
        (sum, turn) => sum.or(turn),
    };
    total.reasoning = match (total.reasoning, one.reasoning) {
        (Some(sum), Some(turn)) => Some(sum + turn),
        (sum, turn) => sum.or(turn),
    };
}

/// `[session id: <id>]`, printed by headless on stderr at teardown.
fn parse_session_id(lines: &[String]) -> Option<String> {
    lines.iter().find_map(|line| {
        line.strip_prefix("[session id: ")
            .and_then(|rest| rest.strip_suffix(']'))
            .map(str::to_string)
    })
}

/// Tool lines from the headless log.
///
/// Two different events share the `tool failed` prefix: a finished step
/// (`[tool failed] {tool} {message} (Nms)`) and a provider-activity failure
/// (`[tool failed] {error}`), which names no tool at all. Treating the second
/// as the first is how an error message becomes a tool name.
///
/// So a name is recorded only when the line proves it: an `ok` or `cancelled`
/// status can only come from a finished step, and a `failed` line with a
/// duration suffix is a finished step too. A bare `[tool failed] …` stays
/// unattributed, with the text kept as the message.
fn parse_tools(lines: &[String]) -> Vec<ToolRecord> {
    lines
        .iter()
        .filter_map(|line| {
            let rest = line.strip_prefix("[tool ")?;
            let (status, rest) = rest.split_once("] ")?;
            let status = match status {
                "ok" => ToolStatus::Succeeded,
                "failed" => ToolStatus::Failed,
                "cancelled" => ToolStatus::Cancelled,
                _ => return None,
            };

            let (text, duration_ms) = split_duration(rest);

            // An `ok` or `cancelled` line always came from a finished step, and
            // so did any line carrying a duration. A failed line with neither
            // could be a finished step without a duration or a bare failure, so
            // it stays unattributed rather than guessing at a name.
            let attributed = matches!(status, ToolStatus::Succeeded | ToolStatus::Cancelled)
                || duration_ms.is_some();
            if !attributed {
                return Some(ToolRecord {
                    name: None,
                    args: None,
                    status,
                    duration_ms: None,
                    message: Some(text.to_string()),
                });
            }

            let (name, message) = match text.split_once(' ') {
                Some((name, message)) => (name, message),
                None => (text, ""),
            };
            Some(ToolRecord {
                name: Some(name.to_string()),
                // The finished-step line carries the step message, not the
                // argument summary; the log does not print the latter.
                args: None,
                status,
                duration_ms,
                message: Some(message.to_string()),
            })
        })
        .collect()
}

/// Split a trailing ` (Nms)` off a line, if present.
fn split_duration(text: &str) -> (&str, Option<u64>) {
    match text.rsplit_once(" (") {
        Some((head, tail)) => match tail.strip_suffix("ms)") {
            Some(millis) => match millis.parse::<u64>() {
                Ok(millis) => (head, Some(millis)),
                Err(_) => (text, None),
            },
            None => (text, None),
        },
        None => (text, None),
    }
}

/// `[tokens] prompt=.. completion=.. total=..`, emitted once per model call.
///
/// The lines accumulate: a run with three calls prints three, and overwriting
/// would report only the last call's cost. Cache and reasoning counts are not on
/// this line, so they stay `None` rather than being guessed as zero.
fn parse_tokens(lines: &[String]) -> TokenTotals {
    let mut totals = TokenTotals::default();
    for line in lines {
        let Some(rest) = line.strip_prefix("[tokens] ") else {
            continue;
        };
        for field in rest.split_whitespace() {
            let Some((key, value)) = field.split_once('=') else {
                continue;
            };
            let Ok(value) = value.parse::<u64>() else {
                continue;
            };
            match key {
                "prompt" => totals.prompt += value,
                "completion" => totals.completion += value,
                _ => {}
            }
        }
    }
    totals
}

/// `[turn] n/max`: the last line carries the run's turn count.
fn parse_turns(lines: &[String]) -> Option<u32> {
    lines.iter().rev().find_map(|line| {
        let rest = line.strip_prefix("[turn] ")?;
        rest.split('/').next()?.trim().parse().ok()
    })
}

/// The closest the CLI path can get to a stop reason, in precedence order.
///
/// Headless prints two different empty-run warnings, one per branch of its
/// final-message match, and both mean the model produced nothing to read. A
/// turn counter that reached its own cap means the loop stopped on the cap
/// rather than on the model.
///
/// A clean exit with an answer is all the success case left: it cannot separate
/// `Completed` from other self-terminated runs, so it reports `Completed` only
/// then and unknown otherwise.
fn parse_stop(lines: &[String], end: crate::process::ChildEnd) -> Option<StopView> {
    // Anchored on the log's own prefixes. An unanchored `contains` would match
    // a tool echoing the sentence, turning a real answer into `EmptyTurn`.
    let empty = lines.iter().any(|line| {
        line.starts_with("[warn] the final message carried no text")
            || line.starts_with("[warn] the run produced no final message")
    });
    if empty {
        return Some(StopView::EmptyTurn);
    }
    // A blocked hook is printed by `agent_loop` on its own fixed line, so it is
    // distinguishable from a run that simply ended.
    if lines
        .iter()
        .any(|line| line.starts_with("[info] [hook stopped the turn]"))
    {
        return Some(StopView::BlockedByHook);
    }
    if turn_cap_reached(lines) {
        return Some(StopView::MaxTurns);
    }
    matches!(end, crate::process::ChildEnd::Exited(status) if status.success())
        .then_some(StopView::Completed)
}

/// `[turn] n/max` where `n == max`.
fn turn_cap_reached(lines: &[String]) -> bool {
    lines.iter().rev().find_map(|line| {
        let rest = line.strip_prefix("[turn] ")?;
        let (taken, max) = rest.split_once('/')?;
        Some(taken.trim().parse::<u32>().ok()? == max.trim().parse::<u32>().ok()?)
    }) == Some(true)
}

fn tail(text: &str) -> String {
    let lines: Vec<&str> = text.trim().lines().rev().take(6).collect();
    lines.into_iter().rev().collect::<Vec<_>>().join(" | ")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::process::ChildEnd;

    fn lines(raw: &str) -> Vec<String> {
        raw.lines().map(str::to_string).collect()
    }

    #[test]
    fn a_session_id_line_is_read_whole() {
        let raw = lines("[session: s-1]\n[tool] bash ls\n[session id: abc-123]");
        assert_eq!(parse_session_id(&raw).as_deref(), Some("abc-123"));
    }

    #[test]
    fn tool_lines_carry_name_status_and_duration() {
        let raw = lines(
            "[tool ok] bash ls (12ms)\n\
             [tool failed] edit_file nope (3ms)\n\
             [tool cancelled] bash sleep (0ms)",
        );
        let tools = parse_tools(&raw);
        assert_eq!(tools.len(), 3);
        assert_eq!(tools[0].name.as_deref(), Some("bash"));
        assert_eq!(tools[0].message.as_deref(), Some("ls"));
        assert_eq!(tools[0].status, ToolStatus::Succeeded);
        assert_eq!(tools[0].duration_ms, Some(12));
        assert_eq!(tools[1].status, ToolStatus::Failed);
        assert_eq!(tools[1].name.as_deref(), Some("edit_file"));
        assert_eq!(tools[2].status, ToolStatus::Cancelled);
        assert_eq!(
            tools[0].args, None,
            "the log does not print an argument summary for a finished step"
        );
    }

    #[test]
    fn a_bare_failure_line_does_not_invent_a_tool_name() {
        // A provider-activity failure prints `[tool failed] {error}` with no
        // tool and no duration. Reading the error as a tool name would report a
        // tool called "too many requests".
        let tools = parse_tools(&lines("[tool failed] too many requests"));
        assert_eq!(tools.len(), 1);
        assert_eq!(tools[0].name, None, "no tool was named");
        assert_eq!(tools[0].status, ToolStatus::Failed);
        assert_eq!(tools[0].message.as_deref(), Some("too many requests"));
    }

    #[test]
    fn a_failure_with_a_duration_is_a_finished_step() {
        // The duration suffix is what distinguishes a finished step from a bare
        // failure, so this one does carry a name.
        let tools = parse_tools(&lines("[tool failed] bash exit 1 (1500ms)"));
        assert_eq!(tools[0].name.as_deref(), Some("bash"));
        assert_eq!(tools[0].message.as_deref(), Some("exit 1"));
        assert_eq!(tools[0].duration_ms, Some(1500));
    }

    #[test]
    fn the_last_turn_line_is_the_turn_count() {
        let raw = lines("[turn] 1/500\n[turn] 2/500");
        assert_eq!(parse_turns(&raw), Some(2));
    }

    #[test]
    fn token_totals_are_read_from_the_single_usage_line() {
        let totals = parse_tokens(&lines("[tokens] prompt=10 completion=4 total=14"));
        assert_eq!(totals.prompt, 10);
        assert_eq!(totals.completion, 4);
        assert_eq!(
            totals.cache_hit, None,
            "cache hits are not on this line, so they are unknown rather than zero"
        );
    }

    #[test]
    fn one_usage_line_per_model_call_accumulates() {
        // A multi-turn run prints one line per call; the last one is not the
        // run's total.
        let totals = parse_tokens(&lines(
            "[tokens] prompt=10 completion=4 total=14\n\
             [tokens] prompt=20 completion=6 total=26",
        ));
        assert_eq!(totals.prompt, 30);
        assert_eq!(totals.completion, 10);
    }

    #[test]
    fn an_empty_answer_warning_is_an_empty_turn() {
        for warning in [
            "[warn] the final message carried no text; stdout is empty",
            "[warn] the run produced no final message; stdout is empty",
        ] {
            assert_eq!(
                parse_stop(&lines(warning), ChildEnd::TimedOut),
                Some(StopView::EmptyTurn),
                "{warning}"
            );
        }
    }

    #[test]
    fn a_hook_blocked_run_is_not_completed() {
        // `agent_loop` prints this exact line and exits 0, so without the
        // anchor it would read as a clean finish.
        let raw = lines("[info] [hook stopped the turn] policy denied the prompt");
        assert_eq!(
            parse_stop(&raw, ChildEnd::TimedOut),
            Some(StopView::BlockedByHook)
        );
    }

    #[test]
    fn a_tool_echoing_the_warning_sentence_does_not_fake_an_empty_run() {
        // The warning must be the log's own line, not a payload.
        let raw = lines("[out t1] the final message carried no text; stdout is empty");
        assert_eq!(parse_stop(&raw, ChildEnd::TimedOut), None);
    }

    #[test]
    fn a_turn_count_that_hit_its_cap_is_max_turns() {
        assert_eq!(
            parse_stop(&lines("[turn] 32/32"), ChildEnd::TimedOut),
            Some(StopView::MaxTurns)
        );
        assert_eq!(parse_stop(&lines("[turn] 5/32"), ChildEnd::TimedOut), None);
    }

    #[test]
    fn a_missing_exit_status_concludes_nothing() {
        assert_eq!(parse_stop(&[], ChildEnd::TimedOut), None);
    }

    #[test]
    fn a_config_only_run_records_the_model_and_endpoint_it_resolved() {
        // Without this, every `--config`-driven run recorded `model: null`, and
        // two runs of the same suite under the same config compared as
        // `incomparable` — including a rerun of a baseline against itself.
        let dir = tempfile::tempdir().unwrap();
        let config = dir.path().join("tact.toml");
        std::fs::write(
            &config,
            r#"
[llm]
provider = "openai"

[llm.providers.openai]
api_key = "sk-test"
base_url = "http://127.0.0.1:9999/v1"
protocol = "chat_completions"
model = "eval-model"
"#,
        )
        .unwrap();

        let runner = CliRunner::new("tact-ui").with_options(crate::RunOptions {
            config: Some(config),
            ..Default::default()
        });
        let identity = runner.identity();

        assert_eq!(identity.model.as_deref(), Some("eval-model"));
        assert_eq!(
            identity.base_url.as_deref(),
            Some("http://127.0.0.1:9999/v1")
        );
    }

    #[test]
    fn an_unreadable_config_does_not_invent_an_identity() {
        // The child will fail on the same file; the report must stay honest
        // rather than claim a model it never resolved.
        let runner = CliRunner::new("tact-ui").with_options(crate::RunOptions {
            config: Some(std::path::PathBuf::from("/nonexistent/tact.toml")),
            ..Default::default()
        });

        let identity = runner.identity();

        assert_eq!(identity.model, None);
        assert_eq!(identity.base_url, None);
    }
}
