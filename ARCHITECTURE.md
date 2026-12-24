# Architecture & Flow

This document describes the overall architecture, core data flow, and terminal UI layout of `tact` using Mermaid diagrams. It reflects the current implementation rather than the original MVP design.

For current state enums and transition owners, see [`docs/state_machines.md`](./docs/state_machines.md). For the TUI and `agent_tui_kit` rendering split, see [`docs/tui_rendering.md`](./docs/tui_rendering.md). For tool cards and detail surfaces, see [`docs/tool_rendering.md`](./docs/tool_rendering.md). The full document map is in [`docs/README.md`](./docs/README.md).

---

## 0. Workspace Structure

This project is a Cargo Workspace containing the following crates:

| Directory                     | Package                | Version             | Responsibility                                                                                                                                                                                                                                          |
| ----------------------------- | ---------------------- | ------------------- | ------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| `crates/protocol`             | `tact_protocol`        | `2.0.0` | Host/TUI wire types: `AgentUpdate`, `UserCommand`, `PlanStep`, `StepResult`, `StepStatus`, `ModelCallParams`, `BalanceInfo`. Its `Agent` module is legacy and is not part of the runtime path.                                                          |
| `crates/agent_api`            | `tact_agent_api`       | `2.0.10` (workspace) | Provider-neutral contracts for state, model streams, context, tools, gates, transcript/usage persistence, and events. No product or infrastructure implementation lives here.                                                                           |
| `crates/agent_core`           | `tact_agent_core`      | `2.0.10` (workspace) | Bounded, provider-neutral agent kernel. `AgentKernel::run` owns one activation over injected `KernelDeps`; it has no SQLite, MCP transport, provider SDK, or TUI dependency.                                                                            |
| `crates/agent_sdk`            | `tact_agent_sdk`       | `2.0.10` (workspace) | Ergonomic SDK facade over the neutral API and kernel: safe defaults, static tool composition, session state ownership, cancellation, and optional tracing telemetry. It has no product, provider HTTP, MCP, storage, or UI dependency.                  |
| `crates/tui`                  | `tui`                  | `0.1.0` (local)     | Terminal UI built with `ratatui`.                                                                                                                                                                                                                       |
| `crates/agent_tui_kit`        | `agent_tui_kit`        | `0.1.0` (local)     | Reusable host-protocol rendering kit for thinking/tool/log/popup widgets.                                                                                                                                                                               |
| `crates/tact`                 | `tact`                 | `2.0.10` (workspace) | Product composition root and compatibility facade: tool router, MCP client, hooks, permissions, prompt/compaction policy, persistence adapters, and kernel wiring.                                                                                      |
| `crates/tact_host`            | `tact_host`            | `2.0.10` (workspace) | UI-independent host services: session bootstrap/locking, command loop, Goal runner, account polling, permission mapping, and input normalization.                                                                                                       |
| `crates/catalog`              | `tact_catalog`         | `2.0.10` (workspace) | Frontend-neutral slash/CLI/setting command catalog, localization, canonical action IDs, and fuzzy matching shared by the TUI and desktop.                                                                                                               |
| `crates/desktop_core`         | `tact_desktop_core`    | `2.0.10` (workspace) | GPUI-free desktop controller, transcript reducer, typed snapshots, project/session catalog, desktop settings, and host-session orchestration. Also holds the ACP bridge (`acp_bridge`: `session/update` → `AgentUpdate`) and the optional ACP-backed host (`acp_client`, feature `acp-host`), whose subprocess and in-process backends share one transport-parameterized implementation. |
| `crates/desktop`              | `tact-desktop`         | `2.0.10` (workspace) | Native GPUI desktop shell for macOS, Windows, and Linux. Thin UI over `tact_desktop_core` and `tact_catalog`, with Tact-owned gpui-component surfaces.                                                                                                  |
| `crates/tact-ui`              | `tact-ui`              | `2.0.10` (workspace) | TUI adapter and CLI: terminal rendering/input plus headless CLI, consuming `tact_host` for shared orchestration.                                                                                                                                        |
| `crates/tact-acp`             | `tact-acp`             | `2.0.10` (workspace) | ACP v2 stdio frontend: one `HostSession` per ACP session, streaming Transcript/tool updates and forwarding permission requests. Used by T3 Code's `Local command` provider.                                                                             |
| `crates/tact_llm`             | `tact_llm`             | `2.0.10` (workspace) | Stable provider SDK and `tact_agent_api::ModelPort` implementation. `core` exposes the facade, builder, endpoint/limit/auth types, and a lazy stream; protocol adapters are feature-isolated behind `anthropic`, `openai-chat`, and `openai-responses`. |
| `crates/tool_refactor_macros` | `tool_refactor_macros` | `2.0.10` (workspace) | Proc-macro `#[tool]` that generates `Tool` trait implementations from async functions.                                                                                                                                                                  |
| `crates/eval`                 | `tact_eval`            | `2.0.10` (workspace) | Evaluation harness: case suites, one in-process runner and one `tact-ui headless` runner, graders over the run's artifact, and baseline-report comparison that distinguishes regressions from inconclusive results. Depends on the product only through the default `agent-run` feature — `validate` and `compare` build without it; no product crate depends on it. |

Dependency graph:

```mermaid
flowchart TB
    tact_ui["tact-ui"] --> tact
    tact_ui --> tact_host["tact_host"]
    tact_acp["tact-acp"] --> tact
    tact_acp --> tact_host
    tact_acp --> tact_protocol
    tact_host --> tact
    tact_host --> tact_llm
    tact_host --> tact_protocol
    tact_desktop["tact-desktop"] --> tact_desktop_core["tact_desktop_core"]
    tact_desktop --> tact_catalog
    tact_desktop_core --> tact_host
    tact_desktop_core --> tact_catalog
    tact_desktop_core --> tact_protocol
    tact_desktop_core --> tact
    tact_ui --> tui
    tact_ui --> tact_llm
    tact_ui --> tact_protocol
    tui --> agent_tui_kit
    tui --> tact
    tui --> tact_llm
    tui --> tact_protocol
    agent_tui_kit --> tact_protocol
    tact --> tact_agent_api["tact_agent_api"]
    tact --> tact_agent_core["tact_agent_core"]
    tact --> tact_llm
    tact --> tact_protocol
    tact --> tool_refactor_macros
    tact_agent_sdk["tact_agent_sdk"] --> tact_agent_api["tact_agent_api"]
    tact_agent_sdk --> tact_agent_core["tact_agent_core"]
    tact_agent_core --> tact_agent_api
    tact_llm --> tact_agent_api
    tact_eval["tact_eval"] -->|agent-run| tact
    tact_eval -->|agent-run| tact_host
```

`tact_agent_api` defines ports; `tact_agent_core` runs the control loop; `tact`
implements the ports with product adapters and constructs `KernelDeps`.
`tact_agent_sdk` is an optional embedder-facing facade; the product does not
depend on it, so it cannot drag product or provider code into an SDK host.
"Plugin style" here means **constructor injection and static composition**:
capabilities implement traits and are wired once at the composition root. It
does **not** mean a runtime plugin trait, registry, plugin id, install lifecycle,
or dynamic loader.

SDK hosts provide a model adapter (for example by adding `tact_llm` to their own
crate), then compose optional tools and policies through `AgentBuilder`.
`AgentSession` owns one `AgentState`; the kernel stays stateless across
activations. The default transcript and usage sinks retain no durable rows;
hosts inject persistence when needed.

The provider SDK's stable path is `provider constructor -> ProviderBuilder ->
Provider: ModelPort`. Built-in constructors have endpoint defaults; an
explicit `base_url` changes the endpoint without changing policy. `build` is
synchronous and does not resolve refreshable credentials or perform network IO.
Streaming is lazy, cancellation-first, and single-terminal. Product turns keep
one immutable activation snapshot and use `Provider::with_session_id` for
subagents so a child never inherits the parent's session header.

Binaries:

| Binary | Source | Mode |
|---|---|---|
| `tact-ui` | `crates/tact-ui/` | Interactive TUI by default; `headless` subcommand for CI / non-interactive; `resume [SESSION_ID] [--last]` to continue a persisted session |
| `tact-acp` | `crates/tact-acp/` | ACP v2 agent over stdio; T3 Code launches it as a `Local command` provider |
| `tact-desktop` | `crates/desktop/` | Native GPUI desktop app; packaged for macOS, Windows, and Linux |

`tact-ui` crate layout: `main.rs` (dispatch), `interactive.rs`, `resume.rs`,
`headless.rs`, and the terminal-specific `headless_session.rs` test harness and
`sessions.rs` printer; the pre-TUI session chooser lives in
`crates/tui/src/session_picker.rs`. Shared session, driver, Goal, account,
permission, and input logic lives in `crates/tact_host`.

### The desktop's ACP transport

`tact-desktop` drives a session through the `HostBackend` trait, and that trait
has three implementations, chosen at runtime by `TACT_DESKTOP_ACP`:

| Value | Backend | Needs `tact-acp` binary |
|---|---|---|
| unset / `0` | In-process `HostSession` (default) | no |
| `1` | ACP agent on a loopback `Channel` (`acp_client`, `AcpTransport::InProcess`) | no |
| `subprocess` | ACP agent in a child process (`acp_client`, `AcpTransport::Subprocess`) | yes |

ACP does not require a subprocess: `agent-client-protocol`'s `Channel` is a
transport like `Stdio`, and `tact_acp::serve` takes any `ConnectTo` transport.
The loopback backend therefore runs the identical agent in this process, which
removes the packaging requirement and keeps crash exposure the same as the
default backend. The subprocess backend is the only one that buys isolation,
and the only one that can drive a non-Tact agent.

Both ACP backends live in one module (`acp_client.rs`). They were two files
that duplicated the transport setup, the update bridge and the pending-request
bookkeeping — including a request-id allocator that could hand out the same id
twice. `AcpTransport` names the one difference (where the ACP peer runs), and
`PendingGateRegistry` is now the single monotonic source of request ids, with
an answered permission/elicitation dropped when it is taken.

The ACP path exists for compatibility, not for features: an agent crash cannot
take the window with it, and the same code drives any ACP agent rather than
only Tact. Its cost is a vocabulary gap, because ACP is smaller than Tact's own
event set. `crates/desktop_core/src/acp_bridge.rs` is the inverse of the forward
mapping in `tact-acp`: it turns `session/update` traffic back into `AgentUpdate`
so the existing 2 400-line transcript reducer runs unchanged. Three families do
not round-trip and are documented at the top of that module — hook context and
hook status (no ACP update kind), `SurfaceSnapshot` readers such as `/stats` and
`/mcp list` (they arrive as notice text, and the transport answers with
`HostSendError::Unsupported` rather than a silent success), a subagent's
structured transcript (rebuilt by the reducer from the child's ordinary
stream), and per-model-call `TurnStats` (ACP has one foreground level, so the
activation is synthesized once per run). Extension management
is filesystem state rather than agent state, so `AcpHost` builds its own
`HostExtensionService` instead of asking the agent.

Both implementations pass the same `HostEvent` / `UserCommand` contract, so the
controller, reducer, snapshots, and GPUI shell are unaware of which one is live.
A packaged build ships `tact-acp` beside `tact-desktop`; when the sidecar is
missing the runtime flag selects nothing and the in-process host stays in charge.

Two protocol facts decide whether the ACP path is usable at all, and both are
the adapter's job rather than the controller's:

- **`HostEvent::Ready` after the handshake.** The controller keys "this session
  is usable" off that event: it re-applies the permission mode, syncs background
  tasks, publishes the extensions snapshot, and leaves `SessionPhase::Starting`.
  The ACP backends emit it once `initialize` answered and the session opened.
- **`TurnStats` before the first terminal.** Tact's vocabulary is edge-shaped
  (a run starts, then ends) while ACP reports a level (`running`, `idle`), so
  `acp_bridge` synthesizes the activation `TurnStats` with the run start.
  Without it the reducer drops the idle as an unmatched activation: assistant
  rows stay `Running` and the controller stays in `RunPhase::Streaming`, which
  blocks the prompt queue forever. An idle whose stop reason is `error` maps to
  `RunFailed` rather than `RunFinished`, so a failed turn is not reported as a
  success.

A command with no ACP representation (`/compact` from the desktop's own
composer, a Goal action, a reasoning-tier change) is answered with
`HostSendError::Unsupported` instead of `Ok(())`. The desktop then reports the
gap rather than claiming an operation it never sent.

`tact-acp` is a third frontend over `tact_host`, not a mode of the TUI. Each
ACP session owns one `HostSession`; a per-session actor turns `AgentUpdate`
into `session/update` notifications, maps `session/prompt` to
`UserCommand::SubmitTask` (or to a session action when the text is a `/name`
or `$skill` the adapter owns), routes Tact's permission prompt through
`session/request_permission`, and maps `Select` / `MultiSelect` questions to
form elicitation. The actor is the single writer of the per-session config
surface: model, permission mode, and thought level are applied only at a turn
boundary, because a `SetModel` queued behind a running turn would also park the
UI answers and cancellation that turn waits on. Permission mode is the
exception and is sent immediately: it does not reshape the running request, and
the gate re-reads it on every tool call, so the change applies to the next tool
the current turn dispatches. Client MCP servers are merged
into the session's own `.mcp.json` resolution, so a client that supplies a
stdio bridge gets its tools without any config write. ACP v2 is still a draft,
so the adapter pins `agent-client-protocol`'s `unstable_protocol_v2` feature and
advertises the session baseline plus commands, skills, image prompts, MCP
transports, and session deletion. The
baseline `capabilities.session` object is load-bearing rather than decorative:
v2 has no per-method flags for `session/list`/`resume`/`close`, so a client
only has them when that object is non-null. T3 reads it that way and gates both
its native-session list and resume-after-restart on it.

A prompt that arrives while a turn is running is routed as
`UserCommand::SteerTask` when the client declared `_meta.tact.steering` in
`initialize` (or identified itself as T3). The host places it in the active
turn's steer inbox, and the context policy injects it before the next model
request instead of opening another turn. Clients that did not declare steering
keep the queued-follow-up behavior. `initialize` advertises the same capability
in `agentCapabilities._meta.tact.steering`; the desktop's ACP host uses it to
enable the explicit Steer action, while unsupported agents fall back to the
Desktop queue.

The command surface includes Goal control (`/goal create|list|show|steer|pause|resume|cancel|accept|archive|unarchive`).
ACP has no Goal update, so Goal snapshots are projected as deduplicated notices
and a Goal activation owns the turn until the runner emits `TaskIdle`.
Compaction is advertised as `/compact-context` because T3 reserves the exact
`/compact` prompt; the adapter keeps that turn open across the bracketed
summarizer progress lines (an `Info` line starting with `[` is never an answer)
and settles it on the terminal `AgentUpdate::Compaction` state, so a vetoed or
failed compaction does not wait out the command timer. The summary request is
clamped to the model's output cap.

The adapter also uses ACP's native file and work surfaces: file tools report
`locations` and edit/write calls carry a renderable `Diff`; background tasks
become terminals plus `state_update.background` entries; detached subagents are
listed there too; compaction progress is a typed `compaction_update`; and
`session/resume` replays the durable transcript while `session/fork` copies it
into a new session. The task list owns the plan surface (`plan_update`), and an
emptied list sends `plan_removed` rather than an empty checklist, because a plan
update is a wholesale replacement.

Next-prompt suggestions use ACP's `prompt_suggestions_update`: after a
successful turn the host publishes a session-scoped list, and an empty list
withdraws it. The adapter forwards the update only to a client that advertised
`session.promptSuggestions` in `initialize`; a client that did not opt in never
sees it, while the in-process TUI receives it directly. Generation follows the
consumer too: a session with no consumer (headless observer, or an ACP client
that did not advertise the capability) skips producing suggestions entirely,
including the extra model call, while `prompt_suggestions_mode` controls the
cost for sessions that do have one. The list is not
transcript content — it is not persisted and `session/resume` does not replay
it — and a new prompt withdraws it before the turn starts. The desktop renders
chips above the composer, the TUI renders one dim line and accepts the first
with `Tab`, and `[agent].prompt_suggestions = false` turns the hint off for
both. The default `[agent].prompt_suggestions_mode = "model"` asks the same
provider/model to predict the user's likely next message from a bounded,
tool-content-free excerpt of recent conversation history, adding one bounded
call per successful turn; the reply is normalized and filtered to at most one
concise, user-voiced suggestion. A timeout, error, unparseable reply, or an
explicit NONE withdraws the list; the pure rules (`tact::suggest`) are used
only when `prompt_suggestions_mode = "rules"`, which skips the extra call but
fires only on an actionable artifact (a successful edit, a failed command, an
open task, or the active Goal's next unmet criterion), so a question-only turn
publishes an empty list rather than a generic "continue".

Two surfaces are withheld from clients that cannot render them, since a client
is free to show an unknown update as an error row rather than ignore it. T3
does exactly that: its ACP driver normalizes a fixed set of `sessionUpdate`
kinds and turns the rest into `Unsupported ACP update` tool cards. So a client
identifying itself as `t3-code` in `initialize.info` gets no child sessions — no
`subagent_update`, no `Session` tool-call reference, no child-session updates —
and its subagents keep the plain tool card. ACP has no capability bit for child
sessions, so the implementation name is the signal; remove the gate once T3
handles them for non-Claude drivers.

---

## 1. Module Architecture

```mermaid
flowchart TB
    subgraph bins["Binary entry points"]
        B1["tact-ui<br/>crates/tact-ui/"]
    end

    subgraph host["tact_host — frontend-neutral orchestration"]
        DRV["driver.rs<br/>event loop + CommandScheduler"]
        TURN["turn_runner.rs<br/>run_user_turn (shared with headless)"]
        GOAL["goal_coordinator.rs<br/>snapshots, reconcile, request_goal_stop"]
        DRV --> TURN
        DRV --> GOAL
    end

    subgraph kernel_contracts["tact_agent_api — neutral contracts"]
        API["AgentState / RunInput<br/>ModelPort / ToolPort / ToolGate<br/>ContextPolicy / TranscriptStore<br/>UsageSink / EventPort"]
    end

    subgraph kernel["tact_agent_core — bounded runtime"]
        K["AgentKernel::run / compact"]
        KD["KernelDeps<br/>required ports + ordered observers"]
        K --> KD
    end

    subgraph sdk["tact_agent_sdk — embedder facade"]
        S["AgentBuilder / Agent / AgentSession"]
        TS["ToolSet\nstatic ToolHandler composition"]
        TE["optional tracing wrappers"]
        S --> TS
        S --> TE
    end

    subgraph facade["tact — composition root + compatibility facade"]
        A["Agent + AgentRuntime<br/>public facade/state authority"]
        FS["FacadeStateGuard<br/>activation transfer/restore"]
        C["TactKernelComposition<br/>TactKernelComposition::new()"]
        CC["CancelController<br/>session token + ActivationCancel"]
        V["TactActivationView<br/>read-only LoopState"]
        A --> FS
        A --> CC
        FS --> C
        C --> K
        C --> V
    S --> K
    TE -. no global subscriber .-> S
    end

    subgraph adapters["tact/src/runtime — capability adapters"]
        MA["TactModelPort"]
        TA["TactToolPort"]
        GA["TactToolGate"]
        CA["TactContextPolicy + TactCompactor"]
        SA["SqliteTranscriptStore<br/>SqliteUsageSink<br/>Noop variants"]
        EB["TactEventBridge<br/>AgentEvent → AgentUpdate"]
    end

    subgraph submods["tact/src/ — product services"]
        TOOL["tool/<br/>Tool trait, ToolRouter, registry.rs, 40+ tools"]
        PERM["permission/<br/>CapabilityRisk, PermissionManager"]
        HOOK["hook/<br/>lifecycle hooks + shared queues"]
        MCP["mcp/<br/>PluginLoader, McpClient, McpCatalogHandle"]
        COMP["compact/<br/>compaction policy + state"]
        STORE["store/<br/>StoreRoot, Store, CollectionStore"]
        TASK["task/<br/>persistent task manager"]
        TEAM["team.rs<br/>teammate roster + inbox"]
        BG["background.rs<br/>async shell tasks"]
        MEM["memory/<br/>persistent user/project memory"]
        SKILL["skill/<br/>SKILL.md registry"]
        WT["worktree/<br/>git worktree lanes"]
        REC["recovery.rs<br/>transport/prompt-too-large recovery"]
        STATS["stats.rs<br/>session statistics"]
        CFG["config.rs<br/>CLI/TOML config"]
        PROMPT["prompt/<br/>system prompt templates"]
    end

    subgraph llm["tact_llm — provider implementation"]
        L["Anthropic / OpenAI / DeepSeek / Kimi<br/>ModelEvent streams"]
    end

    subgraph protocol["tact_protocol — host protocol"]
        UPD["AgentUpdate enum"]
        CMD["UserCommand enum"]
        STEP["PlanStep / StepResult"]
    end

    subgraph tui_crate["tui crate — Terminal UI"]
        T["lib.rs<br/>event loop"]
        TH["handlers/<br/>mode-specific key handling"]
        TR["render/<br/>app wrappers and prepare phases"]
        TS["widgets/state/app/<br/>App state"]
        TT["agent_tui_kit/theme.rs<br/>14 color themes"]
        TI18N["agent_tui_kit/i18n.rs<br/>EN / 中文"]
        TW["agent_tui_kit/render/<br/>pure panels and popups"]
    end

    B1 --> DRV
    DRV --> A
    DRV --> T
    T -- UserCommand --> DRV
    EB -- AgentUpdate --> UPD
    UPD -- update channel --> T

    API -. contracts .-> KD
    KD --> MA
    KD --> TA
    KD --> GA
    KD --> CA
    KD --> SA
    KD --> EB

    MA --> L
    L --> API
    TA --> TOOL
    TA --> MCP
    GA --> PERM
    GA --> HOOK
    CA --> COMP
    CA --> PROMPT
    SA --> STORE
    V --> HOOK
    V --> PERM

    TOOL --> TASK
    TOOL --> TEAM
    TOOL --> BG
    TOOL --> MEM
    TOOL --> SKILL
    TOOL --> WT
    TOOL --> STORE

    T --> TH
    T --> TR
    T --> TS
    TR --> TS
    TH --> TS
    TS --> TT
    TS --> TI18N
    TS --> TW
```

`AgentUpdate` is the host/TUI protocol, not a kernel type. Providers emit
`ModelEvent`; the kernel emits `AgentEvent`; `TactEventBridge` is the only
translation into `AgentUpdate`. The `tact-ui` driver owns `TaskComplete`.
Injected context and hosted provider activity stay on their typed non-user
channels and are never fabricated as a user turn or client tool call.
`tact_protocol::update_channel` separates bounded advisory progress from
reliable ordered terminal updates; the raw unbounded sender remains a
compatibility path for small embedders and tests.

---

## 2. Agent Task Execution Flow

The runtime no longer pre-generates a fixed JSON plan. `tact::Agent` is the
compatibility facade; each bounded activation enters the provider-neutral
kernel, which owns the streaming/tool loop over injected ports.

```mermaid
sequenceDiagram
    actor U as User
    participant TUI as TUI Module
    participant Driver as tact_host driver
    participant Facade as tact::Agent facade
    participant Compose as TactKernelComposition
    participant Kernel as AgentKernel
    participant Model as TactModelPort → LLM
    participant Gate as TactToolGate
    participant Tools as TactToolPort → native/MCP
    participant Bridge as TactEventBridge

    U ->> TUI: Enter task and press Enter
    TUI ->> Driver: UserCommand::SubmitTask
    Driver ->> Facade: push user message + agent_loop_detailed()
    Facade ->> Facade: ensure_session()<br/>load persisted history/cursor if needed
    Facade ->> Compose: construct adapters from current facade/shared state
    Compose -->> Facade: AgentKernel + shared context/compactor
    Facade ->> Facade: FacadeStateGuard::take()<br/>transfer transcript/cursor/sidecar

    loop Streaming conversation
        Kernel ->> Kernel: prepare context + refresh tools
        Kernel ->> Model: stream(ModelRequest)
        Model -->> Kernel: ModelEvent stream<br/>(Text, Thinking, ProviderActivity, Finished)
        Kernel ->> Bridge: AgentEvent
        Bridge -->> TUI: AgentUpdate<br/>(StreamChunk / ThinkingChunk / ModelInfo / …)

        alt StopReason is ToolUse
            loop For each ToolUse block
                Kernel ->> Gate: before(raw call, &dyn ToolResolver)
                Note over Gate: sensitive scan → hooks → re-resolve → reclassify<br/>permission/approval → final Allow
                Gate -->> Kernel: allowed resolved call
                Kernel ->> Tools: execute(final allowed call)
                Tools -->> Kernel: typed result + redacted progress
                Kernel ->> Gate: after(result)
                Kernel ->> Bridge: ToolStarted / ToolProgress / ToolFinished
                Bridge -->> TUI: StepAdded / StepStarted / ToolProgress / StepFinished
                Note over Kernel,Tools: denied or cancelled calls never reach ToolPort::execute
                Kernel ->> Kernel: group results in assistant source order
                Kernel ->> Kernel: commit assistant + grouped tool results
            end
        else Terminal stop
            Kernel ->> Kernel: finalize RunOutcome
            opt Goal final turn
                Kernel ->> Kernel: CompleteRun only when remaining_turns == Some(1)
            end
            opt Stream cancel
                Kernel ->> Kernel: emit one terminal cancellation outcome
            end
            opt Recovery
                Kernel ->> Kernel: bounded retry / compact / continuation
            end
            opt MCP changed
                Kernel ->> Tools: refresh before next model request
            end
            opt Background/subagent result
                Kernel ->> Kernel: append as non-user context at request boundary
            end
            opt Host yield / ask-user
                Kernel ->> Kernel: finish current wave, suppress later side effects
                Kernel ->> Bridge: RequestSelect / Info / terminal outcome
            end
        end
    end

    Kernel -->> Facade: RunOutcome
    Facade ->> Facade: restore complete facade state + map outcome
    Facade -->> Driver: AgentLoopOutcome
    Driver ->> Bridge: TaskComplete / TaskCancelled host update
    Bridge -->> TUI: terminal host update
    TUI ->> U: Show completion / statistics
```

The provider emits `ModelEvent`, the kernel emits `AgentEvent`, and only the
product-owned `TactEventBridge` emits `AgentUpdate`. `TaskComplete` remains
driver-owned.

Key `AgentUpdate` variants used today:

| Variant | Meaning |
|---|---|
| `PlanGenerated(Vec<PlanStep>)` | **Deprecated (0.19.0).** TUI handler retained; agent emits `StepAdded` / `StepStarted` instead. |
| `NeedApproval(...)` | **Deprecated (0.19.0).** TUI handler retained; agent uses `RequestSelect` instead. |
| `StepAdded(PlanStep)` | A new tool-use step is appended to the internal `app.plan.steps` store (`description` = `tool (arg_summary)`; full args in `PlanStep.args`). There is no dedicated plan panel; does not add a log line. |
| `StepStarted(usize, tool_id, tool_name, arg_summary)` | Step `idx` has begun; TUI renders a running tool block with truncated title args. |
| `ToolProgress { tool_id, chunks }` | Informational ordered stdout/stderr progress for an active tool. It does not close thinking/loading gates or finalize the step; unknown or late IDs are ignored. |
| `StepFinished(usize, tool_id, StepResult)` | Step succeeded — summary, detail, duration, optional `permission_label`, optional `arg_full` for popups. |
| `StepFailed(usize, tool_id, String)` | Step failed with error message. |
| `RequestSelect { prompt, options, respond }` | Ask the user to pick an option. |
| `StreamChunk(String)` | Streaming assistant text fragment. |
| `ThinkingChunk(Started \| Delta(String) \| Finished)` | Streaming reasoning lifecycle. |
| `ModelInfo(ModelCallParams)` | Model name, max tokens, thinking budget. |
| `TokenUsage { ... }` | Prompt/completion/cache token counts. |
| `Compaction(CompactionEvent)` | Typed compaction lifecycle: `Started` / `Completed` / `Failed` / `Cancelled`, carrying `kind`, the local `summary`, and the failure or cancellation `reason`. Emitted next to the plain `Info` lines, which stay for the TUI and the desktop. |
| `Balance(BalanceInfo)` | DeepSeek / Kimi account balance (where available). |
| `Info(String)` | Informational notice. |
| `TaskComplete(String)` | The entire task finished. |
| `Error(AgentErrorKind)` | Classified error. |

---

## 3. Permission System

Every tool call is classified by risk and checked against the active permission mode.
The mode is read at check time, not captured for the turn, so a mode change applied
while a turn is running governs the next tool that turn dispatches.

```mermaid
flowchart TD
    ToolCall["ToolUse { name, input }"] --> Guard["security::sensitive::Scanner<br/>(before hooks and modes)"]
    Guard -- "Credential tier" --> Refuse["Refuse<br/>(Auto mode and allow rules<br/>cannot reach it)"]
    Guard -- "Secret tier" --> Normalize
    Guard -- "no hit" --> Normalize

    Normalize["PermissionPolicy::resolve()"] --> Risk["CapabilityRisk:<br/>Read / Write / High"]

    Risk -- Read --> Allow["Allow immediately"]
    Risk --> Mode{"PermissionMode?"}

    Mode -- Plan --> Deny["Deny<br/>(write operations blocked)"]
    Mode -- Auto --> AutoCheck{"High risk?"}
    Mode -- Default --> DefaultCheck{"High risk?"}

    AutoCheck -- Yes --> Ask["Ask user"]
    AutoCheck -- No --> Allow

    DefaultCheck -- Yes --> AlwaysAllowed{"always_allowed_tools?"}
    DefaultCheck -- No --> AlwaysAllowed

    AlwaysAllowed -- Yes --> Allow
    AlwaysAllowed -- No --> Ask

    Ask --> UserChoice["TUI RequestSelect<br/>or non-interactive deny"]
    UserChoice -- Allow once --> Allow
    UserChoice -- Always allow --> Update["add to allowlist"]
    Update --> Allow
    UserChoice -- Deny --> Deny
```

| Mode | Behavior |
|---|---|
| `default` | Read-only tools allowed; writes ask once; high-risk asks until an explicit allow covers that exact tool and input. |
| `plan` | Read-only only; all writes denied (useful for review-first workflows). |
| `auto` | Every capability auto-approved, High included (matches `bypassPermissions`, not `acceptEdits`); the pre-`check` credential guard still refuses secret reads. |

Special cases:

- `read_file` and tools whose names start with `read`, `list`, `get`, `show`, `search`, `query`, `inspect`, or `find` are classified as `Read`.
- `spawn_subagent` is always `High` because it spawns a sub-agent with full filesystem/shell access.
- `bash` commands containing `rm -rf`, `sudo`, `shutdown`, or `reboot` are always `High`.
- Simple read-only bash commands (`ls`, `cat`, `git status`, etc.) are classified as `Read` — **unless** the command names a credential path, which is checked first. The safelist proves the program cannot write, not that its output is safe to publish: `cat ~/.ssh/id_ed25519` is provably read-only and reads a private key.
- Read tools whose **target** is sensitive escalate: `.env` is not `src/main.rs`. `PermissionPolicy::{ReadPath, WritePath, PatchPaths}` carry that, so the target — not just the verb — decides the risk.

Live and final result text is redacted in `TactToolPort`; hook-rewritten visible
output is redacted again in `TactToolGate` before it can reach the transcript or
host. The kernel never receives an unredacted hook rewrite. See
[Ch 10 §12](book/10_chapter_permission_zh.html#12-敏感路径与密钥脱敏).

---

## 4. Hook Engine

Hooks are registered on the `Agent`, but a kernel activation invokes them
through product-owned adapters with a borrowed, read-only
`TactActivationView` (`LoopState`), never `&mut Agent` or a writable transcript.
Tact maps fifteen lifecycle events; the full table is in
[Ch 9](book/09_chapter_hook_zh.html). The mutable ones:

| Hook type | When | Can mutate | Can veto |
|---|---|---|---|
| `SessionStart` | Once per session, on the first turn rather than at startup — after any pre-turn compaction, before that turn's user message; re-run with `source: "compact"` after a compaction | `&mut SessionStartContext` (appends injected context) | Yes — `Block` skips the turn (Codex `continue: false`) |
| `PreToolUse` | Before each tool execution | `ToolUse` input; appends injected context | Yes |
| `PostToolUse` | After each tool execution | `ToolResult` content; appends injected context | Yes |

A hook returns `HookControl::Continue` or `HookControl::Block(reason)`. The first `Block` short-circuits the chain.

---

## 5. MCP Integration

`tact` is a native MCP client. External tools are exposed as namespaced tool names.

```mermaid
flowchart LR
    Load["load_mcp_router()"] --> Scan["PluginLoader.scan()<br/>.claude-plugin/plugin.json"]
    Scan --> Connect["McpClient.connect()<br/>stdio transport via rmcp"]
    Connect --> Fetch["fetch_tools()"]
    Fetch --> Register["MCPToolRouter.register_client()"]
    Register --> Catalog["McpCatalogHandle<br/>one shared catalog authority"]

    Kernel["AgentKernel"] --> Refresh["TactToolPort.refresh()<br/>before every model request"]
    Refresh --> Catalog
    Refresh --> Snapshot["ToolSnapshot<br/>specs + generation"]

    Call["Kernel invokes ToolPort::execute<br/>mcp__<server>__<tool>"] --> Parse["TactToolPort validates + resolves"]
    Parse --> Route["MCPToolRouter.call()"]
    Route --> Client["McpClient.call_tool()"]
```

MCP tool naming convention: `mcp__<server_name>__<tool_name>`. Example: `mcp__filesystem__read_file`.
`ToolGate` sees only `&dyn ToolResolver`; approval cannot execute an MCP tool.
The kernel is the sole caller of `ToolPort::execute`.

---

## 5.5 System Prompt & Dynamic Context

The runtime builds the system prompt via `SystemPrompt` (Tera template in `crates/tact/src/prompt/`) plus injected blocks:

| Block | Source |
|---|---|
| Role / guidelines / constraints | Static template |
| Skills | `skill_registry.describe_available()` (name/description only; full body via `load_skill` or TUI `/skill`) |
| Memory | `~/.tact/projects/<repo>/memory/*.md` via `MemoryManager` (one directory per git repository, shared across its worktrees). Only `MEMORY.md` is injected; bodies via `load_memory` |
| CLAUDE.md | `~/.claude/CLAUDE.md`, project `CLAUDE.md`, optional subdir — **cached once per session** |
| AGENTS.md | project `AGENTS.md` (and cwd if it differs), injected via `additional` — **cached once per session** |
| Task planning | `TASK_PLANNING_GUIDANCE` (`crates/tact/src/task/mod.rs`) when `task_create` is in the tool set; subagents and custom toolsets do not get it |
| **Dynamic context** | `load_dynamic_context()` — date, workdir, model, platform, **Project structure** |

### Project structure snapshot

`load_dynamic_context()` calls `snapshot_dir(workdir, max_items)` once per session and caches the result in `AgentRuntime.cached_dir_snapshot` for stable KV-cache prefixes.

| Setting | Config key / CLI | Default | Description |
|---|---|---|---|
| Snapshot size | `agent.snapshot_max_items` / `--snapshot-max-items` | `120` | Max dirs in the snapshot (truncated after sort); payload dirs skipped, redundant `src/` lines folded |
| Walk depth | `4` | Max directory depth from project root |

Snapshot behavior (language-agnostic, works for any repo layout):

1. **Prune ignored dirs at traversal time** via `WalkDir::filter_entry` (`target`, `node_modules`, `.git`, dot-dirs except `.gitignore` / `.env.example`, etc.)
2. **Sort** by depth (shallow first), then directories before files, then path name
3. **Truncate** to `max_items`, then group by parent directory for display

`AGENTS.md` provides a stable hand-maintained crate map; the runtime snapshot supplements it with the current working tree.

For a curated map without scanning, prefer keeping `AGENTS.md` up to date — the snapshot is a best-effort overview, not a full tree listing.

---

## 6. Context Compaction

When the conversation approaches the model context window (`agent.model_context_window`, default **200_000 tokens**), `TactContextPolicy` proposes a typed compaction and the kernel owns the commit barrier:

1. Micro compaction replaces old tool-result blocks longer than 120 chars with a stub, keeping the 12 most recent results intact.
2. If auto compaction fires at 80% of the model window, the product policy summarizes a window-aware recent slice with bounded retries and response validation, rebuilds context as retained real-user turns plus a handoff summary, and validates the complete rebuilt request. The kernel persists the returned replacement through `TranscriptStore`; there is no adapter-side transcript write. ASCII is estimated at roughly four characters per token and non-ASCII at one character per token. Retained users are capped at 20k estimated tokens and reduced to reserve max output, system/tool/summary input, and 20% window headroom; oversized images become text omission markers rather than truncated base64.
3. For OpenAI `protocol = "responses"` providers this local summary path is **not** used: ordinary requests carry `context_management` with the resolved compact threshold, and `TactCompactor`/`TactModelPort` call the native `POST /responses/compact` endpoint, replacing the opaque protocol cursor (never the logical transcript). Endpoints without native compaction are unsupported — no local-summary fallback. See [Ch 5](./book/05_chapter_compact_zh.html).
4. Large successful native and MCP outputs are persisted to `<workdir>/.tact/tool-results/<tool_use_id>.txt` instead of being kept verbatim in context. Transcript and tool-result directories each retain the 100 newest files.

Every compaction announces itself with `AgentEvent::Compaction(Started)` and
reaches exactly one terminal state (`Completed`, `Failed`, or `Cancelled`) from
the kernel, not from its callers: the kernel is the only component that sees
both the context policy's outcome and the commit. Frontends that draw a progress
card follow that event (`AgentUpdate::Compaction`); the human `Info` lines are
still emitted for the TUI and the desktop. See
[docs/compaction.md § Lifecycle events](./docs/compaction.md#lifecycle-events).

The TUI bottom-bar row 2 shows the same window as a usage meter (`used / model_context_window`).

Recovery mechanisms inside `AgentKernel::run_inner`:

| Failure | Action |
|---|---|
| Prompt too long | Retry after a typed overflow compaction. There is no fixed retry counter: the loop re-runs until compaction succeeds (transcript replaced) or returns `Skipped`/fails, which surfaces as a model error. `RunOutcome.recovery.compact_attempts` records how many attempts happened. |
| Transient transport error | Exponential backoff retry. |
| `max_tokens` truncation with pending tools | Execute pending tools, then continue with a continuation prompt. |

Recovery counters are carried in `RunOutcome.recovery`; the facade copies them
into `AgentRuntime.recovery_state` before returning. Compaction calls and
transport retries do not consume main-loop turns; a context-overflow retry does.

---

## 7. Sub-agents, Team, Tasks, Worktrees

| Feature | Module | Description |
|---|---|---|
| `spawn_subagent` tool | `tool/subagent.rs` | Spawns an isolated sub-agent with a restricted toolset (`bash`, `read_file`, `write_file`, `edit_file`, `sleep`). |
| Persistent tasks | `task/` | `TaskManager` stores task records with status and dependency tracking under `.tact/tasks/`. |
| Teammates | `team.rs` | Named agents with roles and an inbox supporting point-to-point messages, broadcasts, `plan_approval`, and shutdown protocols. |
| Worktrees | `worktree/` | Git worktree isolation: `create`, `list`, `status`, `run`, `events`. Metadata stored under `.tact/worktrees/`. |
| Background tasks | `background.rs` | Async shell commands with polling via `background_run` / `check_background`. |
| Memory | `memory/` | One Markdown directory per git repository (`~/.tact/projects/<repo>/memory/`), files with YAML frontmatter (`user`, `feedback`, `project`, `reference`, `modified`). Only the `MEMORY.md` index is injected; bodies via `load_memory`. |
| Skills | `skill/` | `SKILL.md` under `<workdir>/.tact/skills/`, `~/.tact/skills/`, `~/.agents/skills/`, `.claude/skills/`, plus optional `[agent].skill_dirs`; **summaries** in the system prompt; full body via `load_skill` or TUI slash (`<skill>` wrap). |
| Durable goals | `goal/` | `GoalManager` + `GoalRunner` supervise cross-turn objectives with SQLite-persisted state, bounded activations (turn/tool/wall-clock budgets), lease fencing, evidence-based verification, and `/goal` commands. Tasks optionally link to a Goal via nullable `goal_id`. See [Ch 28](./book/28_chapter_goal_zh.html). |

---

## 8. TUI Render Layout

```mermaid
block-beta
    columns 1
    space
    block:status
        columns 1
        status_bar["Status Bar (height 1)<br/>Mode / focus / Status"]
    end
    block:main
        columns 1
        log["Log Panel (full width, single column)<br/>Streaming messages<br/>Tool blocks / thinking / code cards<br/>+ sticky strip: tasks / subagents / goals when visible"]
    end
    block:input
        columns 1
        input_box["Input Box (height 1–3 + border)<br/>Insert mode: task input<br/>Palette mode: /cmd"]
    end
    block:bottom
        columns 1
        bottom_bar["Bottom Bar (height 2)<br/>row 1: permission / cwd / uptime / task clock / branch / account<br/>row 2: model / out / think / ctx / cache / turns / timing"]
    end
    space

    style status_bar fill:#2e3440,color:#eceff4
    style log fill:#2e3440,color:#eceff4
    style input_box fill:#2e3440,color:#eceff4
    style bottom_bar fill:#2e3440,color:#eceff4
```

### Overlays (popup panels)

```mermaid
block-beta
    columns 1
    space
    block:overlay
        columns 1
        help["Help Panel<br/>Keyboard shortcuts reference"]
        history["History Panel<br/>Task history"]
        palette["Command Palette<br/>Filterable command list"]
        select["Select Popup<br/>Permission / user choice"]
        diff["Diff Popup<br/>File diff or inline command output"]
        code["Code Block Popup"]
        thinking["Thinking Popup"]
    end
    space

    style help fill:#1e1e28,color:#eceff4
    style history fill:#1e1e28,color:#eceff4
    style palette fill:#1e1e28,color:#eceff4
    style select fill:#1e1e28,color:#eceff4
    style diff fill:#1e1e28,color:#eceff4
    style code fill:#1e1e28,color:#eceff4
```

The TUI stores one `MainSurface` for the main-area owner and one
`OverlayPopup` for the popup route (`widgets/state/app/surface.rs`). Opening a
main surface performs keyboard/focus cleanup; opening an overlay clears
inactive payloads and stale pointer geometry. Overlay identity is deliberately
separate from payload storage: thinking/tool state keeps the payload beside the
renderer that owns it, while the route enum alone chooses close, scroll, copy,
and outside-click behavior. A scroll during the short owner-without-payload
transition is a no-op rather than a panic.

`agent_tui_kit::state::LogScroll` owns the log's derived caches. `LogGeneration`
keys logical/reverse indexes and `VisualCacheKey` adds width and theme for the
wrapped-line cache. The frame captures one `LogProjection` for card spans, turn
boundaries and folds; the host and renderer share it. A `FrameHitRegistry`
replaces the logical-row map and screen-space log actions together after frame
preparation, keeping drawing and pointer dispatch on the same geometry.

Chrome controls that are smaller than a surface live in `MouseState::chrome`
(`agent_tui_kit::state::ChromeHits`): the voice button, the pending `[Cancel]`,
the log's back-to-bottom pill, sticky tabs, and the subagent view's breadcrumb,
pill and block toggles. The table owns both the rectangles and the lifetime:
`clear_log` / `clear_subagent` retire the controls whose surface stopped drawing,
and the handler resolves a point through the table instead of testing each rect.
Lifetime matters as much as geometry — a page that replaces the Log never runs
the Log's renderer, so without the explicit clear its pill stayed clickable
underneath. See [`docs/tui_rendering.md`](./docs/tui_rendering.md) for the frame
pipeline.

## Desktop Session residence

A Session keeps running when another one takes the window, so its Host, queued
prompts, and undrained events have to survive a switch. Those pieces used to be
five fields on `DesktopActor`, and draining a parked Session moved each one
through the visible fields and back. `crates/desktop_core/src/session_residence.rs`
makes the pairing explicit:

| Type | Owns |
|---|---|
| `LiveSession` | the `HostBackend`, the pending `HostEvent`, the channel-closed flag, the prompt queue, the restore failure |
| `SessionUiState` | the desktop snapshot sections that belong to one Session |
| `ResidentSession` | both halves, so a switch moves one value |
| `SessionResidence` | the parked residents |
| `ClosingHosts` | the detached close tasks, grouped by project |
| `HostPool` | the warm pool, the detached closes, and the window's parked-drain flag |

`DesktopState` stores its active Session projection in the same
`SessionUiState` value that `ResidentSession` parks. The state type keeps
field-style access for existing callers, but `take_session_ui` /
`put_session_ui` now move that one value instead of rebuilding it from 13
flat fields. `ResidentSession::take` / `install` are the transfer seam, and
`drain_parked_events` exchanges residents rather than playing field-by-field
musical chairs.

`HostPool` is the only place that moves a resident between the window and the
pool. `leave` decides park-versus-close, `adopt` bumps the epoch, installs the
resident, selects the Session and normalizes a finished phase, `evict_idle`
closes the oldest idle Host beyond the cap, and `close_all` / `close_project`
wait for both the parked residents and the matching detached closes.
`DesktopActor` keeps the visible `LiveSession` it drives and delegates the
rest. The parked-drain flag lives with the pool too, so the "the window's
fields currently hold a parked resident" invariant cannot be read from a
separate field.

`ParkedSession::is_idle` is the eviction rule. A queued prompt, pending gate,
undrained event, live `RunPhase`, or transitional `SessionPhase` keeps the Host
warm; a Host that never reached `Ready` is closed instead of parked, because it
is still inside `bootstrap_session` and could not become usable anyway.

Reader payloads are projections, not actor state. `crates/desktop_core/src/reader.rs`
builds every `ReaderRequest` (`reader_request`) and the whole-transcript
markdown (`transcript_markdown`) from a `&DesktopState`; `help_reader` stays
public because the off-screen harness renders it without an actor. The actor
methods delegate, so the row/surface lookup, status wording, and empty-state
copy can be tested with a seeded state instead of a running host.

---

## Desktop Trajectory surface

`crates/desktop/src/ui/trajectory_pane.rs` owns the Trajectory projection cache,
query/selection state, ledger rows, overview plot, detail pane, summary and
stats presentation. `DesktopRoot` keeps GPUI entity wiring (search input,
scroller, track geometry), transcript/session composition, and intent callbacks.
This seam moves the page's rendering and state decisions together without
making the pure surface depend on session orchestration; the other desktop
surfaces remain progressively extracted from the root.

## Desktop surface extraction

Desktop surfaces are extracted the same way: a module owns the decisions a
surface makes and the styling that serves them; `DesktopRoot` keeps the entities
it alone owns (child views, input handles) and the intents they emit. Extracted
so far: `ui::trajectory_pane`, `ui::trajectory`, `ui::command_center`,
`ui::extensions`, and the row caches behind the transcript in
`ui::transcript_cache`.

`ui::transcript_cache` keeps what a row entity needs to outlive a frame: the
row views, assistant selection surfaces, dirty rows, expanded thinking cards,
and the recent-Session order. The shell still creates GPUI entities because
that needs `Context<DesktopRoot>`, but it no longer decides *which* cached
entity survives: `touch_session` evicts the oldest Session's rows, selections,
and thinking state as one unit, `retain_live_rows` drops rows that left the
transcript, and `mark_dirty` / `clear_dirty` bound an update to one frame. The
module is pure data plus those invariants, so the Session-switch cache tests no
longer need a whole shell render to prove a row was reused or evicted.

`ui::command_center` is the shape new extractions follow. The dialog used to be
one 218-line `match` arm in `root.rs` that interleaved three conditional
decisions (compact viewport, caption copy, key hints) with GPUI styling. The
module now exposes `is_compact`, `caption`, `hints`, `width`, `summary` and a
`CommandCenterScene` for `render`; each of the first five is a pure function
that a test pins without a rendering context. The root arm resolves the scene
and paints it, so a change to the copy or the breakpoint has exactly one home.

`ui::extensions` owns the search behavior shared by the Extensions popover,
Skills suggestion list, and manager table. It ranks MCP servers, prompts,
skills, plugins, marketplaces, and hooks through one fuzzy-search rule, then
projects manager rows with their stable action ids and localized status cells.
`DesktopRoot` supplies GPUI rendering and binds the action id back to an
intent; it no longer reimplements filtering and ranking for each list.

The same rule retires duplicates rather than just moving them: `root.rs` used to
carry its own "how long ago" formatter for the session manager's timestamp
column while the rail used `ui::session_rail::relative_time`, and the two
disagreed on the newest bucket. Both now call the one formatter, and a test
asserts the root does not grow a second copy.

`ui::session_rail` also owns the count's wording (`message_count_label`). The
rail writes it inside the detail sentence; the manager keeps it in a fixed 56px
column so the numbers line up. That difference in *room* is a parameter
(`MessageCountForm::Sentence` vs `::Column`), not a second string: the two
surfaces previously disagreed on the unit itself (`messages` vs `msgs`).

The rail's list build is the deepest extraction so far: `session_rail::sections`
takes a `RailLists` view (sessions, projects, active id, collapsed set, language)
and returns the `Vec<SidebarSection>`. It was a 195-line method on `DesktopRoot`,
so the only way to check "a pinned session leaves its project block" was to
render the whole shell. The shell now keeps just the entity write-back
(`nav.set_sections`). Its heading words (`labels`), title fallback
(`session_title_label`), avatar initials (`project_initials`) and project label
(`project_identity_label`) moved with it, which retired the shell's copies of
all four.

The rail also owns the *encoding* of its blocks, not just their content.
`project_section_id` / `project_of_section` / `PINNED_SECTION_ID` live beside
`sections` because the rail writes those ids and the shell used to re-parse them
with its own `strip_prefix` literal — one format, two files, and the quiet
failure mode was "collapsing a project does nothing".

`short_session_id` / `short_session_badge` are the same story in miniature:
three surfaces sliced a session id to its last dash segment's first four
characters, two upper-casing and one not, so the same session read `session
8f2a` in the title bar and `8F2A` in the transcript header. Casing stays a
caller decision; the segment does not. The slice is also `chars().take(4)`
rather than `&s[..4]` — the byte slice panics on a multibyte id.

Values that look like constants drift the same way. `"Lilex"` was spelled inline
56 times in `root.rs` plus 16 in `ui/` while every other module used
`cx.theme().mono_font_family`; `"SF Pro Display"` six more times. A
user-configurable face would have changed one path and silently left the rest.
`theme::MONO_FONT_FAMILY` / `DISPLAY_FONT_FAMILY` are now the only spellings, and
`font_literals_live_only_in_this_module` fails if either reappears at a render
site.

The same drift shows up in copy, not just in formatting. An inline
`match language { En => "…", Zh => "…" }` whose English half already exists in
the catalog is a second copy of a string the catalog owns, and the two diverge
silently. Seven had: the always-on footer re-spelled "Running · Esc interrupts",
the inspector re-spelled "Main agent" and "turns", the MCP prompt buttons
re-spelled "Run", the rail search placeholder re-spelled "Find a session", and
`ui::transcript_row` re-spelled "Plan" beside `TextKey::PermissionPlan`. They
now call `TextKey`, and
`i18n::tests::no_inline_translation_duplicates_a_catalog_value` scans the shell
files (`root.rs` plus the `ui/` modules that render transcript and rail rows)
for the pattern and fails naming file, line and key. The language picker stays
inline on purpose: it names each language in itself (`English` / `中文`), which
is not the catalog's `英文`.

The manager, extensions, and settings surfaces now follow the same rule for
their row data. `ui::session_manager` exposes `project_filters` for the project
column and `session_rows` for headings and session rows, so counts, collapse,
title fallback, branch subtitle, relative time, and the lock/current/resumable
states are one tested decision instead of shell code. `ui::extensions` owns the
surface's `enabled_count`, tab labels, kicker/title, empty and footer copy, and
the manager table's `TableLabels`. `ui::settings` owns `display_value`,
`choices`, and `mode_label`, so a setting row's text is a pure function of the
snapshot. `DesktopRoot` still creates the GPUI entities and binds intents, but
the surfaces' wording and row composition no longer live in `root.rs`.

---

## 9. Event Loop Flow

```mermaid
flowchart TD
    Start([Start TUI]) --> Init["enable_raw_mode<br/>EnterAlternateScreen<br/>EnableMouseCapture"]
    Init --> InitApp["Initialize App state"]
    InitApp --> LoopStart{Main loop}

    LoopStart --> DrainAgent["try_recv()<br/>Consume Agent updates"]
    DrainAgent --> DirtyCheck{dirty or Done?}
    DirtyCheck -- No --> WaitEvent
    DirtyCheck -- Yes --> Draw["terminal.draw()<br/>Render status / main / input / bottom bars<br/>Render palette / select popups if active"]
    Draw --> ResetDirty["dirty = false"]
    ResetDirty --> Timers["Handle Done→Idle timeout<br/>Handle flash_msg timeout"]

    Timers --> WaitEvent["tokio::select:<br/>recv event_rx / recv agent_rx / sleep idle_ms"]
    WaitEvent -- Agent update --> DrainAgent
    WaitEvent -- Terminal event --> HandleEvent["Handle Key / Mouse / Resize"]

    HandleEvent --> KeyCheck{Key type?}
    KeyCheck -- "Ctrl+C" --> SetQuit["should_quit = true"]
    KeyCheck -- "Ctrl+H" --> ToggleHist["toggle_page(History)"]
    KeyCheck -- "Ctrl+T" --> ToggleTheme["toggle_theme()"]
    KeyCheck -- "Ctrl+L" --> ToggleLang["toggle_language()"]
    KeyCheck -- "Ctrl+?" --> ToggleHelp["toggle_page(Help)"]
    KeyCheck -- "Regular key" --> ModeDispatch["Dispatch by input_mode"]

    ModeDispatch --> Normal["handle_normal_mode()"]
    ModeDispatch --> Insert["handle_insert_mode()"]
    ModeDispatch --> Command["handle_palette_mode()"]
    ModeDispatch --> Select["handle_select_mode()"]
    ModeDispatch --> FilePicker["handle_file_picker_mode()"]

    HandleEvent --> Mouse["Mouse event:<br/>scroll wheel / click / drag select"]
    HandleEvent --> Resize["Resize event:<br/>recalculate layout"]

    SetQuit --> QuitCheck{should_quit?}
    ToggleHist --> QuitCheck
    ToggleTheme --> QuitCheck
    ToggleLang --> QuitCheck
    ToggleHelp --> QuitCheck
    Normal --> QuitCheck
    Insert --> QuitCheck
    Command --> QuitCheck
    Select --> QuitCheck
    FilePicker --> QuitCheck
    Mouse --> QuitCheck
    Resize --> QuitCheck

    QuitCheck -- "No" --> LoopStart
    QuitCheck -- "Yes" --> Cleanup["disable_raw_mode<br/>LeaveAlternateScreen"]
    Cleanup --> End([Exit])
```

### Normal-mode shortcuts

| Key | Action |
|---|---|
| `j` / `k` | Scroll log. |
| `g` / `G` | Jump to top / bottom of log. |
| `i` / `Enter` | Enter insert mode. |
| `/` | Open command palette. |
| `y` | Copy selection / last message / approve if waiting. |
| `Y` | Copy last code block. |
| `V` | Open closest code-block popup. |
| `t` | Open closest thinking popup. |
| `c` | Cancel current task. |
| `q` | Quit. |
| `Esc` | Reject approval / clear selection. |

### Global shortcuts (any mode)

| Key | Action |
|---|---|
| `Ctrl+C` | Quit. |
| `Ctrl+H` | Toggle history overlay. |
| `Ctrl+T` | Toggle theme. |
| `Ctrl+L` | Toggle language (EN / 中文). |
| `Ctrl+?` | Toggle help overlay. |

---

## 10. Channel Communication Architecture

```mermaid
flowchart LR
    subgraph Channels["Tokio Unbounded MPSC Channels"]
        direction LR
        TX1["ui_tx<br/>(UnboundedSender&lt;AgentUpdate&gt;)"]
        RX1["agent_rx<br/>(UnboundedReceiver&lt;AgentUpdate&gt;)"]
        TX2["user_cmd_tx<br/>(UnboundedSender&lt;UserCommand&gt;)"]
        RX2["cmd_rx<br/>(UnboundedReceiver&lt;UserCommand&gt;)"]
    end

    subgraph RuntimeTask["Driver/runtime task"]
        D["tact_host driver"]
        A["Agent facade activation"]
        K["AgentKernel"]
        B["TactEventBridge"]
        D --> A
        A --> K
        K --> B
    end

    subgraph MainThread["TUI task"]
        TUI["App event loop"]
    end

    B -- "Send AgentUpdate" --> TX1
    TX1 -- "AgentUpdate" --> RX1
    RX1 --> TUI

    TUI -- "Send user commands" --> TX2
    TX2 -- "UserCommand" --> RX2
    RX2 --> D

    style TX1 fill:#bf616a,color:#eceff4
    style RX1 fill:#bf616a,color:#eceff4
    style TX2 fill:#a3be8c,color:#2e3440
    style RX2 fill:#a3be8c,color:#2e3440
```

`UserCommand` variants:

| Variant | Meaning |
|---|---|
| `SubmitTask(String)` | Submit a new natural-language task. |
| `Cancel` | Cancel the current task. |
| `QueryBalance` | Query DeepSeek / Kimi account balance. |

---

## 11. Sandbox Safe Path Resolution

The runtime uses `resolve_safe_path(work_dir, path, allow_missing)` in `crates/tact/src/tool/path.rs`.

```mermaid
flowchart TD
    Input["resolve_safe_path(work_dir, path, allow_missing)"] --> CanonWork["work_dir.canonicalize()"]
    CanonWork --> Join["candidate = work_dir.join(path)"]

    Join --> Exists{"candidate.exists() OR<br/>!allow_missing?"}
    Exists -- Yes --> CanonCan["candidate.canonicalize()"]
    Exists -- No --> Parent["parent = candidate.parent()"]
    Parent --> CanonParent["parent.canonicalize()"]
    CanonParent --> PrefixParent{"parent starts_with work_dir?"}
    PrefixParent -- No --> Err1["Return error:<br/>Path escapes workspace"]
    PrefixParent -- Yes --> JoinName["parent.join(file_name)"]

    CanonCan --> PrefixFull{"full starts_with work_dir?"}
    JoinName --> PrefixFull

    PrefixFull -- No --> Err2["Return error:<br/>Path escapes workspace"]
    PrefixFull -- Yes --> Return["Return safe PathBuf"]

    Err1 --> End([End])
    Err2 --> End
    Return --> End
```

This guard is unrelated to the OS-level **execution** sandbox (bubblewrap) of
[Bash Sandbox](./book/27_chapter_sandbox_zh.html): `resolve_safe_path` bounds the
in-process file tools' *paths*, while the execution sandbox bounds what an
approved `bash` command can *reach* (`crates/tact/src/sandbox/`).

---

## 12. Configuration Loading Order

`tact::config::init()` merges configuration from (highest priority first):

1. CLI arguments (`--model`, `--permission-mode`, positional prompt, etc.).
2. TOML config files: `<project>/.tact/config.toml`, `<project>/config.toml`, `~/.tact/config.toml`, or `--config`.

Resolved settings are stored in a process-global `ResolvedConfig` (via `config::install()`) and accessed at runtime through `config::settings()`. LLM provider credentials are passed to `tact_llm::init_provider()` at startup.

LLM provider selection (set in `[llm]` or via CLI):

| `provider` | Required fields |
|---|---|
| `anthropic` | `api_key`, `base_url` |
| `openai` | `api_key`; optional `base_url` (defaults to OpenAI) |
| `kimi` | `api_key`; optional `base_url` (defaults to Kimi Code API) |

---

## 13. `#[tool]` Proc Macro & Self-Described Native Tools

The `tool_refactor_macros` crate provides the `#[tool]` attribute macro. Starting from Task 5 of the
tool-metadata-refactor, the macro uses the bare form (no `name`/`description` arguments).

Each native tool handler declares a sibling `UPPER_SNAKE_HANDLER_METADATA` constant of type
`ToolMetadata`, which the proc macro references via `&#metadata_ident` in the generated `Tool` impl.

### Metadata flow

```
LLM name → ToolRouter::resolve → RegisteredTool(handler + ToolMetadata)
          → permission/resource/presentation/output policies
          → ToolCallResult(content + typed effects)
```

- **External names** remain stable strings used for LLM-facing tool specs and
  `always_allowed_tools` entries. Rust enum variant names are never serialized.
- **Kernel contract**: `ToolDescriptor` carries a typed `ToolPolicy` (risk,
  permission prompt, sensitive match, redaction target, argument summary, and
  presentation). The tool adapter builds it once; the gate and event bridge read
  fields instead of re-parsing JSON. `metadata` remains an opaque SDK extension
  bag.
- **Permission** is derived from `PermissionPolicy` (Read/Write/High/ShellCommand).
- **Resources** come from `ResourcePolicy` (ReadPath/WritePath/Barrier/SharedState/PatchFiles).
- **Presentation** converts to protocol `ToolPresentationInfo` via `ToolPresentation::to_protocol()`.
- **Output policy** (`PersistLargeOutput` / `KeepInline`) controls post-execution persistence.
- **Argument summaries** use `ArgumentSummaryPolicy` for tool-card formatting.
- **Tool effects** are typed (`ToolEffect::CompactHistory { focus }`) and applied only on success.
- **MCP tools** are parsed at the adapter boundary (`mcp__{server}__{tool}`) and receive
  conservative generic defaults for presentation, resources, and permission.
- **Unknown tools** fail closed before execution — no native privileges leak through.

Handlers can be either:

- **Pure functions**: arguments are plain types, wrapped into a generated input struct.
- **Stateful handlers**: first argument is `ToolContext`, followed by a single deserializable input struct.

---

## 14. What Changed Since the Original Architecture

If you are reading older branches or notes, the following major evolutions have happened:

- The plan-then-execute model (`generate_plan()` → sequential `execute_step()`) was first replaced by a streaming facade loop, then by the bounded `tact_agent_core::AgentKernel`; `tact::Agent` remains the compatibility facade.
- Neutral contracts live in `tact_agent_api`; provider adapters implement `ModelPort`; product adapters in `crates/tact/src/runtime/` implement tool, gate, context, transcript, usage, and event ports.
- **`/stats` accounting sits at the ports, not in the loop.** The kernel
  reports `AgentEvent::Usage` (tokens only) and `ToolFinished`; request and
  response bodies, thinking blocks, and per-call wall time exist only where the
  bodies meet. `runtime::model_adapter::StatsModelPort` wraps the model port for
  the LLM half and `TactEventBridge::record_tool` counts the tool half, so every
  call is counted exactly once regardless of which kernel path ran it.
- The activation selector, `agent/tool_dispatch.rs`, legacy stream/compaction helpers, and `LegacyModelBridge` were deleted after parity. `tool_schedule.rs` retains only the product `ToolResources` contract and `LoopState` is a read-only activation view.
- Business tools live in `crates/tact/src/tool/`; the legacy `crates/tools` Sandbox crate was removed.
- The runtime gained native support for MCP, hooks, permissions, context compaction, recovery, sub-agents, teammates, worktrees, memory, and skills.
- `tact_protocol::Agent` is legacy code and is no longer used by the main binaries.
- The TUI gained streaming output, diff/code/thinking popups, a command palette, mouse support, themes, and internationalization.
- **Tool log blocks** — 3-tier layout (title + meta + detail card), concurrent active tools, live running elapsed time, and a fixed five-row live tail for active `bash` calls. Progress is keyed by `tool_id`; stderr uses warning styling, active output opens in the detail popup, and updates preserve bottom pinning or an explicit visual scroll position (`log_scroll.visual_top`).
- **CLI / host split** — `tact_host` owns UI-independent session, command,
  Goal, account, permission, and input services. `tact-ui` is a terminal
  adapter (plus `headless`) over that host; desktop hosts can reuse
  `tact_host` without depending on `tui`.
- **Popups / code cards** — modal popups render without drop shadow; code block titles use plain language labels (no emoji icons).
- **Session store** — SQLite at `<workdir>/.tact/tact.db`; token usage rows optionally store serialized LLM `request_body` for debugging.
- **Dynamic context** — Project structure snapshot with pruned walk, default 80 items, session-cached for KV stability.
- **Bottom bar Cost timer** — retains last prompt duration until the next submission.

---

## 15. Related Documents

| Document | Focus |
|---|---|
| [`docs/README.md`](./docs/README.md) | Documentation map and ownership rules. |
| [`docs/state_machines.md`](./docs/state_machines.md) | Current state enums and transition owners across the runtime and both frontends. |
| [`docs/tui_rendering.md`](./docs/tui_rendering.md) | TUI and `agent_tui_kit` rendering split, frame flow, caches, and popup ownership. |
| [`docs/tool_rendering.md`](./docs/tool_rendering.md) | Tool cards, grouped tools, live output, detail popups, and click targets. |
| [`docs/compaction.md`](./docs/compaction.md) | Context compaction behavior and tuning. |
| [`docs/parallel_tool_execution.md`](./docs/parallel_tool_execution.md) | Tool resource conflicts and wave scheduling. |
| [`docs/token_usage_schema.md`](./docs/token_usage_schema.md) | SQLite `token_usages` schema, cache metrics, `request_body` debug column. |
| [`book/29_chapter_eval_zh.html`](./book/29_chapter_eval_zh.html) | Agent evaluation: case suites, the two runners, grading, and report comparability. |
