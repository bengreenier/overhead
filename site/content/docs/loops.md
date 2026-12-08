+++
title = "Swarms and loops"
description = "Give a swarm a goal and a loop that works toward it until it's done."
weight = 4
+++

A **swarm** is a group of sessions working toward one goal. Every swarm has a
**loop** that can run them, so you stop babysitting and start reviewing
results. Create one from ⌘K → "New swarm…", then "Loop · ‹swarm›… → Start
loop", or use **Set up a loop (guided)** on an empty board: three questions
pick a loop that works toward your goal, with limits.

## Templates

- **Repeat until done**: one agent, repeated round after round until it says
  it's done (the "Ralph" loop).
- **Best-of-N**: parallel candidates, each in its own git worktree; a judge
  compares them and picks the winner.
- **Implement ↔ Review**: an implementer and a reviewer take turns until the
  reviewer approves.

Add an optional **check command** (for example `cargo test`) that must pass;
it runs only once you approve it.

## Limits

Every loop is bounded by rounds, budget, time and stalls (for example, two
identical replies in a row). The swarm's loop row shows where it stands:
"Repeat until done · round 3/5 · $1.20 / $5.00 · running", with Pause and
Stop beside it.

## Planning mode

**✎ Plan** (<kbd>⌘⇧L</kbd>) turns a swarm into its loop's flow diagram. Click
a step to edit it (the bottom bar edits what's selected), add steps, drag
pass/fail wires between them, undo and redo with <kbd>⌘Z</kbd> /
<kbd>⌘⇧Z</kbd>, and dry-run the plan before spending anything. Zoomed out, a
plan reads as one line: its steps, its state, and where the swarm's work
stands.

Prompts can say `$goal`, `$round`, `$limit` and `$feedback`, and
`$step.reply` for an earlier step's result. Save a loop to reuse it, or to
the repository to share it.

## While it runs

Each round is a card in the swarm. A round's card leads with its result; the
prompt the loop sent folds to "▸ This round's prompt", one click away.

A loop takes **loop notes** ("stop touching the tests") before it starts or
while it runs, for the next round or every round. Its agents and judges read
them, and nothing restarts.
