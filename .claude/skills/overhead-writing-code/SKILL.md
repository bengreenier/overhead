---
name: overhead-writing-code
description: Coding conventions and step-by-step recipes for crates/overhead_app — adding an action/command, a setting, a board operation, an agent update or command, a board tool, a model field, canvas visuals — plus the gpui and Rust gotchas we've hit. Use whenever you write or modify Rust in overhead_app.
---

# Writing code in overhead_app

Read `overhead-architecture` first for the why. This is the how.

## Conventions

- **Edition 2024, stable toolchain.** `cargo fmt` and `cargo clippy
  --all-targets` must be clean for *both* feature sets (default and
  `--features acp-v2`).
- **Doc comments explain why, not what.** Every module starts with a `//!`
  paragraph saying what it's responsible for and the key idea. Comment
  non-obvious invariants at the point they're enforced (e.g. "Borders scale
  with zoom so they never eat into the text width layout measured").
- **No panics on external input.** Agent/ACP data, saved files and git
  output are untrusted: return `Option`/`Result`, ignore unknown ids, surface
  errors as `AgentUpdate::Error` or a status-bar message. `expect` only for
  true programmer invariants.
- **Keep pure modules pure.** `model`, `layout`, `grouping`, `anim`,
  `commands::fuzzy_score`, `persist` logic, `repo::parse_porcelain` must stay
  testable without a window.
- **User-facing text is short and specific** ("needs approval", "Couldn't
  resume this branch's session: …"). Status labels live on `Status::label`.
- **New dependencies:** prefer what's already in the tree; pin unstable
  protocol crates exactly (`=x.y.z`).

## Recipe: add a user operation (action)

1. Declare it in `commands.rs`: a unit action in the `actions!(overhead, …)`
   list, or a payload action:
   ```rust
   #[derive(Clone, Debug, PartialEq, Action)]
   #[action(namespace = overhead, no_json)]
   pub struct DoThing(pub Target);
   ```
   (`no_json` avoids needing serde/schemars on the payload.)
2. Handle it **once** in `Workspace::render`'s `.on_action(...)` chain
   (or `cx.on_action` in `main.rs` if it must work with no window focus,
   like settings and Quit). Keep the handler thin: board method → backend
   command → canvas/composer focus.
3. Surface it: palette item in `commands::palette_items` (context-sensitive
   items check `cx.selected`/board state), optional `MenuItem` in
   `main.rs`, and a shortcut as a row in `keymap::shortcuts()` (never a bare
   `KeyBinding`: that table is what Settings → Keybindings edits). Hints
   that name a key ask `keymap::keys(cx, &Action)` rather than spelling
   "⌘X" out, so changed shortcuts show everywhere.
4. Buttons dispatch, never mutate: `.on_click(move |_, window, cx|
   window.dispatch_action(action.boxed_clone(), cx))`.

## Recipe: add a setting

1. `Settings` field (serde-friendly; the struct is `#[serde(default)]` so old
   `settings.toml` files still load). Add its default in `impl Default`.
2. A `SettingChange` variant; handle it in `Settings::apply` and
   `Settings::is_current`.
3. A `SettingDef` in `settings::definitions()` with `Control::Toggle` or
   `Control::Choice`. The overlay and palette pick it up automatically; the
   `every_setting_appears_in_the_palette` and
   `every_choice_has_a_current_option` tests will tell you if you missed
   something.

## Recipe: add a board operation (human side)

1. A `Board` method in `model.rs`. Allocate any new node ids with
   `self.alloc_node()` *before* borrowing nodes mutably. Call
   `self.refresh_status(session)` if statuses change. Return the `Target`s
   the caller needs.
2. A workspace handler that calls it inside `self.board.update(cx, |b, cx| {
   …; cx.notify(); … })`, then submits the matching `AgentCommand` (with
   `source: board.fork_source(..)` for forks), then focuses the canvas.
3. Unit tests in `model.rs` (see `overhead-testing`).

## Recipe: agent output (AgentUpdate) / agent input (AgentCommand)

- New `AgentUpdate` variant → `Board::apply` arm (return whether anything
  changed) → map it in `acp.rs` (v1 `Shared::on_notification` and/or
  `mod v2::on_notification`) → optionally emit it from `MockBackend` so
  `--demo` exercises it.
- New `AgentCommand` variant → handle in `MockBackend::submit`, v1
  `acp::dispatch`, and `acp::v2::dispatch` (or `v2::local` for bookkeeping).
  Long work goes in `cx.spawn(async move { … })` so the command loop never
  blocks.

## Recipe: add a model field

- Persisted fields need `#[serde(default)]` (old board files must load);
  transient fields `#[serde(skip)]`. Add to `ReasoningNode::new` /
  constructors and any struct literals (`fork_at` builds one).
- If it affects node height, it must be measured in `layout.rs` (see below).

## Recipe: a board tool (something agents can do to the board)

1. Add the name to `app_tools::BOARD_TOOLS` and its JSON schema in
   `app_tools.rs` (descriptions are what the agent reads: say when to use
   it).
2. Check and describe the call in `board_tools.rs` (pure: scope via
   `Board::lineage`, argument validation, the human-readable line shown on
   the card). Tests go there.
3. Handle the routed call in the workspace's board-tool dispatcher by
   calling the existing action handler, so the UI and agents share one
   path. Record lineage for anything it creates.
4. If it's destructive, gate it on "Ask before risky agent actions"
   (`AgentToolApprovals`): an approval card on the caller's branch.

## Recipe: loop behavior

See `overhead-loops`: plan field + `LoopChange`, a `fields()`/`step_fields()`
row, effects from the pure engine, tests with its fixtures.

## Canvas / layout rules

- Every pixel of node height comes from `LayoutConfig` + measured lines. If
  you draw something inside a node, add its height to `node_height` and use
  the same constants when rendering (`render_node` reads `LayoutConfig::default()`).
- Text that wraps must be wrapped by `TextMeasure` in layout and drawn line by
  line with `whitespace_nowrap()`. Never let gpui wrap canvas text itself.
- Sizes on the canvas are world units × `cam.zoom`; borders use
  `px((w * z).max(0.5))` so they stay within `BORDER_ALLOWANCE`.
- Animated things are keyed in `Tracks` by stable identity (`Key::Node(session,
  NodeId)`), placed every frame even when culled.
- Anything that changes node heights must work in both layouts: full and
  compact (`LayoutConfig::compact`, used below `LOD_ZOOM`). `SessionCache`
  is keyed on the whole `LayoutConfig`, so a new config field invalidates
  it correctly; don't keep layout-affecting state outside the config.
- Code (`TextStyle::Mono`) wraps with `text::wrap_code` (between tokens,
  hanging indent); prose with gpui's wrapper. Markdown entries go through
  `markdown::layout`.
- Don't notify the canvas on a timer. If something must animate continuously,
  draw it in a cheap overlay outside the cached canvas and stop when idle.

## gpui (0.2.2) gotchas we've hit

- `Tracks`: place every item between `begin()` and `end()`; placing after
  `end()` revives a "leaving" item every frame and the canvas never stops
  rendering (debug-asserted now). Check idle CPU after canvas changes.
- Overlays outside the cached canvas (pulse rings) only repaint with their
  parent; have the canvas emit an event when what they draw moves.
- **Keybindings resolve before `on_key_down`.** An element only sees keys no
  binding matched, so a terminal gets every plain key as long as non-⌘
  bindings stay scoped to their own key context. ⌘⎋ never reaches the app on
  macOS (we use ⌘E to leave a terminal).
- For monospace grids, `text_system().shape_line(text, size, runs,
  Some(cell_width))` forces every glyph onto the cell grid; use the same
  cell width layout used (`SessionFrame::cell_width × zoom`).
- `on_focus_out` didn't fire when focus moved to the workspace root from a
  child; clear focus-derived state explicitly when you move focus yourself.

- `cx.notify()` anywhere redraws the whole window; use `AnyView::cached` for
  heavy subtrees and keep render work proportional to what changed.
- `Pixels` has no public field: use `f32::from(px)`.
- Font choice matters for exact wrapping: no optical-sizing fonts (SF Pro).
  UI font is `text::UI_FONT` ("Helvetica Neue"), mono is `MONO_FONT`.
- `impl Trait` in return position captures all lifetimes in edition 2024; if a
  helper returns a builder that borrows args, return a concrete type
  (`gpui::Stateful<gpui::Div>`) or take owned args.
- Keybindings in a deeper key context win; `input::bindings()` shadows
  app-level keys (e.g. ⌘⌫) while typing.
- Single-line `TextInput` doesn't handle up/down, so they bubble to the owner
  (the palette uses that).
- `window.request_animation_frame()` schedules the next frame for the view
  being rendered; only call it while something is actually moving.
- `.truncate()` only adds an ellipsis on fixed-width text; right-aligned or
  shrink-to-fit text gets clipped mid-letter instead. Give it a width or
  left-align.
- `svg().path(..)` loads through the app's `AssetSource` (`assets.rs`);
  tint with `.text_color(..)`.
- Metal shaders compile at runtime (`runtime-shaders` default feature) because
  the Xcode Metal Toolchain isn't installed here.

## Editing pitfalls (for agents)

- `cargo fmt` reflows code. Scripted string-replace edits written against
  pre-format text will miss; re-read the file region and edit against what's
  there. Prefer the Edit tool for multi-line changes.
- After edits, build both feature sets; v2-only code lives in
  `#[cfg(feature = "acp-v2")] mod v2` and v1 builds may need
  `#[cfg_attr(not(feature = "acp-v2"), allow(dead_code))]` on shared items.
