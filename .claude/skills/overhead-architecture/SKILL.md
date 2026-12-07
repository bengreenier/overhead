---
name: overhead-architecture
description: The architecture of overhead_app (the gpui canvas app for agent swarms) — layers, data flow, invariants and where each concern lives. Use before designing or changing any feature in crates/overhead_app, when deciding which module a change belongs in, or when something "should just work" across menus/palette/composer/backend and you need to know why.
---

# overhead architecture

`overhead_app` is a gpui desktop app: an infinite canvas of agent and terminal sessions, clustered by swarm/worktree, where each agent session is a
tree of branches ("forks") that can run in parallel. Agents are reached over
ACP (Agent Client Protocol). Read this before you change structure; read
`overhead-writing-code` before you change code.

## The layers (top to bottom)

```
main.rs        app setup: globals (Theme, Settings), keybindings, menus,
               launch mode (repo vs --demo; `overhead mcp` = bridge client)
workspace.rs   root view; the ONE place canvas/board/agent actions are handled;
               owns Board entity, CanvasView, Composer, backend, overlays,
               persistence timer, pulse overlay; drives loops, the metadata
               model, board-tool calls and notifications
├─ canvas.rs   infinite canvas view: camera, springs, hit testing, selection,
│              zoom bands (see "Canvas zoom bands" below)
│  ├─ layout.rs   pure geometry: Board + clusters -> Scene (world rects),
│  │              per-session cache + time budget (`layout_budgeted`)
│  ├─ grouping.rs pure: sessions -> nested clusters by GroupKey levels
│  ├─ anim.rs     springs + Tracks<K> (keyed enter/move/exit animation)
│  ├─ text.rs     exact text wrapping (gpui LineWrapper) for layout;
│  │              `wrap_code` breaks code between tokens with a hang
│  ├─ markdown.rs pure: agent markdown -> blocks -> exact wrapped lines+runs
│  └─ tool_detail.rs pure: a tool call's output tail / line diff for a card
├─ composer.rs docked input aimed at a Target; emits actions
├─ palette.rs  ⌘K; lists commands::palette_items; emits actions
├─ find.rs     ⌘F bar (the workspace owns matches and moves the camera)
├─ settings.rs Settings global + definitions table + overlay UI
├─ input.rs    reusable TextInput (IME, selection, multi-line)
├─ fps.rs      FPS meter overlay; tooltip.rs hover labels (+ shortcut)
commands.rs    every action type + the palette registry (no logic)
model.rs       Board / Session / ReasoningNode tree / Target / AgentUpdate;
               `Board::lineage` (which agent made what)
backend.rs     AgentBackend trait, AgentCommand, MockBackend
terminal.rs    real shells: PTY + alacritty_terminal; pure screen/key mapping;
               `Terminals` entity (live shells by SessionId, not via backend)
forms.rs       agent questions (ACP elicitation) <-> QuestionForm
loops.rs       swarm loops as step graphs; pure engine returning
               `LoopEffect`s (see `overhead-loops`)
loop_library.rs saved loops: TOML files in <data>/loops and the repo's
               .overhead/loops, the built-ins, and the JSON graph agents use
dry_run.rs     dry runs: the loop engine on a private board, outcomes picked
               by hand
jev.rs         Jev judges: a loop judge step answered by one HTTPS call
acp.rs         AcpBackend (ACP v1, and `mod v2` behind the acp-v2 feature)
app_tools.rs   the app's own MCP server (MCP over ACP): judges'
               `submit_verdict`, and the board tools when enabled; pure routing
board_tools.rs pure: check/describe a board-tool call; the workspace makes the
               change with the same handlers the UI uses
bridge.rs      Unix socket so agents *outside* overhead get the board tools
               (`claude mcp add overhead -- overhead mcp`)
meta.rs        the metadata model: a small model (Ollama or Anthropic Messages
               API) that keeps titles, names and status labels current
notify.rs      OS notifications + dock badge (pure `Rules`, platform Notifier)
persist.rs     TOML load/save of settings and per-repo boards (an index +
               one file per session; only changed sessions are rewritten)
repo.rs        git worktree discovery, path display
mock.rs        demo board + seeded MockBackend (`OVERHEAD_STRESS` boards)
perf.rs        `OVERHEAD_PERF=1` timing lines; perf_smoke.rs release-only
               `#[ignore]` perf tests
assets.rs      icons compiled in, served to `svg()`; theme.rs colors
```

## Data flow

```
user input ──► gpui Action ──► Workspace handler ──► Board method (human side)
                                        │                     │
                                        └─► AgentBackend.submit(AgentCommand)
backend thread/process ──► AgentUpdate ──► (poll every 90ms) ──► Board::apply
Board notify ──► CanvasView marks layout dirty ──► layout() ──► springs ──► paint
Board notify ──► Workspace marks board dirty ──► persist (≤1/s, atomic write)
backend poll ──► Board::apply ──► loops::tick ──► LoopEffects ──► backend /
               check commands / Jev ──► check_done / jev_done ──► loops
agent MCP call ──► app_tools ──► board_tools (check) ──► Workspace handler
               (same as the UI's) ──► result back over ACP (or the bridge)
turn ends ──► meta_jobs ──► meta::ask (off-thread) ──► Board names/labels
PTY thread ──► Terminals (Wakeup/Title/Exit) ──► notify ──► canvas repaints
               (no relayout); Exit ──► Board::terminal_exited
keys in a focused terminal ──► Workspace::terminal_key ──► key_bytes ──► PTY
```

## Invariants — don't break these

1. **Command pattern.** Every user-facing operation is a gpui `Action`
   (`commands.rs`, or `settings::SettingChange` via `UpdateSetting`). Menus,
   keybindings, ⌘K, buttons, the settings overlay and the composer only
   *dispatch*. Each action has exactly one handler: settings in `main.rs`
   (`Settings::apply`), everything else in `Workspace`. Never re-implement an
   operation for a new surface — dispatch the action.
2. **Settings are defined once** in `settings::definitions()`. The overlay
   renders it and the palette generates entries from it (a test enforces
   this). `Settings::apply` is the only mutation path.
3. **The board changes only through its methods.** Human-side edits (send,
   fork, choose, fork_at…) are `Board` methods called by workspace handlers.
   Agent output arrives only as `AgentUpdate`s through `Board::apply`.
4. **Backends are behind `AgentBackend`.** The UI never knows if it's talking
   to the mock or ACP. The workspace records the human side on the board
   first, then submits an `AgentCommand`.
5. **Stable identity.** Every `ReasoningNode` has a `NodeId` unique across the
   board (`Board::alloc_node`); a `Target` is `{ session, node }`. Paths (fork
   indices) are for traversal/layout only — never key anything on them.
   Structural edits keep the moved branch's id (e.g. `fork_at` keeps the
   original id on the continuation) so selection, animation and agent session
   follow it.
6. **Layout is pure and exact.** `layout.rs` has no gpui types except
   `SharedString`; text heights come from `TextMeasure` (gpui's `LineWrapper`
   in the app, `FixedTextMeasure` in tests) and the canvas draws the exact
   pre-broken lines with wrapping disabled. Borders drawn inside a node are
   budgeted by `BORDER_ALLOWANCE` and scale with zoom.
7. **Canvas performance.** gpui re-renders the whole window on any notify.
   The canvas is a *cached* view (`AnyView::cached`) and only re-runs layout
   when board/settings change (`layout_dirty`). Anything that animates
   continuously (the needs-input pulse) lives *outside* the canvas
   (workspace overlay) and stops when idle. Idle CPU should be ~0.
8. **Persist human-meaningful state only.** Board TOML stores the tree,
   entries, usage and each branch's `agent_session`/`agent_cursor`. Never
   persist transient state (pending permission requests, live status). On
   load, `settle_after_load` turns running/blocked into waiting.
9. **Agents are external processes.** Agents run as separate ACP
   processes; see `overhead-acp-agents`.

## Canvas zoom bands

The canvas draws the same scene at three levels of detail (`canvas.rs`):

- **zoom ≥ `LOD_ZOOM` (0.65):** full cards: entries, markdown, terminals.
- **`FAR_ZOOM` (0.22) ≤ zoom < 0.45:** branches as dots with labels under
  them; cluster titles at a fixed screen size (`LOD_TEXT`).
- **zoom < `FAR_ZOOM`:** branch dots only.

Below `LOD_ZOOM` the board is laid out *again* in compact mode
(`LayoutConfig::compact`, setting "Compact when zoomed out"): node heights
are capped so trees pack tight. `CanvasView::use_layout_for` switches
layouts and translates the scene so the point under the cursor (or the
focused session) stays put; each mode keeps its own `SessionCache`.
Relayout runs per frame within a time `Budget`: on-screen sessions first,
the rest catch up on later frames.

## Key types

| Type | Where | Meaning |
|---|---|---|
| `Board` | model.rs | swarms, worktrees, sessions; node-id allocator |
| `Session` | model.rs | an agent or terminal on the canvas, with placement |
| `ReasoningNode` | model.rs | one branch: entries + forks + status + agent session/cursor |
| `Target` | model.rs | `{ session, node: NodeId }` — where input goes |
| `AgentUpdate` | model.rs | agent → board (chunks, tool calls, status, permission, usage, cursors…) |
| `AgentCommand` | backend.rs | board → agent (Start, Send, Fork{source,cursor}, Interrupt, Resolve, Attach…) |
| `Scene` / `NodeFrame` | layout.rs | world-space rects for clusters/cards/nodes |
| `LayoutConfig` / `SessionCache` / `Budget` | layout.rs | layout constants (incl. `compact`); per-session frame cache; per-frame time limit |
| `LoopPlan` / `LoopRun` / `LoopEffect` | loops.rs | a swarm's loop, its live run, what the engine asks the app to do |
| `Tracks<Key>` | anim.rs | per-key springs; new keys grow in, missing keys become ghosts |
| `Settings` / `SettingChange` | settings.rs | global settings and the only way to change them |

## Where does my change go?

- New user operation → action in `commands.rs`, handler in `workspace.rs`
  (or `main.rs` if it's app-global), palette entry in `palette_items`, maybe
  a keybinding/menu item in `main.rs`.
- New setting → `settings.rs` (`Settings` field with serde default,
  `SettingChange` variant, `apply`, `is_current`, a `SettingDef`).
- New thing agents report → `AgentUpdate` variant + `Board::apply` arm +
  mapping in `acp.rs` (v1 `Shared::on_notification`, v2 `mod v2`).
- New thing we ask agents to do → `AgentCommand` variant, handled in
  `MockBackend` and both ACP paths.
- New visual on a node → measure it in `layout.rs` (height must be exact),
  draw it in `canvas.rs::render_node`.
- Anything that moves branches → keep ids stable; see invariant 5.
- New loop behavior → `loops.rs` (engine stays pure; see `overhead-loops`).
- New thing agents can do *to the board* → a board tool: name in
  `app_tools::BOARD_TOOLS` + schema, check/describe in `board_tools.rs`,
  then route to the existing workspace handler (never a second code path).

## Decision log

`NOTES.md` at the repo root records why things are the way they are (fonts
without optical sizing, runtime shaders, ACP over CLI, prebuilt adapter,
persistence format, v2 behind a feature, stable ids). Read it before revisiting
a decision; add to it when you make one.
