# Product

<!-- impeccable:product-schema 1 -->

## Platform

macos

Native desktop app (Rust + gpui), not a web page. macOS is the only platform
exercised so far. None of impeccable's platform values fit exactly; read native
desktop conventions (menu bar, ⌘ shortcuts, window chrome, trackpad gestures)
as the baseline, not web or iOS.

## Users

Built for its author's daily use first — a developer running several Claude
Code agents at once on their own repositories, developing overhead inside
overhead — and meant to ship to other developers who run coding agents
afterwards. First impressions matter: a newcomer should understand the canvas
without a tour.

## Product Purpose

overhead lets one person watch and steer a swarm of coding agents on an
infinite canvas. Success is the glance: with several agents running, you can
see at once who is working, who needs you (an approval, a question, a finished
turn), and what each has produced, jump in briefly, and get out. Deep reading
of one conversation and setting up long-running loops matter, but serve that
overview.

## Positioning

Spatial thinking. A terminal or an IDE agent panel shows one linear transcript;
overhead lays a problem's whole branching search out in space — sessions
clustered by swarm and git worktree, each conversation a tree of forks and
alternatives, loops drawn as flows — like a whiteboard of attempts you can
compare, prune, and choose a winner from.

## Operating Context

- Open all day beside (or instead of) a terminal and editor, on a laptop or
  large display; the user switches away and comes back on a notification or
  the dock badge.
- Agents are real Claude Code sessions over ACP; output arrives continuously
  and can be long (tool calls, diffs, Markdown, terminal output).
- Keyboard-heavy: ⌘K palette reaches every action and setting; ⌘J jumps to the
  next branch needing input; ⌘L composer; ⌘T real terminals on the canvas.
- Work happens in git worktrees; Best-of-N loops spawn several at once.

## Capabilities and Constraints

- Canvas: pan, zoom (0.1×–2×), level of detail, spring animations; boxes for
  swarms → worktrees → sessions → branches; branch boxes cap their height and
  scroll inside.
- Branching conversations: fork with a prompt, branch from any message, choose
  a winner and fold the rest.
- Inline cards for permission requests and agent questions; a docked composer
  aimed at the selected branch.
- Swarm loops (Ralph, Best-of-N, Implement ↔ Review, custom flows) with a
  guided ⌘K setup and a planning view.
- Real terminals (alacritty_terminal) on the canvas.
- Dark theme only today; colors live in `crates/overhead_app/src/theme.rs`.
- No Node in the product runtime.
- Terminology: swarm, worktree, session, branch (trunk + forks), loop,
  "needs input".

## Brand Commitments

Name is lowercase "overhead". No logo, mark, or brand palette yet.

Look: the category standard, played straight (chosen 2026-12-05 over
cybercore renditions). A native, keyboard-first dark developer tool; the
craft bar is Zed and Raycast. No themed world, no costume.

## Evidence on Hand

No users beyond the author, no testimonials, no metrics. Real usage so far: the
author's own dogfooding (a 3-worker Best-of-N swarm on overhead itself, quit
after ~5 minutes; feedback logged in NOTES.md). Do not invent adoption, quotes,
or benchmarks.

## Product Principles

1. The overview wins: every state that needs the human is findable at a glance,
   at any zoom.
2. Space carries meaning: position, nesting, and branching encode real
   structure (swarm, worktree, fork), never decoration.
3. Long output never takes over: content stays bounded so the whole board stays
   legible.
4. Everything is a command: one action, reachable from palette, keys, menus,
   and buttons alike.
5. Guide choices the user can't yet judge (loop types, permissions) with plain
   advice at the point of decision.
