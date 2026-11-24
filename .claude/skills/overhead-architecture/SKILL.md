---
name: overhead-architecture
description: The architecture of overhead_app (the gpui canvas app for agent swarms) — layers, data flow, invariants and where each concern lives. Use before designing or changing any feature in crates/overhead_app, when deciding which module a change belongs in, or when something "should just work" across menus/palette/composer/backend and you need to know why.
---

# overhead architecture

`overhead_app` is a gpui desktop app: an infinite canvas of agent (and later
terminal) sessions, clustered by swarm/worktree, where each agent session is a
tree of branches ("forks") that can run in parallel. Agents are reached over
ACP (Agent Client Protocol). Read this before you change structure; read
`overhead-writing-code` before you change code.

## The layers (top to bottom)

```
main.rs        app setup: globals (Theme, Settings), keybindings, menus,
               launch mode (repo vs --demo), settings persistence
workspace.rs   root view; the ONE place canvas/board/agent actions are handled;
               owns Board entity, CanvasView, Composer, backend, overlays,
               persistence timer, pulse overlay
├─ canvas.rs   infinite canvas view: camera, springs, hit testing, selection
│  ├─ layout.rs   pure geometry: Board + clusters -> Scene (world rects)
│  ├─ grouping.rs pure: sessions -> nested clusters by GroupKey levels
│  ├─ anim.rs     springs + Tracks<K> (keyed enter/move/exit animation)
│  └─ text.rs     exact text wrapping (gpui LineWrapper) for layout
├─ composer.rs docked input aimed at a Target; emits actions
├─ palette.rs  ⌘K; lists commands::palette_items; emits actions
├─ settings.rs Settings global + definitions table + overlay UI
├─ input.rs    reusable TextInput (IME, selection, multi-line)
commands.rs    every action type + the palette registry (no logic)
model.rs       Board / Session / ReasoningNode tree / Target / AgentUpdate
backend.rs     AgentBackend trait, AgentCommand, MockBackend
terminal.rs    real shells: PTY + alacritty_terminal; pure screen/key mapping;
               `Terminals` entity (live shells by SessionId, not via backend)
forms.rs       agent questions (ACP elicitation) <-> QuestionForm
loops.rs       swarm loops as step graphs (Agent/Judge/Check, pass/fail
               edges); engine returns `LoopEffect`s (agent commands,
               `RunCheck`; results come back via `check_done`);
               LoopPlan/LoopRun on Swarm; `fields()` (the one
               table for ⌘K + planning inspector; `step_fields()` for the
               selected step's editor; a step edit makes the plan
               `Custom`, which never regenerates); `graph()` for planning
               mode; pure engine
               (`control`, `tick`) that edits the Board and returns
               AgentCommands; never talks to a backend itself
acp.rs         AcpBackend (ACP v1, and `mod v2` behind the acp-v2 feature)
app_tools.rs   the app's own MCP server for agents (judges' submit_verdict),
               pure; served over ACP by acp.rs
persist.rs     TOML load/save of settings and per-repo boards (an index +
               one file per session; only changed sessions are rewritten)
repo.rs        git worktree discovery, path display
mock.rs        demo board + seeded MockBackend
theme.rs       colors
```

## Data flow

```
user input ──► gpui Action ──► Workspace handler ──► Board method (human side)
                                        │                     │
                                        └─► AgentBackend.submit(AgentCommand)
backend thread/process ──► AgentUpdate ──► (poll every 90ms) ──► Board::apply
Board notify ──► CanvasView marks layout dirty ──► layout() ──► springs ──► paint
Board notify ──► Workspace marks board dirty ──► persist (≤1/s, atomic write)
backend poll ──► Board::apply ──► loops::tick ──► AgentCommands ──► backend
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
9. **No Node.** Agents run as external ACP processes; prefer Rust or
   self-contained binaries. See `overhead-acp-agents`.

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

## Decision log

`NOTES.md` at the repo root records why things are the way they are (fonts
without optical sizing, runtime shaders, ACP over CLI, prebuilt adapter,
persistence format, v2 behind a feature, stable ids). Read it before revisiting
a decision; add to it when you make one.
