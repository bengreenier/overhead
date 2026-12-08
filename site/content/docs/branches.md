+++
title = "Sessions and branches"
description = "Reply, fork, explore alternatives, steer a running agent, choose a winner."
weight = 3
+++

Every agent session is a tree. The first branch holds the conversation you
started; forks grow beside it.

## Talking to an agent

The bar at the bottom of the window is the composer. It's aimed at the
selected branch, and its line says where your text goes.

| Mode | Keys | What ↵ does |
|---|---|---|
| Reply | <kbd>⌘L</kbd> | Sends a message to the selected branch. |
| Fork | <kbd>⌘⇧D</kbd> | Starts a new branch beside it, with your text as its prompt. |
| New session | <kbd>⌘N</kbd> | Starts a new agent. Click its placement (▾) to choose the swarm and worktree. |

Permission requests and agent questions appear as cards on the branch.
<kbd>⌘Y</kbd> allows (or submits) and <kbd>⌘⇧Y</kbd> rejects (or skips); you
can also type "yes" or "no", or answer the question in the composer. When
several approvals wait, ⌘K offers "Allow all waiting requests" (it asks
first).

## Forks and alternatives

- **Fork with a prompt** (<kbd>⌘⇧D</kbd>): try something else beside the
  current branch.
- **Explore alternatives** (<kbd>⌘D</kbd>): let the agent propose and pursue
  several approaches in parallel.
- **Branch from here**: hover any earlier message you sent, choose "⑂
  branch", edit it, and continue from that point on a new branch.
- **Choose** (<kbd>⌘⇧↵</kbd>): keep the selected branch and fold its
  siblings.

## Steering while it works

Reply while an agent is mid-turn and your message waits under the turn,
marked **queued**, going in at the agent's next step. Stopping the turn drops
it. <kbd>⌘↩</kbd> instead puts it into the running turn at once, marked
**steered**. <kbd>⌘.</kbd> interrupts the selected branch.

**Ask aside** (hover a branch's header → "ask", or ⌘K) has a copy of the
agent answer "what are you doing, what's left, anything blocking?" without
interrupting the branch. The copy has no tools, so it can only answer.
Dismiss it with ⎋, or keep the exchange as a branch.

## Reviewing changes

"changes" on a session's header (or ⌘K → Review session's changes) shows its
worktree since it branched: files, untracked files and a coloured diff. Merge
into the branch you pick, or remove the worktree and its branch.

## Labels and notes

Sessions carry labels ("needs review", "auth") and a note (✎) that a small
model keeps up to date as work goes on. Hover ✎ to read the note's first
line; click it to open the note.
