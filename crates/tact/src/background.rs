//! Background (asynchronous) task execution.
//!
//! Background tasks run shell commands asynchronously via `tokio::spawn`.
//! Results are persisted to `<workdir>/.tact/tact.db` (the
//! `background_tasks` table) and can be polled at any time.
//!
//! - [`BackgroundManager`] owns the in-memory id source and the SQLite
//!   store.
//! - [`SharedBackgroundManager`] is the thread-safe wrapper used by tool
//!   implementations.
//! - [`BackgroundTaskRecord`] captures the command, status, start/finish
//!   timestamps, combined stdout+stderr output, and the full-output log
//!   file path.
//! - [`BackgroundManager::wait`] blocks until a task (or every task of a
//!   session) reaches a terminal status, which is what the `wait_background`
//!   tool and `background_run(wait_ms:)` are built on — the model no longer has
//!   to guess a sleep duration and poll.
//!
//! Output is stored hybrid: the DB record keeps the metadata plus the
//! last [`MAX_OUTPUT_CHARS`] chars (bounded, cheap to poll), while the
//! **full** stdout+stderr stream is appended to
//! `<workdir>/.tact/background/<id>.log` as it arrives. The `output_path`
//! field lets the agent (or a human) `tail` / `grep` the full log with the
//! `bash` tool instead of pulling a 50k JSON blob into context.

use std::{
    collections::HashMap,
    path::Path,
    sync::{
        Arc,
        atomic::{AtomicU64, Ordering},
    },
    time::{Duration, Instant},
};

use anyhow::{Context, Result};
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use tact_agent_api::CancelToken;
use tact_protocol::{
    AgentUpdate, BackgroundTaskSnapshot, BackgroundTaskStatusSnapshot, ToolOutputChunk,
    ToolOutputStream, UpdateSink,
};
use tokio::{
    io::AsyncWriteExt,
    process::{Child, Command},
    sync::mpsc,
    time::{MissedTickBehavior, interval},
};

use crate::{
    pipe_stream::{
        PIPE_CHANNEL_CAPACITY, PROGRESS_INTERVAL, PendingProgress, PipeEvent, Utf8Decoder,
        read_pipe, stream_index,
    },
    store::background_store::{BackgroundStore, SqliteBackgroundStore},
};

const MAX_OUTPUT_CHARS: usize = 50_000;

/// How much of a task's captured output is inlined when the model reads a
/// result (`check_background <id>`, `wait_background`, `background_run(wait_ms)`).
///
/// The record itself keeps the **last** [`MAX_OUTPUT_CHARS`] of the stream, and
/// the **full** stream is in the task's log file — both far too much to put in
/// context per poll, so every model-facing read reports the end of the record
/// plus the log path. Once output exceeded the cap, that path is the only place
/// the earlier part survives.
pub(crate) const OUTPUT_TAIL_CHARS: usize = 4_000;

/// The tail of a task's captured output, bounded for the model's context.
pub(crate) fn output_tail(output: &str) -> String {
    let trimmed = output.trim_end();
    if trimmed.is_empty() {
        return "(no output)".to_string();
    }
    let chars: Vec<char> = trimmed.chars().collect();
    if chars.len() <= OUTPUT_TAIL_CHARS {
        return trimmed.to_string();
    }
    let tail: String = chars[chars.len() - OUTPUT_TAIL_CHARS..].iter().collect();
    format!("… (truncated to the last {OUTPUT_TAIL_CHARS} chars)\n{tail}")
}

/// Poll interval for [`BackgroundManager::wait`].
///
/// Completion is written by the detached process task, so there is nothing to
/// subscribe to — the wait is a read loop over the store. 150 ms keeps the added
/// latency imperceptible while costing a few small SQLite reads per second.
const WAIT_POLL_INTERVAL: Duration = Duration::from_millis(150);

/// Whether a record belongs to `session_id`.
///
/// An absent or empty id matches every record: a context without a session has
/// nothing to filter by (unit tests, and the moment before `ensure_session`),
/// which keeps the unfiltered behaviour available without making it the default
/// for a real session.
pub(crate) fn record_in_session(record: &BackgroundTaskRecord, session_id: Option<&str>) -> bool {
    match session_id {
        Some(id) if !id.is_empty() => record.session_id == id,
        _ => true,
    }
}

/// Why [`BackgroundManager::wait`] returned.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WaitOutcome {
    /// The task (or every task of the session) reached a terminal status.
    Finished,
    /// The deadline elapsed while at least one task was still running.
    TimedOut,
    /// The caller's cancel flag was set.
    Cancelled,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BackgroundTaskStatus {
    Running,
    Completed,
    Error,
}

impl From<BackgroundTaskStatus> for &'static str {
    fn from(status: BackgroundTaskStatus) -> Self {
        match status {
            BackgroundTaskStatus::Running => "running",
            BackgroundTaskStatus::Completed => "completed",
            BackgroundTaskStatus::Error => "error",
        }
    }
}

impl std::str::FromStr for BackgroundTaskStatus {
    type Err = anyhow::Error;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s {
            "running" => Ok(Self::Running),
            "completed" => Ok(Self::Completed),
            "error" => Ok(Self::Error),
            other => anyhow::bail!("invalid background task status in database: {other}"),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BackgroundTaskRecord {
    pub id: String,
    pub status: BackgroundTaskStatus,
    pub command: String,
    #[serde(default)]
    pub session_id: String,
    pub started_at: DateTime<Utc>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub finished_at: Option<DateTime<Utc>>,
    #[serde(default)]
    pub output: String,
    /// Full-output log file (`<workdir>/.tact/background/<id>.log`).
    /// `None` only if the log file could not be created.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub output_path: Option<String>,
}

pub struct BackgroundManager {
    records: Arc<dyn BackgroundStore>,
    next_id: AtomicU64,
    updates: Arc<std::sync::Mutex<Option<UpdateSink>>>,
    cancel_tokens: Arc<std::sync::Mutex<HashMap<String, CancelToken>>>,
}

impl std::fmt::Debug for BackgroundManager {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("BackgroundManager")
            .field("next_id", &self.next_id)
            .field("has_update_sink", &self.has_update_sink())
            .finish_non_exhaustive()
    }
}

#[derive(Clone, Debug)]
pub struct SharedBackgroundManager {
    inner: Arc<BackgroundManager>,
}

impl BackgroundManager {
    /// Creates a manager backed by the given SQLite database file.
    ///
    /// Repairs orphans on startup: any record still marked `running`
    /// belongs to a process that no longer exists, so it is rewritten as an
    /// error (`"Process interrupted (agent restarted)"`).
    pub async fn new(db_path: &Path) -> Result<Self> {
        let records: Arc<dyn BackgroundStore> =
            Arc::new(SqliteBackgroundStore::new(db_path).await?);
        for mut record in records.list().await? {
            if record.status == BackgroundTaskStatus::Running {
                record.status = BackgroundTaskStatus::Error;
                record.finished_at = Some(Utc::now());
                record.output = "Process interrupted (agent restarted)".to_string();
                records.upsert(&record).await?;
            }
        }

        Ok(Self {
            records,
            next_id: AtomicU64::new(Utc::now().timestamp_millis().max(0) as u64),
            updates: Arc::new(std::sync::Mutex::new(None)),
            cancel_tokens: Arc::new(std::sync::Mutex::new(HashMap::new())),
        })
    }

    /// Like [`Self::run`], but returns the new task id instead of the
    /// user-facing "started" line — for callers that keep working with the task
    /// (e.g. `background_run` with `wait_ms`).
    ///
    /// `cancel` is the session's cancellation flag: while a task runs, setting
    /// it terminates that task's whole process group. It is the *only* way a
    /// running task ends early — there is deliberately no command timeout, so a
    /// build or test suite may take as long as it needs.
    ///
    /// # Errors
    ///
    /// Fails when the command is rejected by validation or the record cannot be
    /// persisted.
    pub async fn start(
        &self,
        command: String,
        work_dir: &Path,
        session_id: String,
        progress: Option<BackgroundProgressSink>,
        cancel: CancelToken,
    ) -> Result<String> {
        crate::shell::validate_shell_command(&command)?;

        let id = format!("{:08x}", self.next_id.fetch_add(1, Ordering::Relaxed));
        let log_path = work_dir
            .join(".tact")
            .join("background")
            .join(format!("{id}.log"));
        let record = BackgroundTaskRecord {
            id: id.clone(),
            status: BackgroundTaskStatus::Running,
            command: command.clone(),
            session_id,
            started_at: Utc::now(),
            finished_at: None,
            output: String::new(),
            output_path: Some(log_path.to_string_lossy().into_owned()),
        };
        self.save_record(record.clone()).await?;
        let task_cancel = cancel.child_token();
        self.cancel_tokens
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .insert(id.clone(), task_cancel.clone());
        self.emit_snapshot(Some(&record.session_id)).await;

        let manager = self.records.clone();
        let updates = self.updates.clone();
        let cancel_tokens = self.cancel_tokens.clone();
        let command_for_task = command.clone();
        let work_dir = work_dir.to_path_buf();
        let task_id = id.clone();
        let task_session = record.session_id.clone();
        tokio::spawn(async move {
            let (status, output) = run_background_process(
                &command_for_task,
                &work_dir,
                &progress,
                Some(&log_path),
                task_cancel,
            )
            .await;
            let mut record = record;
            record.finished_at = Some(Utc::now());
            record.status = status;
            record.output = output;
            let success = record.status == BackgroundTaskStatus::Completed;
            let message = format!(
                "Background task {task_id} {}",
                if success { "completed" } else { "failed" }
            );
            if let Some(progress) = &progress {
                // Release the redactor's held-back tail before finalizing, so
                // the card shows the last line rather than waiting for the
                // finished payload to replace everything.
                progress.flush();
                progress.send_finished(success, &message, &record.output);
            }
            let _ = manager.upsert(&record).await;
            cancel_tokens
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .remove(&task_id);
            emit_snapshot_from(&manager, &updates, Some(&task_session)).await;
        });

        Ok(id)
    }

    /// Starts `command` in the background and returns the "started" line.
    ///
    /// # Errors
    ///
    /// Same as [`Self::start`].
    pub async fn run(
        &self,
        command: String,
        work_dir: &Path,
        session_id: String,
        progress: Option<BackgroundProgressSink>,
        cancel: CancelToken,
    ) -> Result<String> {
        let id = self
            .start(command.clone(), work_dir, session_id, progress, cancel)
            .await?;
        Ok(format!("Background task {id} started: {command}"))
    }

    /// Blocks until `task_id` — or every task of `session_id` when it is
    /// `None` — is no longer running, the deadline elapses, or `cancel` is set.
    ///
    /// The condition is checked *before* the first sleep, so an already-finished
    /// task returns immediately. With `task_id: None` an empty `session_id`
    /// waits for every task in the store, which is the behaviour of callers
    /// without a session (e.g. unit tests).
    ///
    /// A `cancel` flag is observed at the next poll (≤
    /// [`WAIT_POLL_INTERVAL`]), so an in-flight wait is interruptible in a way
    /// the `sleep` tool is not.
    ///
    /// # Errors
    ///
    /// Fails when `task_id` is unknown or the store cannot be read.
    pub async fn wait(
        &self,
        task_id: Option<&str>,
        session_id: &str,
        timeout: Duration,
        cancel: &CancelToken,
    ) -> Result<WaitOutcome> {
        if let Some(task_id) = task_id {
            self.records
                .get(task_id)
                .await?
                .with_context(|| format!("Unknown background task {task_id}"))?;
        }

        let deadline = Instant::now() + timeout;
        loop {
            if cancel.is_cancelled() {
                return Ok(WaitOutcome::Cancelled);
            }
            if !self.has_running(task_id, session_id).await? {
                return Ok(WaitOutcome::Finished);
            }

            let now = Instant::now();
            if now >= deadline {
                return Ok(WaitOutcome::TimedOut);
            }
            tokio::time::sleep(WAIT_POLL_INTERVAL.min(deadline - now)).await;
        }
    }

    /// Reads one record by id (`None` when unknown).
    ///
    /// # Errors
    ///
    /// Fails when the store cannot be read.
    pub async fn record(&self, task_id: &str) -> Result<Option<BackgroundTaskRecord>> {
        self.records.get(task_id).await
    }

    /// Lists every known record, oldest first.
    ///
    /// # Errors
    ///
    /// Fails when the store cannot be read.
    pub async fn records(&self) -> Result<Vec<BackgroundTaskRecord>> {
        self.records.list().await
    }

    /// Install the UI sink used for desktop background-task snapshots.
    pub fn set_update_sink(&self, sink: UpdateSink) {
        *self
            .updates
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(sink);
    }

    /// Full replacement snapshot for one session.
    pub async fn snapshot(&self, session_id: Option<&str>) -> Result<Vec<BackgroundTaskSnapshot>> {
        let mut records = self.records.list().await?;
        records.retain(|record| record_in_session(record, session_id));
        records.sort_by_key(|record| record.started_at);
        Ok(records.into_iter().map(task_snapshot).collect())
    }

    /// Cancel one task's token without touching the session token.
    pub fn cancel(&self, task_id: &str) -> bool {
        let token = self
            .cancel_tokens
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .get(task_id)
            .cloned();
        if let Some(token) = token {
            token.cancel();
            true
        } else {
            false
        }
    }

    async fn emit_snapshot(&self, session_id: Option<&str>) {
        emit_snapshot_from(&self.records, &self.updates, session_id).await;
    }

    fn has_update_sink(&self) -> bool {
        self.updates
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .is_some()
    }

    /// Whether a task (or any task of the session) is still running.
    async fn has_running(&self, task_id: Option<&str>, session_id: &str) -> Result<bool> {
        let is_running =
            |record: &BackgroundTaskRecord| record.status == BackgroundTaskStatus::Running;
        Ok(match task_id {
            Some(task_id) => self
                .records
                .get(task_id)
                .await?
                .is_some_and(|record| is_running(&record)),
            None => self
                .records
                .list()
                .await?
                .iter()
                .any(|record| is_running(record) && record_in_session(record, Some(session_id))),
        })
    }

    pub async fn check(&self, task_id: Option<&str>, session_id: Option<&str>) -> Result<String> {
        if let Some(task_id) = task_id {
            let record = self
                .records
                .get(task_id)
                .await?
                .with_context(|| format!("Unknown background task {task_id}"))?;
            // The record keeps the last `MAX_OUTPUT_CHARS` and the full stream is
            // in the log file, so a raw record dump would drop ~12k tokens of
            // build log into context per poll. Report the same bounded tail the
            // wait path uses; `output_path` still points at everything.
            let bounded = BackgroundTaskRecord {
                output: output_tail(&record.output),
                ..record
            };
            return serde_json::to_string_pretty(&bounded).context("failed to serialize task");
        }

        let mut records = self.records.list().await?;
        records.retain(|record| record_in_session(record, session_id));
        if records.is_empty() {
            // Session-scoped, so say whose list this is.
            return Ok(if session_id.is_some_and(|id| !id.is_empty()) {
                "No background tasks in this session.".to_string()
            } else {
                "No background tasks.".to_string()
            });
        }
        records.sort_by_key(|record| record.started_at);
        Ok(records
            .into_iter()
            .map(|record| {
                let mut line = format!("{}: {:?} {}", record.id, record.status, record.command);
                if let Some(path) = &record.output_path {
                    line.push_str(&format!(" (log: {path})"));
                }
                line
            })
            .collect::<Vec<_>>()
            .join("\n"))
    }

    async fn save_record(&self, record: BackgroundTaskRecord) -> Result<()> {
        self.records.upsert(&record).await
    }
}

impl SharedBackgroundManager {
    pub fn new(manager: BackgroundManager) -> Self {
        Self {
            inner: Arc::new(manager),
        }
    }

    pub async fn run(
        &self,
        command: String,
        work_dir: &Path,
        session_id: String,
        progress: Option<BackgroundProgressSink>,
        cancel: CancelToken,
    ) -> Result<String> {
        self.inner
            .run(command, work_dir, session_id, progress, cancel)
            .await
    }

    pub async fn start(
        &self,
        command: String,
        work_dir: &Path,
        session_id: String,
        progress: Option<BackgroundProgressSink>,
        cancel: CancelToken,
    ) -> Result<String> {
        self.inner
            .start(command, work_dir, session_id, progress, cancel)
            .await
    }

    pub async fn check(&self, task_id: Option<&str>, session_id: Option<&str>) -> Result<String> {
        self.inner.check(task_id, session_id).await
    }

    pub async fn wait(
        &self,
        task_id: Option<&str>,
        session_id: &str,
        timeout: Duration,
        cancel: &CancelToken,
    ) -> Result<WaitOutcome> {
        self.inner.wait(task_id, session_id, timeout, cancel).await
    }

    pub async fn record(&self, task_id: &str) -> Result<Option<BackgroundTaskRecord>> {
        self.inner.record(task_id).await
    }

    pub async fn records(&self) -> Result<Vec<BackgroundTaskRecord>> {
        self.inner.records().await
    }

    pub fn set_update_sink(&self, sink: UpdateSink) {
        self.inner.set_update_sink(sink);
    }

    pub async fn snapshot(&self, session_id: Option<&str>) -> Result<Vec<BackgroundTaskSnapshot>> {
        self.inner.snapshot(session_id).await
    }

    pub fn cancel(&self, task_id: &str) -> bool {
        self.inner.cancel(task_id)
    }
}

fn task_snapshot(record: BackgroundTaskRecord) -> BackgroundTaskSnapshot {
    BackgroundTaskSnapshot {
        id: record.id,
        command: record.command,
        status: match record.status {
            BackgroundTaskStatus::Running => BackgroundTaskStatusSnapshot::Running,
            BackgroundTaskStatus::Completed => BackgroundTaskStatusSnapshot::Completed,
            BackgroundTaskStatus::Error => BackgroundTaskStatusSnapshot::Error,
        },
        started_at: record.started_at.timestamp_millis(),
        finished_at: record.finished_at.map(|time| time.timestamp_millis()),
        output_tail: output_tail(&record.output),
        output_path: record.output_path,
    }
}

async fn emit_snapshot_from(
    records: &Arc<dyn BackgroundStore>,
    updates: &Arc<std::sync::Mutex<Option<UpdateSink>>>,
    session_id: Option<&str>,
) {
    let sink = updates
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .clone();
    let Some(sink) = sink else {
        return;
    };
    let Ok(mut records) = records.list().await else {
        return;
    };
    records.retain(|record| record_in_session(record, session_id));
    records.sort_by_key(|record| record.started_at);
    sink.send(AgentUpdate::BackgroundTasksChanged {
        tasks: records.into_iter().map(task_snapshot).collect(),
    });
}

/// Handle for a `background_run` invocation to stream live output into the
/// TUI tool card while the task runs, then finalize it on completion.
#[derive(Clone, Debug)]
pub struct BackgroundProgressSink {
    reporter: crate::tool::ToolProgressReporter,
}

impl BackgroundProgressSink {
    pub fn new(tool_id: impl Into<String>, events: UpdateSink) -> Self {
        Self {
            reporter: crate::tool::ToolProgressReporter::new(tool_id, events),
        }
    }

    /// Build from the invocation's own reporter, inheriting both its channel
    /// and its streaming redaction.
    ///
    /// A background command is as capable of printing a token as a foreground
    /// one, and its card stays on screen while it runs, so it needs the same
    /// treatment. Delegating to
    /// [`ToolProgressReporter`](crate::tool::ToolProgressReporter) rather than
    /// keeping a second copy of the buffering logic is what makes that a
    /// one-line change.
    #[must_use]
    pub fn from_reporter(reporter: crate::tool::ToolProgressReporter) -> Self {
        Self { reporter }
    }

    fn send_progress(&self, chunks: Vec<ToolOutputChunk>) {
        self.reporter.report(chunks);
    }

    fn flush(&self) {
        self.reporter.flush();
    }

    fn send_finished(&self, success: bool, message: &str, output: &str) {
        self.reporter.send(AgentUpdate::BackgroundTaskFinished {
            tool_id: self.reporter.tool_id().to_string(),
            success,
            message: message.to_string(),
            // The card can outlive the tool result, so its tail is redacted on
            // the way out just like the stream was.
            output: self.reporter.redact_text(output),
        });
    }
}

/// Capped buffer of decoded output text (keeps the **last** characters).
///
/// The buffer is read back through [`output_tail`], and a task's interesting
/// output — the failure, the summary — sits at the *end* of a long stream.
/// Keeping a prefix instead would make `output_tail` report the middle of the
/// stream while claiming to be its tail.
#[derive(Default)]
struct OutputAccumulator {
    text: String,
    chars: usize,
}

/// How far past [`MAX_OUTPUT_CHARS`] the buffer may grow before it is trimmed.
///
/// Trimming is a `memmove`, so a chatty command (`yes`) must not pay for it on
/// every chunk; the overshoot accumulates and is cut in one pass.
const OUTPUT_TRIM_SLACK: usize = 8_192;

impl OutputAccumulator {
    fn push(&mut self, text: &str) {
        if text.is_empty() {
            return;
        }
        self.text.push_str(text);
        self.chars += text.chars().count();
        if self.chars > MAX_OUTPUT_CHARS + OUTPUT_TRIM_SLACK {
            self.keep_last(MAX_OUTPUT_CHARS);
        }
    }

    /// Drop the oldest characters, keeping the most recent `keep`.
    fn keep_last(&mut self, keep: usize) {
        let excess = self.chars.saturating_sub(keep);
        let byte_cut = self
            .text
            .char_indices()
            .nth(excess)
            .map(|(index, _)| index)
            .unwrap_or(self.text.len());
        self.text.drain(..byte_cut);
        self.chars = keep;
    }

    fn into_string(mut self) -> String {
        if self.chars > MAX_OUTPUT_CHARS {
            self.keep_last(MAX_OUTPUT_CHARS);
        }
        self.text
    }
}

/// Best-effort creation of the full-output log file. Failures are logged and
/// degrade to "no log file" — the DB record and live TUI stream still work.
async fn open_log_file(log_path: &Path) -> Option<tokio::fs::File> {
    if let Some(dir) = log_path.parent()
        && let Err(error) = tokio::fs::create_dir_all(dir).await
    {
        tracing::warn!(
            "background: failed to create log dir {}: {error}",
            dir.display()
        );
        return None;
    }
    match tokio::fs::File::create(log_path).await {
        Ok(file) => Some(file),
        Err(error) => {
            tracing::warn!(
                "background: failed to create log file {}: {error}",
                log_path.display()
            );
            None
        }
    }
}

/// Appends decoded text to the log file. Drops the file handle on the first
/// write error so a broken file is not retried for the whole task lifetime.
async fn log_write(file: &mut Option<tokio::fs::File>, text: &str) {
    let Some(f) = file.as_mut() else {
        return;
    };
    if f.write_all(text.as_bytes()).await.is_ok() {
        return;
    }
    tracing::warn!("background: log file write failed; disabling log file");
    *file = None;
}

/// Put the shell in its own session and process group so [`terminate_tree`]
/// can signal the whole tree it spawns, and detach it from the TUI's
/// controlling terminal. Same trick as `tool::bash`: without a fresh group the
/// negation in the kill would target *this* process group, and an inherited
/// TTY lets a command reset the TUI's raw mode.
#[cfg(unix)]
fn configure_process_group(command: &mut Command) {
    // SAFETY: `setsid` is async-signal-safe and only detaches the child from
    // the controlling terminal.
    unsafe {
        command.pre_exec(|| {
            if libc::setsid() == -1 {
                return Err(std::io::Error::last_os_error());
            }
            Ok(())
        });
    }
}

#[cfg(not(unix))]
fn configure_process_group(_command: &mut Command) {}

/// Kill the task and everything it spawned.
///
/// `child.kill()` alone reaches only the `sh -c` leader: a `cargo`/`npm`
/// grandchild survives as an orphan and keeps consuming the machine. Because
/// the leader owns its process group, the negated pid signals every member.
/// Mirrors `tool::bash::terminate_child`.
///
/// `process_group_id` is captured **at spawn time**, never read from
/// `child.id()` here. Once the leader has been polled to completion
/// `Child::id()` returns `None` — and "the leader exited while a backgrounded
/// grandchild kept the pipes open" is precisely the state cancellation has to
/// reach (`sh -c 'server &'`): the group outlives its leader for as long as it
/// has a member, so the captured id still signals the survivors.
async fn terminate_tree(child: &mut Child, process_group_id: Option<u32>) {
    #[cfg(unix)]
    if let Some(pid) = process_group_id
        && let Ok(pid) = i32::try_from(pid)
    {
        // SAFETY: the spawned shell is a process-group leader whose id is its
        // positive pid; negating it asks kill(2) to signal that group.
        unsafe {
            libc::kill(-pid, libc::SIGKILL);
        }
    }
    #[cfg(not(unix))]
    let _ = process_group_id;
    let _ = child.kill().await;
}

/// Run `sh -c command` in the background, streaming stdout/stderr as live
/// `ToolProgress` updates when a sink is present, appending the **full**
/// output to `log_path` when given, and returning the final
/// `(status, output)` for the persisted record (`output` is capped at
/// [`MAX_OUTPUT_CHARS`]; the log file holds everything).
async fn run_background_process(
    command: &str,
    work_dir: &Path,
    progress: &Option<BackgroundProgressSink>,
    log_path: Option<&Path>,
    cancel: CancelToken,
) -> (BackgroundTaskStatus, String) {
    let mut log_file = match log_path {
        Some(path) => open_log_file(path).await,
        None => None,
    };
    let mut process = Command::new("sh");
    process
        .arg("-c")
        .arg(command)
        .current_dir(work_dir)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .kill_on_drop(true);
    // Its own process group, so cancellation can signal the whole tree. The
    // order is the `bash` tool's (see `tool::bash`): without a fresh group a
    // group kill would take out this agent too.
    configure_process_group(&mut process);
    let mut child = match process.spawn() {
        Ok(child) => child,
        Err(error) => {
            return (
                BackgroundTaskStatus::Error,
                format!("Failed to spawn: {error}"),
            );
        }
    };
    // Captured now, while the leader is certainly alive: `Child::id()` returns
    // `None` once the child has been polled to completion, and a leader that
    // exits while a backgrounded grandchild holds the pipes is exactly the case
    // cancellation must still be able to signal. Same order as `tool::bash`.
    let process_group_id = child.id();
    let Some(stdout) = child.stdout.take() else {
        return (
            BackgroundTaskStatus::Error,
            "stdout pipe unavailable".to_string(),
        );
    };
    let Some(stderr) = child.stderr.take() else {
        return (
            BackgroundTaskStatus::Error,
            "stderr pipe unavailable".to_string(),
        );
    };
    let (pipe_tx, mut pipe_rx) = mpsc::channel(PIPE_CHANNEL_CAPACITY);
    let stdout_task = tokio::spawn(read_pipe(stdout, ToolOutputStream::Stdout, pipe_tx.clone()));
    let stderr_task = tokio::spawn(read_pipe(stderr, ToolOutputStream::Stderr, pipe_tx));

    let mut decoders = [Utf8Decoder::default(), Utf8Decoder::default()];
    let mut record = OutputAccumulator::default();
    let mut pending = PendingProgress::default();
    let mut progress_tick = interval(PROGRESS_INTERVAL);
    progress_tick.set_missed_tick_behavior(MissedTickBehavior::Skip);
    progress_tick.tick().await;
    let mut exit_status: Option<std::process::ExitStatus> = None;
    let mut closed_pipes = 0_usize;
    let mut failure_reason: Option<String> = None;

    while exit_status.is_none() || closed_pipes < 2 {
        tokio::select! {
            event = pipe_rx.recv(), if closed_pipes < 2 => {
                match event {
                    Some(PipeEvent::Bytes(stream, bytes)) => {
                        let text = decoders[stream_index(stream)].push(&bytes);
                        record.push(&text);
                        log_write(&mut log_file, &text).await;
                        pending.push(ToolOutputChunk { stream, text });
                    }
                    Some(PipeEvent::Closed(stream)) => {
                        let text = decoders[stream_index(stream)].finish();
                        record.push(&text);
                        log_write(&mut log_file, &text).await;
                        pending.push(ToolOutputChunk { stream, text });
                        closed_pipes += 1;
                    }
                    Some(PipeEvent::Failed(stream, error)) => {
                        let text = decoders[stream_index(stream)].finish();
                        record.push(&text);
                        log_write(&mut log_file, &text).await;
                        pending.push(ToolOutputChunk { stream, text });
                        closed_pipes += 1;
                        if failure_reason.is_none() {
                            failure_reason = Some(format!("reading {stream:?}: {error}"));
                        }
                    }
                    None => closed_pipes = 2,
                }
            }
            status = child.wait(), if exit_status.is_none() => {
                match status {
                    Ok(status) => exit_status = Some(status),
                    Err(error) => {
                        failure_reason.get_or_insert_with(|| {
                            format!("waiting for command: {error}")
                        });
                        exit_status = Some(std::process::ExitStatus::default());
                    }
                }
            }
            _ = progress_tick.tick() => {
                // Cancellation is the only way a running task ends early: the
                // session's flag is the one kill switch, and it is checked on
                // the tick we already have (no extra timer).
                if cancel.is_cancelled() && failure_reason.is_none() {
                    failure_reason = Some("Cancelled by the user".to_string());
                    terminate_tree(&mut child, process_group_id).await;
                    stdout_task.abort();
                    stderr_task.abort();
                    closed_pipes = 2;
                }
                flush_progress(progress, &mut pending);
            }
        }
    }
    flush_progress(progress, &mut pending);

    if let Some(reason) = failure_reason {
        let partial = record.into_string();
        log_write(&mut log_file, &format!("\n[{reason}]\n")).await;
        let output = if partial.trim().is_empty() {
            reason
        } else {
            format!("{reason}\n\nPartial output:\n{}", partial.trim())
        };
        return (BackgroundTaskStatus::Error, output);
    }

    let output = record.into_string();
    if let Some(f) = log_file.as_mut() {
        let _ = f.flush().await;
    }
    match exit_status {
        Some(status) if status.success() => (BackgroundTaskStatus::Completed, output),
        Some(_) => (BackgroundTaskStatus::Error, output),
        None => (
            BackgroundTaskStatus::Error,
            "Process exited without a status".to_string(),
        ),
    }
}

fn flush_progress(progress: &Option<BackgroundProgressSink>, pending: &mut PendingProgress) {
    if pending.is_empty() {
        return;
    }
    if let Some(sink) = progress {
        sink.send_progress(pending.take());
    } else {
        let _ = pending.take();
    }
}

#[cfg(test)]
mod tests {
    use tempfile::TempDir;

    use super::*;
    use crate::store::background_store::SqliteBackgroundStore;

    /// A cancellation flag that is never set: the task runs to completion.
    fn no_cancel() -> CancelToken {
        CancelToken::new()
    }

    fn cancelled() -> CancelToken {
        let cancel = CancelToken::new();
        cancel.cancel();
        cancel
    }

    /// Live `sleep` processes whose command line mentions `needle`, as
    /// `"<pid> <command line>"`.
    ///
    /// The process *name* is part of the match on purpose: a harness's own
    /// command line can contain the marker string (a test runner that shells a
    /// script mentioning it, `bwrap … sh -c <script>`), and that is not a
    /// survivor. The `sleep` is what the kill has to reach.
    ///
    /// Linux-only, with its two callers: `/proc` is how this observes a
    /// process tree, and there is no portable equivalent here.
    #[cfg(target_os = "linux")]
    fn matching_sleeps(needle: &str) -> Vec<String> {
        let mut found: Vec<String> = std::fs::read_dir("/proc")
            .into_iter()
            .flatten()
            .flatten()
            .filter(|entry| {
                std::fs::read_to_string(entry.path().join("comm"))
                    .is_ok_and(|comm| comm.trim() == "sleep")
            })
            .filter_map(|entry| {
                let cmdline = std::fs::read(entry.path().join("cmdline")).ok()?;
                let text = String::from_utf8_lossy(&cmdline).replace('\0', " ");
                text.contains(needle)
                    .then(|| format!("{} {}", entry.file_name().to_string_lossy(), text.trim()))
            })
            .collect();
        found.sort();
        found
    }

    /// Wait (bounded) for those processes to disappear.
    ///
    /// `SIGKILL` is asynchronous, so a process can still be listed momentarily
    /// after the kill; the assertion is about survivors, not about reap speed.
    #[cfg(target_os = "linux")]
    async fn wait_for_no_matching_sleeps(needle: &str) -> Vec<String> {
        for _ in 0..150 {
            let found = matching_sleeps(needle);
            if found.is_empty() {
                return found;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        matching_sleeps(needle)
    }

    fn temp_manager(_name: &str) -> (SharedBackgroundManager, TempDir) {
        let tmp = TempDir::new().unwrap();
        let db = tmp.path().join("tact.db");
        let manager = SharedBackgroundManager::new(block_on(BackgroundManager::new(&db)).unwrap());
        (manager, tmp)
    }

    fn block_on<F>(future: F) -> F::Output
    where
        F: std::future::Future + Send,
        F::Output: Send,
    {
        std::thread::scope(|scope| {
            scope
                .spawn(|| {
                    tokio::runtime::Runtime::new()
                        .expect("failed to create tokio runtime")
                        .block_on(future)
                })
                .join()
                .expect("block_on thread panicked")
        })
    }

    /// Starts a command and returns its task id.
    async fn start_task(
        manager: &SharedBackgroundManager,
        work_dir: &std::path::Path,
        command: &str,
        session_id: &str,
    ) -> String {
        manager
            .start(
                command.to_string(),
                work_dir,
                session_id.to_string(),
                None,
                no_cancel(),
            )
            .await
            .unwrap()
    }

    /// Inserts a finished record owned by `session_id`.
    async fn insert_record(manager: &SharedBackgroundManager, id: &str, session_id: &str) {
        manager
            .inner
            .records
            .upsert(&BackgroundTaskRecord {
                id: id.to_string(),
                status: BackgroundTaskStatus::Completed,
                command: format!("echo {id}"),
                session_id: session_id.to_string(),
                started_at: Utc::now(),
                finished_at: Some(Utc::now()),
                output: String::new(),
                output_path: None,
            })
            .await
            .unwrap();
    }

    #[tokio::test]
    async fn background_snapshot_replaces_previous_collection() {
        let (manager, tmp) = temp_manager("snapshot_replace");
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
        manager.set_update_sink(UpdateSink::for_ui(tx));

        let id = start_task(&manager, tmp.path(), "sleep 0.1 && echo done", "sess-1").await;
        let first = rx.recv().await.expect("start snapshot");
        let first_tasks = match first {
            AgentUpdate::BackgroundTasksChanged { tasks } => tasks,
            other => panic!("expected snapshot, got {other:?}"),
        };
        assert_eq!(first_tasks.len(), 1);
        assert_eq!(first_tasks[0].id, id);
        assert_eq!(first_tasks[0].status, BackgroundTaskStatusSnapshot::Running);

        let other = start_task(&manager, tmp.path(), "sleep 30", "sess-1").await;
        let started = match rx.recv().await.expect("second start snapshot") {
            AgentUpdate::BackgroundTasksChanged { tasks } => tasks,
            other => panic!("expected snapshot, got {other:?}"),
        };
        assert_eq!(started.len(), 2, "a start publishes every live task");

        let second = tokio::time::timeout(Duration::from_secs(5), rx.recv())
            .await
            .expect("terminal snapshot timed out")
            .expect("terminal snapshot");
        let second_tasks = match second {
            AgentUpdate::BackgroundTasksChanged { tasks } => tasks,
            other => panic!("expected snapshot, got {other:?}"),
        };
        assert_eq!(second_tasks.len(), 2, "snapshot is a full replacement");
        let finished = second_tasks
            .iter()
            .find(|task| task.id == id)
            .expect("finished task is still listed");
        assert_eq!(finished.status, BackgroundTaskStatusSnapshot::Completed);
        let running = second_tasks
            .iter()
            .find(|task| task.id == other)
            .expect("unrelated task is still listed");
        assert_eq!(running.status, BackgroundTaskStatusSnapshot::Running);
        manager.cancel(&other);
    }

    #[tokio::test]
    async fn cancel_background_task_cancels_only_that_task() {
        let (manager, tmp) = temp_manager("cancel_one");
        let first = start_task(&manager, tmp.path(), "sleep 30", "sess-1").await;
        let second = start_task(&manager, tmp.path(), "sleep 30", "sess-1").await;

        assert!(manager.cancel(&first));
        for _ in 0..100 {
            let first_record = manager.record(&first).await.unwrap().unwrap();
            let second_record = manager.record(&second).await.unwrap().unwrap();
            if first_record.status == BackgroundTaskStatus::Error {
                assert_eq!(
                    second_record.status,
                    BackgroundTaskStatus::Running,
                    "cancelling one task must not touch another"
                );
                assert!(manager.cancel(&second));
                return;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        panic!("cancelled task never reached terminal status");
    }

    #[test]
    fn output_tail_keeps_the_end_and_marks_truncation() {
        assert_eq!(output_tail("  "), "(no output)");

        let long = "x".repeat(OUTPUT_TAIL_CHARS * 5) + "TAIL";
        let tail = output_tail(&long);
        assert!(tail.contains("truncated"));
        assert!(tail.ends_with("TAIL"));
        assert!(tail.chars().count() < long.chars().count());
    }

    #[test]
    fn the_output_buffer_keeps_the_newest_characters() {
        // The record is read back through `output_tail`, so it has to hold the
        // *end* of the stream: a prefix buffer would make every model-facing
        // read report the middle of a long log while calling it the tail.
        let mut record = OutputAccumulator::default();
        record.push(&"o".repeat(MAX_OUTPUT_CHARS)); // the oldest output
        record.push(&"n".repeat(2_000)); // the newest

        let text = record.into_string();
        assert_eq!(text.chars().count(), MAX_OUTPUT_CHARS);
        assert!(
            text.ends_with(&"n".repeat(2_000)),
            "the newest output was dropped"
        );
        assert_eq!(
            text.chars().filter(|c| *c == 'o').count(),
            MAX_OUTPUT_CHARS - 2_000,
            "the oldest output was not the part trimmed"
        );
    }

    #[tokio::test]
    async fn check_bounds_the_output_of_a_single_task() {
        let (manager, _tmp) = temp_manager("check_bounds_output");
        let long = "y".repeat(OUTPUT_TAIL_CHARS * 3);
        manager
            .inner
            .records
            .upsert(&BackgroundTaskRecord {
                id: "big00001".to_string(),
                status: BackgroundTaskStatus::Completed,
                command: "make".to_string(),
                session_id: "sess-a".to_string(),
                started_at: Utc::now(),
                finished_at: Some(Utc::now()),
                output: long.clone(),
                output_path: Some("/tmp/big00001.log".to_string()),
            })
            .await
            .unwrap();

        let json = manager.check(Some("big00001"), None).await.unwrap();
        assert!(
            json.len() < long.len(),
            "the dump must be bounded: {}",
            json.len()
        );
        assert!(json.contains("truncated"), "json: {json}");
        assert!(
            json.contains("/tmp/big00001.log"),
            "the log path must survive"
        );
    }

    #[tokio::test]
    async fn check_lists_only_the_requested_session() {
        let (manager, _tmp) = temp_manager("check_session_scope");
        insert_record(&manager, "aaaa0001", "sess-a").await;
        insert_record(&manager, "bbbb0002", "sess-b").await;
        insert_record(&manager, "cccc0003", "").await;

        // No session id: every record, which is what a caller without a session
        // (tests, the moment before `ensure_session`) can ask for.
        let all = manager.check(None, None).await.unwrap();
        for id in ["aaaa0001", "bbbb0002", "cccc0003"] {
            assert!(all.contains(id), "unfiltered listing dropped {id}: {all}");
        }
        let empty = manager.check(None, Some("")).await.unwrap();
        assert!(empty.contains("cccc0003"), "an empty id must not filter");

        // A session sees its own work and nothing else — not another session's,
        // and not a record that belongs to no session at all.
        let mine = manager.check(None, Some("sess-a")).await.unwrap();
        assert!(mine.contains("aaaa0001"), "listing: {mine}");
        assert!(!mine.contains("bbbb0002"), "listing: {mine}");
        assert!(!mine.contains("cccc0003"), "listing: {mine}");

        assert_eq!(
            manager.check(None, Some("sess-z")).await.unwrap(),
            "No background tasks in this session."
        );
        assert!(
            !manager.check(None, None).await.unwrap().is_empty(),
            "an unfiltered call still sees the other sessions' records"
        );

        // A record named by id is answered from any session: the caller asked
        // for it explicitly.
        let by_id = manager
            .check(Some("bbbb0002"), Some("sess-a"))
            .await
            .unwrap();
        assert!(by_id.contains("bbbb0002"), "by id: {by_id}");
    }

    #[tokio::test]
    async fn wait_returns_as_soon_as_a_running_task_finishes() {
        let (manager, tmp) = temp_manager("wait_finishes");
        let id = start_task(&manager, tmp.path(), "sleep 0.2 && echo wait-ok", "sess-1").await;

        let outcome = tokio::time::timeout(
            Duration::from_secs(10),
            manager.wait(
                Some(&id),
                "sess-1",
                Duration::from_secs(10),
                &CancelToken::new(),
            ),
        )
        .await
        .expect("wait must return once the task finishes")
        .unwrap();

        assert_eq!(outcome, WaitOutcome::Finished);
        let record = manager.record(&id).await.unwrap().unwrap();
        assert_eq!(record.status, BackgroundTaskStatus::Completed);
        assert!(
            record.output.contains("wait-ok"),
            "output: {:?}",
            record.output
        );
    }

    #[tokio::test]
    async fn wait_returns_immediately_for_an_already_finished_task() {
        let (manager, tmp) = temp_manager("wait_already_finished");
        let id = start_task(&manager, tmp.path(), "echo done", "sess-1").await;
        // Let the detached task record completion, then wait on a finished task.
        for _ in 0..100 {
            let finished = manager
                .record(&id)
                .await
                .unwrap()
                .is_some_and(|record| record.status != BackgroundTaskStatus::Running);
            if finished {
                break;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }

        let started = Instant::now();
        let outcome = manager
            .wait(
                Some(&id),
                "sess-1",
                Duration::from_secs(30),
                &CancelToken::new(),
            )
            .await
            .unwrap();

        assert_eq!(outcome, WaitOutcome::Finished);
        assert!(
            started.elapsed() < Duration::from_millis(500),
            "a finished task must not be waited on"
        );
    }

    #[tokio::test]
    async fn wait_reports_timeout_while_the_task_still_runs() {
        let (manager, tmp) = temp_manager("wait_timeout");
        let id = start_task(&manager, tmp.path(), "sleep 30", "sess-1").await;

        let outcome = tokio::time::timeout(
            Duration::from_secs(10),
            manager.wait(
                Some(&id),
                "sess-1",
                Duration::from_millis(300),
                &CancelToken::new(),
            ),
        )
        .await
        .expect("wait must honour its deadline")
        .unwrap();

        assert_eq!(outcome, WaitOutcome::TimedOut);
    }

    #[tokio::test]
    async fn wait_is_interrupted_by_the_cancel_flag() {
        let (manager, tmp) = temp_manager("wait_cancelled");
        let id = start_task(&manager, tmp.path(), "sleep 30", "sess-1").await;
        let cancel = cancelled();

        let started = Instant::now();
        let outcome = tokio::time::timeout(
            Duration::from_secs(5),
            manager.wait(Some(&id), "sess-1", Duration::from_secs(30), &cancel),
        )
        .await
        .expect("wait must observe the cancel flag")
        .unwrap();

        assert_eq!(outcome, WaitOutcome::Cancelled);
        assert!(started.elapsed() < Duration::from_secs(2));
    }

    #[tokio::test]
    #[cfg(target_os = "linux")]
    async fn cancelling_terminates_the_task_and_its_children() {
        // Cancellation is the *only* way a running task ends early — there is no
        // command timeout — so it has to reach the whole tree: the `sleep` below
        // is a child of the shell, and a kill aimed at the shell alone would
        // leave it running (measured before `terminate_tree`).
        let (manager, tmp) = temp_manager("cancel_terminates");
        let cancel = CancelToken::new();
        // A marker unique to this test: parallel tests match their own.
        let id = manager
            .start(
                "sleep 371 & wait".to_string(),
                tmp.path(),
                "sess-1".to_string(),
                None,
                cancel.clone(),
            )
            .await
            .unwrap();

        // Do not race the spawn: cancel only once the child is actually there.
        let deadline = Instant::now() + Duration::from_secs(5);
        while matching_sleeps("sleep 371").is_empty() && Instant::now() < deadline {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        assert!(
            !matching_sleeps("sleep 371").is_empty(),
            "the task never started"
        );

        cancel.cancel();

        let outcome = tokio::time::timeout(
            Duration::from_secs(10),
            manager.wait(
                Some(&id),
                "sess-1",
                Duration::from_secs(10),
                &CancelToken::new(),
            ),
        )
        .await
        .expect("cancelling must end the task")
        .unwrap();
        assert_eq!(outcome, WaitOutcome::Finished);

        let record = manager.record(&id).await.unwrap().unwrap();
        assert_eq!(record.status, BackgroundTaskStatus::Error);
        assert!(
            record.output.contains("Cancelled by the user"),
            "output: {}",
            record.output
        );

        let survivors = wait_for_no_matching_sleeps("sleep 371").await;
        assert!(
            survivors.is_empty(),
            "processes outlived the cancellation: {survivors:?}"
        );
    }

    #[tokio::test]
    #[cfg(target_os = "linux")]
    async fn cancelling_reaches_a_tree_whose_leader_already_exited() {
        // The leader exits immediately (`&` with no `wait`), but the
        // backgrounded grandchild inherits the pipes, so the task stays
        // `Running` with the leader already reaped — the exact state in which
        // `Child::id()` returns `None`. Reading the pgid at kill time would
        // silently signal nothing and leave the grandchild alive; it is
        // captured at spawn instead. Without that, the record would claim
        // "Cancelled by the user" while the orphan kept running.
        let (manager, tmp) = temp_manager("cancel_leader_exited");
        // A previous failed run leaves this marker's orphan behind — the cancel
        // this test asserts on is exactly what would have removed it. Clear it
        // first, so a rerun measures this run's task and not the last one's.
        for line in matching_sleeps("sleep 372") {
            if let Some(pid) = line.split_whitespace().next() {
                let _ = std::process::Command::new("kill")
                    .args(["-KILL", pid])
                    .status();
            }
        }
        let cancel = CancelToken::new();
        // A marker unique to this test: parallel tests match their own.
        let id = manager
            .start(
                "sleep 372 &".to_string(),
                tmp.path(),
                "sess-1".to_string(),
                None,
                cancel.clone(),
            )
            .await
            .unwrap();

        // Do not race the spawn: wait until the grandchild is really there.
        let deadline = Instant::now() + Duration::from_secs(5);
        while matching_sleeps("sleep 372").is_empty() && Instant::now() < deadline {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        assert!(
            !matching_sleeps("sleep 372").is_empty(),
            "the task never started"
        );

        // The shell is gone, yet the task is still running: only the pipes the
        // grandchild holds keep it alive. Asserting this pins the scenario —
        // without it the test would pass on the leader-alive path too.
        assert_eq!(
            manager.record(&id).await.unwrap().unwrap().status,
            BackgroundTaskStatus::Running,
            "the leader had not exited, so the leader-reaped path was not exercised"
        );

        cancel.cancel();

        let outcome = tokio::time::timeout(
            Duration::from_secs(10),
            manager.wait(
                Some(&id),
                "sess-1",
                Duration::from_secs(10),
                &CancelToken::new(),
            ),
        )
        .await
        .expect("cancelling must end the task")
        .unwrap();
        assert_eq!(outcome, WaitOutcome::Finished);

        let record = manager.record(&id).await.unwrap().unwrap();
        assert_eq!(record.status, BackgroundTaskStatus::Error);

        let survivors = wait_for_no_matching_sleeps("sleep 372").await;
        assert!(
            survivors.is_empty(),
            "the orphaned grandchild outlived the cancellation: {survivors:?}"
        );
    }

    #[tokio::test]
    async fn wait_rejects_an_unknown_task_id() {
        let (manager, _tmp) = temp_manager("wait_unknown");
        let error = manager
            .wait(
                Some("nope"),
                "sess-1",
                Duration::from_millis(50),
                &CancelToken::new(),
            )
            .await
            .unwrap_err()
            .to_string();
        assert!(error.contains("Unknown background task"), "error: {error}");
    }

    #[tokio::test]
    async fn wait_without_a_task_id_ignores_other_sessions() {
        let (manager, tmp) = temp_manager("wait_other_session");
        start_task(&manager, tmp.path(), "sleep 30", "sess-a").await;

        let outcome = tokio::time::timeout(
            Duration::from_secs(5),
            manager.wait(None, "sess-b", Duration::from_secs(30), &CancelToken::new()),
        )
        .await
        .expect("a foreign session's task must not block the wait")
        .unwrap();
        assert_eq!(outcome, WaitOutcome::Finished);

        // The owner session still sees it running.
        let outcome = manager
            .wait(
                None,
                "sess-a",
                Duration::from_millis(200),
                &CancelToken::new(),
            )
            .await
            .unwrap();
        assert_eq!(outcome, WaitOutcome::TimedOut);
    }

    #[tokio::test]
    async fn marks_stale_running_tasks_on_startup() {
        let tmp = TempDir::new().unwrap();
        let db = tmp.path().join("tact.db");
        let store = SqliteBackgroundStore::new(&db).await.unwrap();
        store
            .upsert(&BackgroundTaskRecord {
                id: "deadbeef".to_string(),
                status: BackgroundTaskStatus::Running,
                command: "sleep 999".to_string(),
                session_id: String::new(),
                started_at: Utc::now(),
                finished_at: None,
                output: String::new(),
                output_path: None,
            })
            .await
            .unwrap();

        let manager = SharedBackgroundManager::new(BackgroundManager::new(&db).await.unwrap());
        let output = manager.check(Some("deadbeef"), None).await.unwrap();

        assert!(output.contains("error"));
        assert!(output.contains("Process interrupted (agent restarted)"));
    }

    /// A background command's live card is a real leak surface: it is visible
    /// while the task runs and outlives the turn. A secret printed by the task
    /// must be redacted on both the streaming path and the finished payload.
    #[tokio::test]
    async fn run_redacts_a_secret_in_its_live_output_and_final_payload() {
        let (manager, tmp) = temp_manager("run_redacts_secret");
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
        let progress = BackgroundProgressSink::from_reporter(
            crate::tool::ToolProgressReporter::new("bg-redact", UpdateSink::for_ui(tx))
                .with_stream_redaction(crate::security::RedactionLevel::Basic),
        );

        manager
            .run(
                "echo sk-7325c3231cef402d8481c32a49c4898a".to_string(),
                tmp.path(),
                "sess-1".to_string(),
                Some(progress),
                no_cancel(),
            )
            .await
            .unwrap();

        let mut seen = String::new();
        let mut saw_progress = false;
        loop {
            let Ok(update) = tokio::time::timeout(Duration::from_secs(5), rx.recv()).await else {
                panic!("timed out waiting for background task events");
            };
            match update {
                Some(AgentUpdate::ToolProgress { chunks, .. }) => {
                    seen.extend(chunks.iter().map(|c| c.text.as_str()));
                    saw_progress = true;
                }
                Some(AgentUpdate::BackgroundTaskFinished { output, .. }) => {
                    seen.push_str(&output);
                    break;
                }
                other => panic!("unexpected update: {other:?}"),
            }
        }
        assert!(saw_progress, "expected live ToolProgress before finish");
        assert!(seen.contains("[redacted:api-key]"), "seen: {seen:?}");
        assert!(
            !seen.contains("sk-7325c3231cef"),
            "the token must never be shown: {seen:?}"
        );
    }

    #[tokio::test]
    async fn run_streams_progress_and_emits_finished_event() {
        let (manager, tmp) = temp_manager("run_streams_progress");
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
        let progress = BackgroundProgressSink::new("bg-test", UpdateSink::for_ui(tx));

        let started = manager
            .run(
                "echo hello-world".to_string(),
                tmp.path(),
                "sess-1".to_string(),
                Some(progress),
                no_cancel(),
            )
            .await
            .unwrap();
        assert!(started.contains("Background task"));

        let mut saw_progress = false;
        loop {
            let Ok(update) = tokio::time::timeout(Duration::from_secs(5), rx.recv()).await else {
                panic!("timed out waiting for background task events");
            };
            match update {
                Some(AgentUpdate::ToolProgress {
                    tool_id, chunks, ..
                }) => {
                    assert_eq!(tool_id, "bg-test");
                    let text: String = chunks.iter().map(|c| c.text.as_str()).collect();
                    assert!(text.contains("hello-world"), "progress text: {text:?}");
                    saw_progress = true;
                }
                Some(AgentUpdate::BackgroundTaskFinished {
                    tool_id,
                    success,
                    message,
                    output,
                }) => {
                    assert_eq!(tool_id, "bg-test");
                    assert!(success, "echo should succeed");
                    assert!(message.contains("completed"), "message: {message}");
                    assert!(output.contains("hello-world"), "output: {output:?}");
                    break;
                }
                other => panic!("unexpected update: {other:?}"),
            }
        }
        assert!(saw_progress, "expected live ToolProgress before finish");

        // The persisted record reflects the completion (the DB write happens
        // after the finished event, so poll briefly).
        let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
        let mut listing = String::new();
        while tokio::time::Instant::now() < deadline {
            tokio::time::sleep(Duration::from_millis(20)).await;
            listing = manager.check(None, None).await.unwrap();
            if listing.contains("Completed") {
                break;
            }
        }
        assert!(listing.contains("Completed"), "listing: {listing}");
    }

    #[tokio::test]
    async fn run_failed_command_emits_error_finished_event() {
        let (manager, tmp) = temp_manager("run_failed_command");
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
        let progress = BackgroundProgressSink::new("bg-fail", UpdateSink::for_ui(tx));

        manager
            .run(
                "echo before-fail && false".to_string(),
                tmp.path(),
                String::new(),
                Some(progress),
                no_cancel(),
            )
            .await
            .unwrap();

        // Live progress may arrive before the completion event; consume it.
        loop {
            let Ok(update) = tokio::time::timeout(Duration::from_secs(5), rx.recv()).await else {
                panic!("timed out waiting for background task events");
            };
            match update {
                Some(AgentUpdate::ToolProgress {
                    tool_id, chunks, ..
                }) => {
                    assert_eq!(tool_id, "bg-fail");
                    let text: String = chunks.iter().map(|c| c.text.as_str()).collect();
                    assert!(text.contains("before-fail"), "progress text: {text:?}");
                }
                Some(AgentUpdate::BackgroundTaskFinished {
                    tool_id,
                    success,
                    message,
                    output,
                }) => {
                    assert_eq!(tool_id, "bg-fail");
                    assert!(!success, "`false` must finish as failed");
                    assert!(message.contains("failed"), "message: {message}");
                    assert!(output.contains("before-fail"), "output: {output:?}");
                    break;
                }
                other => panic!("unexpected update: {other:?}"),
            }
        }
    }

    #[tokio::test]
    async fn run_without_sink_persists_record() {
        let (manager, tmp) = temp_manager("run_without_sink");

        manager
            .run(
                "echo persisted-output".to_string(),
                tmp.path(),
                String::new(),
                None,
                no_cancel(),
            )
            .await
            .unwrap();

        // Poll until the spawned task writes the completed record back.
        let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
        let mut listing = String::new();
        while tokio::time::Instant::now() < deadline {
            tokio::time::sleep(Duration::from_millis(20)).await;
            listing = manager.check(None, None).await.unwrap();
            if listing.contains("Completed") {
                break;
            }
        }
        assert!(listing.contains("Completed"), "listing: {listing}");
    }

    #[tokio::test]
    async fn run_writes_full_output_to_log_file_and_truncates_db_record() {
        let (manager, tmp) = temp_manager("run_writes_log_file");
        // ~66k chars: more than MAX_OUTPUT_CHARS, so the DB record keeps the
        // last 50k while the log file must hold everything.
        manager
            .run(
                "awk 'BEGIN { for (i = 0; i < 6000; i++) print \"0123456789\" }'".to_string(),
                tmp.path(),
                String::new(),
                None,
                no_cancel(),
            )
            .await
            .unwrap();

        // Poll until the spawned task writes the completed record back.
        let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
        let mut record = None;
        while tokio::time::Instant::now() < deadline {
            tokio::time::sleep(Duration::from_millis(20)).await;
            let mut records = manager.inner.records.list().await.unwrap();
            if let Some(r) = records.pop()
                && r.status == BackgroundTaskStatus::Completed
            {
                record = Some(r);
                break;
            }
        }
        let record = record.expect("background task never completed");

        assert_eq!(record.output.chars().count(), MAX_OUTPUT_CHARS);
        let log_path = record.output_path.expect("output_path must be set");
        assert!(log_path.ends_with(".log"), "log path: {log_path}");
        let full = tokio::fs::read_to_string(&log_path).await.unwrap();
        assert_eq!(full.chars().count(), 6000 * 11); // "0123456789\n" per line
        assert!(full.ends_with(&record.output));
    }

    #[tokio::test]
    async fn run_persists_session_id() {
        let (manager, tmp) = temp_manager("run_persists_session_id");

        manager
            .run(
                "echo persisted-session".to_string(),
                tmp.path(),
                "sess-42".to_string(),
                None,
                no_cancel(),
            )
            .await
            .unwrap();

        let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
        let mut output = String::new();
        while tokio::time::Instant::now() < deadline {
            tokio::time::sleep(Duration::from_millis(20)).await;
            output = manager.check(None, None).await.unwrap();
            if output.contains("Completed") {
                break;
            }
        }
        assert!(output.contains("Completed"), "listing: {output}");
        // The persisted record carries the session id.
        let raw = manager.inner.records.list().await.unwrap();
        let record = raw
            .iter()
            .find(|r| r.command.contains("persisted-session"))
            .unwrap();
        assert_eq!(record.session_id, "sess-42");
    }
}
