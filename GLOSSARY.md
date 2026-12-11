# Tact

Tact is an interactive and autonomous coding-agent platform composed of a provider-neutral kernel, a UI-independent host, and multiple frontends (TUI, Desktop, ACP, and Headless CLI).

## Language

### Runtime & Execution

**Session**:
A persistent, workspace-scoped conversation with an agent, owning its transcript, configuration overrides, and active or parked run state.
_Avoid_: Thread, chat, window

**Activation**:
One bounded execution of the agent kernel over a session snapshot, from model dispatch to a single terminal outcome.
_Avoid_: Cycle, pass, invocation

**Turn**:
One user-initiated interaction from prompt submission through tool calls, empty-turn retries, and hook continuations until the session settles idle or fails.
_Avoid_: Round, exchange, message pair

**Goal**:
A durable, workspace-scoped objective executed autonomously across multiple turns with evidence-based verification and explicit pause, steer, resume, cancel, or accept transitions.
_Avoid_: Job, mission, workflow

**Host**:
The UI-independent session owner that schedules commands, coordinates Goals, enforces permissions, and executes turns on behalf of any frontend.
_Avoid_: Backend, server, daemon

**Frontend**:
A user- or protocol-facing shell (TUI, Desktop, ACP, or Headless CLI) that sends commands or intents to a Host and renders its updates or snapshots.
_Avoid_: Client, app, UI layer

### Presentation & Inspection

**Tool Card**:
The rendered representation of a tool call or subagent run in a session log, pairing its live or finished summary with interactive actions.
_Avoid_: Tool widget, tool block, chip

**Activity Region**:
A contiguous span of assistant thinking, narration, and tool calls within one turn that folds or expands together.
_Avoid_: Tool group, thinking group, fold span

**Surface**:
A mutually exclusive primary view in a frontend (such as Session Log, Trajectory, Subagent View, History, or Help).
_Avoid_: Page, tab, screen, panel

**Overlay**:
A modal view stacked above the active Surface (such as Diff, Thinking, Code, Mermaid, Task DAG, Markdown reader, or Command Center) that captures input until dismissed.
_Avoid_: Popup, modal, dialog, drawer

**Trajectory**:
A chronological, lane-grouped record of turns, tool calls, subagents, compaction, and hook activity for inspecting how a session unfolded.
_Avoid_: Trace, timeline, audit log
