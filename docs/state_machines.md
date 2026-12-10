# State machines

Tact keeps state transitions in typed Rust enums. The runtime owns execution
state, each frontend projects that state into its own view model, and durable
stores own lifecycle records. This page lists the current enums and the code
that advances them.

## Runtime events

`tact_agent_api::AgentEvent` is the ordered kernel event stream. It is defined
in `crates/agent_api/src/event.rs`.

| Event group | Events |
|---|---|
| Run and turn | `RunStarted`, `TurnStarted`, `TurnFinished`, `RunFinished`, `RunFailed` |
| Model and message | `ModelCallStarted`, `MessageStarted`, `MessageDelta`, `MessageFinished` |
| Tool lifecycle | `ToolQueued`, `ToolStarted`, `ToolProgress`, `ToolFinished` |
| Accounting | `Usage`, `Compaction`, `Notice` |

`AgentEvent::delivery()` separates advisory progress from reliable terminal
events. `MessageDelta` and `ToolProgress` are progress events. Every lifecycle,
result, usage, and failure event is terminal and must remain ordered.

`crates/tact/src/runtime/event_adapter.rs` converts `AgentEvent` into the
host-facing `tact_protocol::AgentUpdate`. The desktop controller consumes the
same product events and updates `DesktopSnapshot`.

## Tool dispatch

The kernel owns the transition from queued to started:

```text
model emits ToolUse
  -> ToolQueued
  -> permission gate
  -> ToolStarted when the tool's wave begins
  -> ToolProgress while output arrives
  -> ToolFinished
```

A denied call still emits `ToolStarted` followed by `ToolFinished`, so every
queued card reaches a terminal state. `ToolQueued` means accepted for this
turn. It does not mean the call is running.

The scheduler and resource conflict rules are in
[`parallel_tool_execution.md`](parallel_tool_execution.md).

## TUI status and input

`crates/agent_tui_kit/src/state/ui_types.rs` defines the reusable TUI states.

Two of them are the TUI's own closed sets rather than kit types:
`MainSurface` (which page owns the main area: `Log`, `History`, `Help`,
`Subagent`, `Trajectory`) and `OverlayPopup` (which overlay is on top). Both
live in `crates/tui/src/widgets/state/app/surface.rs`; the four `show_*` booleans
and the hand-written overlay dispatch chains they replaced are gone, so a page
switch or an overlay close is one match over one value.

The overlay enum is the shared **route**, not a second copy of popup data. The
payload stays with its domain state (`ThinkingState`, `ToolState`, or `App`) so
existing render contexts can borrow it directly. `activate_overlay` clears all
other payloads and stale pointer geometry; shared operations dispatch only on
the route. This preserves ownership without allowing an inactive stale payload
to become visible or receive input.

```rust
pub enum Status {
    Idle,
    Planning,
    Executing { current_step: usize, total: usize },
    Done,
}

pub enum InputMode {
    Normal,
    Insert,
    Palette,
    Select,
    FilePicker,
}
```

The TUI app in `crates/tui/src/widgets/state/app/` owns the transitions.
`InputMode::Select` is derived from the shared `UiResponder` snapshot in
interactive sessions. Headless sessions do not enter the popup state.

## Desktop session and run

The desktop uses two separate state axes:

| Enum | File | Purpose |
|---|---|---|
| `SessionPhase` | `crates/desktop_core/src/snapshot.rs` | Session ownership and host lifecycle |
| `RunPhase` | `crates/desktop_core/src/snapshot.rs` | Current activation phase |

`SessionPhase` values are `Empty`, `Opening`, `Starting`, `Ready`, `Running`,
`Switching`, `Closing`, `Disconnected`, and `Failed`.

`RunPhase` values are `Idle`, `Waiting`, `Thinking`, `Streaming`,
`RunningTools`, `WaitingForGate`, `Cancelling`, `Complete`, and `Failed`.

`Complete` is only reachable from `AgentUpdate::TaskComplete`, which the driver
emits for a turn that ended on its own terms. A turn the model could not finish
inside the output limit reaches `Failed` instead: the driver maps
`AgentLoopStop::MaxTokens` — the one stop that means "the answer was cut off" —
to `AgentUpdate::Error`, so a half-produced reply is never reported as a
completed task. `RunPhase` collapsing those two into `Complete` is what let a
truncated answer read as done.

`AgentErrorKind` carries *why* a failed turn failed, and two of its classes have
their own downstream name:

| Class | Raised by | ACP stop reason |
|---|---|---|
| `Truncated` | `AgentLoopStop::MaxTokens` after the continuation budget | `max_tokens` |
| `Refused` | `ModelErrorKind::Refused` (provider safety classifier) | `refusal` |
| `Other` | every other failure | `error` |

The classes exist so a protocol that names these stops can report them: ACP asks
an Agent to use `max_tokens` and `refusal` rather than a generic failure, and T3
renders its explanatory sentence only for those two. `crates/tact-acp/src/lib.rs`
maps them out (`error_stop_reason`), and
`crates/desktop_core/src/acp_bridge.rs` maps them back in as failed turns of the
same class.

`AgentLoopStop::EmptyTurn` — a turn that left no text, tool call or image — is
retried by the driver before it is reported, with the protocol's
`TRY_AGAIN_PROMPT` (the text the reader's `Try again` sends). The budget is
`MAX_EMPTY_TURN_RETRIES` (2) in `crates/tact_host/src/turn_runner.rs`, which
both the TUI driver and the headless CLI share; only when it is spent does the
empty turn reach `AgentUpdate::Error` and `Failed`. A cancellation ends the
retries, so a stop the reader asked for is never followed by a prompt they did
not.

## Desktop session residence

`crates/desktop_core/src/session_residence.rs` owns the rule for where a
Session lives when it is not the one in the window. A Session has two halves
with different lifetimes:

| Type | Owns |
|---|---|
| `LiveSession` | the `HostBackend`, the event that woke the actor, whether the event channel closed, the queued prompts, and any restore failure |
| `SessionUiState` | transcript reducer, composer, inspector, tasks, goals, subagents, background, failure banner, tail-following, surface snapshot |

`DesktopState` itself stores the active `SessionUiState`, so active and parked
Sessions use the same representation. `ResidentSession` pairs that state with
its Host state, making parking, adopting, and draining whole values rather than
two independently enumerated field lists. The actor keeps the visible
resident's live half; the state keeps its UI half, and `SessionResidence` keeps
the parked ones plus the detached close tasks.

`drain_parked_events` swaps residents instead of copying the Host, queue,
pending event, channel-closed flag, and restore failure through the visible
fields and back. The `parked_drain` flag still suppresses commits, because the
window and its snapshot belong to the visible Session while the parked one
receives its events.

`ParkedSession::is_idle` is the eviction predicate and deliberately refuses to
evict a Session with a queued prompt, a pending gate, an undrained event, a live
`RunPhase`, or a transitional `SessionPhase`. A parked Host that has not
reported `Ready` is closed rather than parked; switching back restarts it from
the store.

---

## Desktop host batch

`crates/desktop_core/src/session_machine.rs` reduces one batch of `HostEvent`s
to typed `HostBatchEffect`s: the controller drains a batch, hands it to
`SessionStateMachine::apply_host_batch`, and applies what comes back (one
coalesced `AgentUpdate`, a run edge, a failure banner). The scan used to happen
four times per batch in the controller, and a `RunFailed` followed by an
`AgentUpdate::Error` lost `retryable` because the second overwrote the first;
`coalesce_agent_updates` keeps the richer failure now.

The reducer's `active_run_id()` is the sole authority for "is a run live" —
`DesktopState` and `SessionUiState` no longer keep their own `pending_run` /
`active_run` copies to drift out of step.

`crates/desktop_core/src/controller.rs` owns the transitions. The UI reads the
phase from `DesktopSnapshot`; it does not infer host state from individual
events.

`Complete` and `Failed` describe how the last turn ended, not activity: the run
is over and the next prompt may start at once. `RunPhase::is_live()` is the
predicate for that question, and the three gates that ask it — `submit`,
`flush_queue`, `send_queued_now`, plus `ParkedSession::is_idle` — use it rather
than comparing against `Idle`. Nothing moves `Failed` back to `Idle` short of a
host `Ready` (a session restart), so an `Idle` comparison queued the next prompt
after a failure and then refused to flush that queue: the reader clicked Try
again, saw `QUEUED 1`, and nothing was ever sent. Starting a turn also clears
`failure`, because the banner describes the turn that ended.

## Desktop transcript rows

`crates/desktop_core/src/transcript/row.rs` defines row identity and status.

| Enum | Meaning |
|---|---|
| `RowBody` | The row kind: user, assistant, thinking, plan, tool group, diff, gate, notice, hook context, hook status, or error |
| `RowStatus` | `Pending`, `Running`, `Success`, `Failed`, `Cancelled`, `Unknown`, or `Resolved` |
| `GateState` | `Pending`, `Submitting`, `Resolved`, `Cancelled`, `Withdrawn`, or `Stale` |
| `GateKind` | `Select` or `MultiSelect` |

`crates/desktop_core/src/transcript/reducer.rs` validates stale sessions and
gate responses before it changes a row. A late event cannot move a terminal row
back to running.

## Tasks and background jobs

Persistent tasks live in `crates/tact/src/task/mod.rs`:

```text
Pending -> InProgress -> Completed
Pending -> Deleted
InProgress -> Deleted
```

Completing a task removes its id from other tasks' `blocked_by` lists.

Background commands live in `crates/tact/src/background.rs`:

```text
Running -> Completed
Running -> Error
```

`WaitOutcome` adds the caller-facing result `Finished`, `TimedOut`, or
`Cancelled`. It does not change the stored task status.

## Goals

`crates/tact/src/goal/mod.rs` defines the durable Goal lifecycle.

| State | Meaning |
|---|---|
| `Draft` | Created locally, not queued |
| `Queued` | Waiting for a runner |
| `Running` | An activation is active or can resume |
| `WaitingUser` | A Goal tool requested user input |
| `WaitingPermission` | Reserved state; no producer writes it today |
| `Paused` | Explicitly paused and resumable |
| `Verifying` | Completion was proposed and verification is running |
| `Succeeded`, `Failed`, `Cancelled` | Terminal states |

`GoalPhase` is orthogonal: `Planning`, `Execution`, or `Verification`.
`GoalRunOutcome` records why one bounded activation ended. The Goal runner and
store enforce lease ownership and write transitions through the SQLite Goal
store.

## Permissions and hooks

`crates/tact/src/permission/mod.rs` defines:

```rust
pub enum PermissionBehavior {
    Allow,
    Deny,
    Ask,
}
```

The decision order is `deny`, then `ask`, then `allow`, followed by the active
permission mode. Rules live in the global and project `settings.json` files,
not in `config.toml`.

`crates/tact/src/hook/mod.rs` defines `HookControl::Continue` and
`HookControl::Block(reason)`. A block ends the hook chain and fails the guarded
operation with the supplied reason.

## Where to read next

| Topic | Document |
|---|---|
| Protocol and gate sequencing | [`book/25_chapter_protocol_zh.html`](../book/25_chapter_protocol_zh.html) |
| TUI rendering | [`tui_rendering.md`](tui_rendering.md) |
| Tool cards | [`tool_rendering.md`](tool_rendering.md) |
| Parallel tool scheduling | [`parallel_tool_execution.md`](parallel_tool_execution.md) |
| Goal lifecycle | [`book/28_chapter_goal_zh.html`](../book/28_chapter_goal_zh.html) |
