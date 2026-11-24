---
name: overhead-testing
description: How to write and run tests for crates/overhead_app — what deserves a test, the fixtures and patterns we use (mock board, FixedTextMeasure, MockBackend draining, temp data dirs, TOML migration), and the exact commands for both feature sets. Use when adding or changing behavior in overhead_app, fixing a bug, or before claiming work is done.
---

# Testing overhead_app

Unit tests live next to the code (`#[cfg(test)] mod tests` at the bottom of
each module). They never open a window and never call a real agent.

## Run them

```sh
cargo test -p overhead_app                       # default (ACP v1 only)
cargo test -p overhead_app --features acp-v2     # with the v2 transport
cargo clippy -p overhead_app --all-targets
cargo clippy -p overhead_app --all-targets --features acp-v2
cargo fmt -p overhead_app
```

All four must be clean before you say you're done. Report the passing count
(e.g. "42 passed") rather than "tests pass".

## What deserves a test

Test behavior that is pure and easy to get subtly wrong:

- **Board operations** (`model.rs`): send/fork/choose/fork_at/fork_alternatives,
  status rollups, waiting queue, id allocation and stability, cost
  accumulation, chunk/tool-call merging, permission lifecycle.
- **Layout invariants** (`layout.rs`): sessions inside their clusters, no
  overlaps, forks below parents, node height == measured lines, collapsed
  branches fold.
- **Grouping** (`grouping.rs`): nesting levels, flat mode.
- **Persistence** (`persist.rs`): round trip, settling on load, worktree
  re-matching by path, legacy files without new fields, stable file names,
  quarantine-safe errors.
- **Animation math** (`anim.rs`, `canvas.rs::CameraRig`): no overshoot, snap
  when disabled, fade-out/drop, anchor-preserving zoom, small changes animate.
- **Command registry** (`commands.rs`): fuzzy ranking; every setting appears
  in the palette.
- **Parsing** (`repo.rs`): `git worktree list --porcelain`.
- **Mock backend** (`backend.rs`): scripted streaming reaches the board and
  ends in the right status; interrupt.

Every bug found by running the app gets a regression test named after the
behavior (e.g. `cost_accumulates_across_agent_restarts`,
`branching_before_a_branch_first_message_adds_a_sibling`).

## Patterns and fixtures

- **A board with real structure:** `crate::mock::board()` (6 sessions, forks,
  nested forks, terminals). Resolve nodes by path with
  `board.target_at(SessionId(n), &[0, 1])` — never build `Target`s from paths
  yourself.
- **A minimal board:** `Board::default()` then
  `board.create_agent_session(Placement::default(), "prompt", "model")`
  returns the trunk `Target`.
- **Simulate an agent:** feed `AgentUpdate`s to `board.apply(...)` in the
  order a real agent would (e.g. `Bound`, `UserMessageId`, `Cursor`,
  `Chunk`…).
- **Drive the mock backend:** submit an `AgentCommand`, then loop
  `for u in backend.poll() { board.apply(u) }` a few hundred times (see
  `backend.rs::tests::drain`).
- **Layout without a window:** `layout(&board, &build_clusters(&board, levels),
  &LayoutConfig::default(), &mut FixedTextMeasure { advance: 6.5 })`.
- **Files:** use a per-test temp dir
  `std::env::temp_dir().join(format!("overhead-test-{name}-{}", std::process::id()))`,
  remove it first and at the end. Never touch the real data dir.
- **Legacy file formats:** serialize, then edit the `toml::Table` (remove the
  new keys) rather than string-filtering lines — see
  `boards_saved_before_node_ids_get_them_on_load`.
- Assert exact values/ordering, not just "is_some"; compare entry texts as a
  `Vec<&str>` so failures are readable.

## What not to unit test

- gpui rendering and input handling — verify those by running the app (see
  `overhead-run-and-verify`).
- Real ACP/Claude behavior — that costs money and is nondeterministic. Probe
  it with `examples/acp_probe.rs` and record findings in `NOTES.md`; encode
  the *expectations* as board/mock tests.
