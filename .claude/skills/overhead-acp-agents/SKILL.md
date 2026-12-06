---
name: overhead-acp-agents
description: How overhead talks to agents over ACP (Agent Client Protocol) — the adapter setup, v1 vs v2 (acp-v2 feature), how canvas branches map to ACP sessions/forks/cursors/resume, permission modes, cost reporting, the app-hosted MCP tools (verdicts, board tools, the outside-agent bridge), the metadata model, and the protocol gotchas we found live. Use when touching acp.rs, backend.rs, agent-facing commands/updates, the adapter script, or when debugging agent behavior.
---

# Agents over ACP

The app is an ACP *client*; agents are external processes speaking JSON-RPC
over stdio. Code: `crates/overhead_app/src/acp.rs` (`AcpBackend`, v1 path,
`mod v2` behind `--features acp-v2`), `backend.rs` (`AgentBackend`,
`AgentCommand`, `MockBackend`).

## Hard rules

- **The adapter.** The Claude side is the prebuilt, standalone
  `claude-agent-acp` binary (Bun-compiled, from
  github.com/agentclientprotocol/claude-agent-acp releases), fetched by
  `scripts/fetch-claude-acp.sh` with pinned version + per-platform sha256.
  The planned replacement is our own Rust adapter around the native `claude`
  CLI (see NOTES.md follow-ups).
- **Never inherit the user's permission mode.** Every new, forked or resumed
  session gets our mode (Settings → Agents → Permissions, default Auto)
  and model applied. The user's own Claude settings may say
  `defaultMode: "auto"`, which would run tools without asking.
- **Pin protocol crates exactly** (`agent-client-protocol = "=5.5.1"`); fork
  and cursors are unstable features.

## Process model

One agent process hosts every session. `AcpBackend::spawn` starts a thread
that runs the connection under `futures::executor::block_on` (the crate is
runtime-agnostic; no tokio). The UI talks to it via channels: `AgentCommand`
in (each becomes `cx.spawn` task so many branches stream at once),
`AgentUpdate` out (workspace polls every 90ms and applies to the board).
`BackendStatus` (Starting / Ready{name} / Failed) shows in the status bar.

Agent discovery (`acp::resolve_agent`): `$OVERHEAD_AGENT` → the Settings choice
→ `claude-agent-acp` on PATH (or /opt/homebrew/bin, /usr/local/bin,
~/.local/bin). Nothing is bundled (2026-11-29): CI sets `OVERHEAD_TEST_AGENT`
from the fetch script, and `scripts/with-ollama.sh` sets `OVERHEAD_AGENT` to
it when no agent is chosen. Sets
`CLAUDE_CODE_EXECUTABLE` to the installed `claude` when found.

## How the canvas maps to ACP

| Canvas | ACP |
|---|---|
| a branch (`ReasoningNode`) | one ACP session; id stored as `node.agent_session` (persisted) |
| new session (⌘N) | `session/new { cwd: worktree }` → configure mode+model → `session/prompt` |
| reply | `session/prompt` on the branch's session (resuming it first if dormant) |
| fork with prompt / explore / reply to a forked branch | `session/fork` of the board-supplied source, then prompt |
| branch before a message | `session/fork { cursorId }` (v2 only announces cursors) |
| interrupt / losing sibling | `session/cancel` |
| permission card | `session/request_permission` held until the user picks an option |
| after restart | `AgentCommand::Attach` registers dormant sessions; first use → `session/resume` |
| idle (`agent_sleep_after_min`, default 10) | `AgentCommand::Sleep`: `session/close` (the `claude` process exits, ~300 MB) and the session goes dormant as after a restart. Only when `Board::can_sleep` (nothing running/blocked/asking, no background tasks or subagents, not in a running loop). Any later revision change wakes eligibility again |
| delete session | cancel + `session/close` for all its branches |

Forks carry `source: (agent_session, Option<cursor>)` from the board
(`Board::fork_source`), so prefixes left by a split (`agent_cursor`) and
not-yet-resumed branches can be forked.

## v1 vs v2 (`--features acp-v2`)

With the feature, the backend initializes with protocol v2 and falls back to
v1 if the agent doesn't advertise v2 sessions. Differences that matter:

- **Prompt response = accepted** (and returns the user message id). The turn
  ends with `state_update: idle { stopReason }`. Only honor an idle for a turn
  you saw become active — idles can be stale.
- **Cursors:** the Claude adapter sends `user_message { messageId }` then
  `cursor_update "before:<messageId>"`; v1 never sends cursors.
- **Snapshots:** `agent_message`/`agent_thought` replace streamed text for that
  message id (`AgentUpdate::Replace`).
- **No session modes:** mode is the `mode` config option (same ids:
  `default`, `acceptEdits`, `plan`, `auto`); model is the `model` option.
- **Resume replays history:** drop updates for a target while its
  `session/resume` is in flight (`Shared::replaying`).
- v1 and v2 schema types are distinct (`SessionId`, `CursorId`,
  `AbsolutePath` is `#[non_exhaustive]` → `AbsolutePath::new`); convert via the
  shared `Arc<str>`.

## Findings from live probes (don't relearn these)

- Usage `cost` is a running total **per agent process**; it restarts at zero
  on resume. The board accumulates increases and treats a drop as a restart.
- Base context is ~20k tokens (user plugins/skills/CLAUDE.md), so even tiny
  turns cost a few cents on Opus; use Sonnet for testing.
- The user's `rtk` hook rewrites shell commands, so permission titles may
  show `rtk …` — that's not us.
- Agents auto-title sessions (`session_info_update`); only the trunk's title
  renames the session.
- AskUserQuestion only works if the client declares `elicitation.form`
  (else the adapter disables the tool); answers go back as
  `CreateElicitationResponse` built in `forms.rs` (JSON, shared by v1/v2).
- Hook output reaches clients only as `notice` updates (hook `systemMessage`,
  "Stop says: …"); to test, put a Stop hook in the scratch repo's
  `.claude/settings.json` that echoes `{"systemMessage": "…"}`.
- Unknown session ids in notifications (e.g. subagents we haven't opted into)
  must be ignored, never panic.

## App-hosted MCP tools (MCP over ACP)

- Loop judges get the app's `overhead` MCP server (`app_tools.rs`:
  `submit_verdict`, plus the board tools below when enabled). It's declared as `McpServer::Acp { name, server_id }` on
  `session/new` / `session/fork` when `AgentDefaults.verdict_tool` is set and
  the agent advertised `mcp_capabilities.acp` (crate feature
  `unstable_mcp_over_acp`). The agent sends `mcp/message` requests back to
  us; `Shared::on_mcp_message` answers them and turns a valid call into
  `AgentUpdate::Verdict`. Both transports (`Shared::offer_app_server` /
  `handle_mcp` / `is_app_tool` are shared; v2's capability is at
  `capabilities.session.mcp.acp`).
- claude-agent-acp bridges the server to a local HTTP endpoint that speaks
  **stateless MCP `2026-07-28` only**: no `initialize`, the handshake is
  `server/discover` (`{supportedVersions, capabilities}`), and every request
  carries `_meta["io.modelcontextprotocol/protocolVersion"]`. Without
  `server/discover` the agent shows "MCP server failed to start".
- Claude Code finds the tool via ToolSearch (deferred) and asks permission
  for it like any MCP tool; `Shared::is_app_tool` auto-allows our own tool on
  branches we offered it to.
- `OVERHEAD_DEBUG_MCP=1` logs every inner MCP request and our reply to stderr.

## Board tools: agents acting on the board

- Settings → Board tools → **"Agent board tools"** offers every session the
  tools in `app_tools::BOARD_TOOLS`: look (`board`, `read_branch`), steer
  helpers (`spawn_agent` with optional `model`/`mode`, `message`, `wait`,
  `answer`, `interrupt`, `fork_branch`, `choose_branch`, `branch_self`),
  tidy (`annotate`, `rename`, `move_session`), worktrees and loops
  (`create_worktree`, `create_swarm`, `configure_loop`,
  `list_loop_templates`, `save_loop`, `dry_run_loop`, `loop`,
  `approve_check`, `merge_loop`, `remove_worktree`, `delete_session`).
  Scope: own swarm (plus swarms its agent created; `Board::lineage` records
  who made what, saved with the board) or everywhere; steering needs
  `board_tools::may_steer` (own session or helpers it started). "Ask
  before risky agent actions" puts an approval card on the branch before
  deleting, merging, removing worktrees or starting loops past budget.
- Agents never answer approvals (a helper's permission request is the
  human's); `wait`/`read_branch` say so (`pending_report`), and show a
  question's fields so `answer` can reply. A helper's `mode` is never
  looser than the human's (`helper_mode`). Agents with the tools get
  `board_tools::PRIMER` appended to their system prompt
  (`_meta.systemPrompt.append`, read by claude-agent-acp).
- Flow: `app_tools::handle_with` → `Outcome::Board(name, args)` → the
  workspace checks and describes it with `board_tools.rs` (pure), then runs
  the **same handler the UI uses** and answers over ACP. Never give a tool
  its own code path for something a person can do.
- **Outside agents** (`bridge.rs`): with "Let outside agents use the board"
  on, the app listens on a Unix socket (one JSON-RPC MCP message per line);
  `overhead mcp` is a stdio MCP server that relays to it, so
  `claude mcp add overhead -- overhead mcp` gives a Claude Code in any
  terminal the board tools (caller `OUTSIDE`).

## The metadata model (`meta.rs`)

A second, small model keeps the board's words current (session titles,
branch/swarm names, status labels, a summary note) so Claude can do the
work while a local model does the naming. The app calls it itself, at turn
ends (`Workspace::meta_jobs`), over the Anthropic Messages API (Ollama ≥ 0.14
serves it too). Settings → Names & labels → "Names and labels by" picks the provider; `meta_model` / `meta_endpoint` in settings.toml; key from
`OVERHEAD_META_API_KEY` or `ANTHROPIC_API_KEY`. Anything a person named is
never overwritten.

## Subagents

- Claude's subagents are child sessions the parent agent runs. We get a
  `subagent_update` (on the parent) announcing each, then the child's own
  updates and permission requests under its session id. Until the board has
  made its branch, acp buffers that traffic (`PendingChild`) and replays it
  on `BindSubagent`. The client may only `session/cancel` a child (granted
  per child); prompting or forking one is refused by the adapter.
- `OVERHEAD_DEBUG_ACP=1` prints every raw v1 session update (stderr).

## Background tasks (agents waking themselves)

- Claude's Bash with `run_in_background` works over ACP (probed on v1,
  adapter v0.110.0). The call's `tool_call_update` carries
  `_meta.claudeCode.toolResponse.backgroundTaskId`; our prompt then returns
  normally. When the command finishes, the adapter runs a turn *we didn't
  prompt*: plain updates (message chunks, tool calls), closed by a cost-bearing
  `usage_update` whose `_meta._claude/origin.kind` is `"task-notification"`
  (our own turns say `"human"`). Nothing names the task at the wake, so the
  board retires the oldest.
- The board: `BackgroundStarted` adds the id to `node.background` (runtime
  only; the card shows "⧗ N background"); output on a waiting branch with
  tasks out marks it running; `BackgroundTurnEnded { idle }` drops one and,
  if no prompt of ours is in flight (`Shared::prompting`), sets it waiting.
- v2 is exact: every `state_update` carries `background` (terminals, tool
  calls, detached subagent sessions). `BackgroundSnapshot` replaces the
  branch's set from it, and once seen the v1 heuristics above switch off
  (`Shared::lists_background`). A `running` state with no turn of ours in
  flight marks the branch running (the agent woke itself). Live sequence
  for a background sleep: running [] → running [term] → idle [term] →
  idle [] → running [] → idle [].

## Mid-turn messages, steering and asides

Probed live (adapter 0.113–0.115, Ollama); details in NOTES ("Daily-driver
gaps"):

- **v1 queues** a `session/prompt` sent while a turn runs
  (`agentCapabilities._meta.claudeCode.promptQueueing`). Claude Code takes
  it in at the next step and the earlier prompt ends at once with an empty
  `end_turn`. `Shared::prompting` counts prompts per branch, and only the
  last one to end settles the branch. An early end sends
  `AgentUpdate::QueuedTaken`, which moves the board's oldest
  `ReasoningNode::queued` message into the conversation there. A reply
  while the turn runs, or waits on an approval, is queued on the board
  (drawn dimmed, "queued"). Interrupt and Error drop the queue with a
  notice.
- **v1 steering** is `_session/steering` (advertised as
  `InitializeResponse._meta.steering.supported`). We send it with
  `idleBehavior: promptRequired` and fall back to a prompt unless the
  outcome is `injected`. Claude Code moves a running Bash call to the
  background so the model sees the message at once. ⌘↩ in the composer →
  `SteerMessage` → `Board::steer` (`Entry::steered`) → `AgentCommand::Steer`.
- **v2 steers** any prompt sent while busy (priority `now`, or `later` while
  an input request is open), and echoes `user_message` where it went in.
  `UserMessageId` places a queued message there, with its id.
- **Asides** (`AgentCommand::AskAside`, `AsideAsk::source`):
  - At rest: a fork of the branch as it stands.
  - Mid-turn with a cursor before the turn (v2): a fork there. A copy taken
    mid-run sees the running tool call as interrupted and tries to finish
    it.
  - Otherwise (v1 mid-turn): a fresh session that reads
    `meta::conversation_text`.

  The copy is always given `meta::turn_so_far` (thinking, tools and their
  status, pending approval or question, queued messages). It has no tools
  (`aside_meta`: `claudeCode.options.tools = []`), since a model told
  "don't run tools" still tried. Its chunks go to `Shared::asides`, never
  the board; its permission requests are refused (no branch). On v2 its
  reply is done when its turn goes `Idle` after `Running`. Keeping an aside
  makes a branch with a `seed`: its first reply forks the parent (with
  tools) and sends the seed before the message. Answered asides are saved
  in `Board::asides`.

## Adding agent capabilities

1. Probe first: extend `examples/acp_probe.rs`, run it in a temp dir with
   Sonnet, record what the agent actually sends in NOTES.md.
2. Add the board-side `AgentUpdate`/`AgentCommand` (see
   `overhead-writing-code`), map it in both v1 and v2 paths, and make
   `MockBackend` emit/handle it so `--demo` and unit tests cover it.
3. Verify live (see `overhead-run-and-verify`) with a prompt designed to prove
   the behavior.
4. Check the adapter's advertised capabilities before relying on optional ones
   (`initialize` response), and only advertise client capabilities we handle —
   unrecognized update variants won't deserialize.
