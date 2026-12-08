+++
title = "The canvas"
description = "Swarms, worktrees, sessions and branches; zooming; the glance."
weight = 2
+++

## What's on it

The canvas is one infinite, zoomable board for a repository. From the outside
in:

- **Swarm**: sessions working toward one goal, grouped together, with a
  [loop](@/docs/loops.md) that can run them.
- **Worktree**: a separate checkout of your repository (a git worktree), so
  agents can change code side by side without colliding.
- **Session**: one agent conversation, or one [terminal](@/docs/terminals.md).
- **Branch**: one line of a conversation. Sessions are trees of branches;
  see [Sessions and branches](@/docs/branches.md).

Sessions cluster by swarm and worktree (or any grouping you pick) and never
overlap. Drag a session by its header to put it where you want in its group,
or into another swarm; pin one from <kbd>⌘K</kbd> to keep it first.

## Colour means state

Colour on the board only ever means state: **blue** is running, **amber**
needs you, **red** failed, and finished work stays neutral. State is never
colour alone: every dot and card also says it in words.

The top bar counts sessions, live agents and what the board's agents have
spent, and shows how many branches need you. Press <kbd>⌘J</kbd> to go to
the next one.

## Zooming

Scroll to zoom at the cursor; drag (or <kbd>⇧</kbd>/<kbd>⌘</kbd> + scroll) to
pan. <kbd>⌘0</kbd> fits the board, <kbd>⌘1</kbd> is 100%, <kbd>⌘=</kbd> and
<kbd>⌘-</kbd> step in and out.

Up close, branches are full cards with Markdown, code, tool calls and diffs.
Zoomed out, each branch is a dot with its name and state below it. Names
never shrink into nonsense: a name that doesn't fit steps down to a shorter
whole form ("Proposal C · sliding sessions" becomes "Proposal C") or drops
out and shows on hover. Branches that need you, and failed ones, keep their
names furthest out.

When something that needs you is off screen, a small tab at the window's edge
points to it ("↓ needs you"). Click it to fly there.

## Finding things

- <kbd>⌘J</kbd> goes to the next branch that needs input.
- <kbd>⌘F</kbd> searches every conversation and branch name; <kbd>⌘G</kbd> and
  <kbd>⌘⇧G</kbd> step through matches.
- Arrow keys move between branches.
- <kbd>⌘K</kbd> lists every command, starting with what acts on the selected
  branch. If nothing matches what you type, ↵ searches the board for it.

## Light or dark

Settings → General → Appearance: Dark, Light, or Match system. Terminals and
the window's title bar follow.
