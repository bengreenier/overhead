<div align="center">

# overhead

### Mission control for coding agents.

**Run swarms of agents in loops until the work is done, and watch every one of them at once.**

[![Rust](https://img.shields.io/badge/Rust-2024-000?logo=rust)](https://www.rust-lang.org)
[![gpui](https://img.shields.io/badge/UI-gpui%20%C2%B7%20native%20GPU-6e56cf)](https://gpui.rs)
[![ACP](https://img.shields.io/badge/agents-ACP-f97316)](https://agentclientprotocol.com)
[![License](https://img.shields.io/badge/license-MIT%20%2F%20Apache--2.0-blue)](#license)

<img src="docs/media/hero.png" alt="overhead after ⌘J: the auth-rewrite swarm on a dark graphite canvas, its name and loop at the top, three proposals forked from a design session, the one that needs input outlined, and the board's spend ($3.46) in the top bar" width="900">

*Native. GPU-drawn. No Electron, no browser tab.*

</div>

---

You've got five agents in five terminals and one of them has been waiting on
a permission prompt for twenty minutes. **overhead** puts all of them on one
zoomable canvas, runs them in loops toward a goal, and takes you straight to
whichever one needs you.

- 🔁 **Loops, not babysitting.** Give a swarm a goal and a loop:
  **Best-of-N** runs parallel attempts in their own git worktrees and a judge
  picks the winner; **Implement ↔ Review** goes until a reviewer approves;
  **Repeat until done** (the "Ralph" loop) runs one agent until it says it
  is. Bounded by rounds, budget, time and stalls.
- ⌘J **Next agent that needs you.** A permission, a question: one key takes
  you there, wherever it is on the board.
- 🌳 **Every session is a tree.** Fork, explore alternatives in parallel,
  pick a winner and fold the rest.
- 🔭 **One canvas for everything.** Grouped by swarm and worktree, from a
  starfield of hundreds of sessions down to the diff in one reply.

Agents are reached over the [Agent Client Protocol](https://agentclientprotocol.com)
(ACP), with Claude Code as the first agent.

## See it

<table>
<tr>
<td width="50%" valign="top">

**Zoom from the whole fleet to one diff.** Far out, every swarm is a
constellation of status dots; scroll in and they become full cards with
markdown, code and tool calls.

<img src="docs/media/zoom.gif" alt="Scrolling in from the zoomed-out board to readable session cards and back">

</td>
<td width="50%" valign="top">

**⌘J: next agent waiting on you.** The camera flies to it, the composer is
already aimed at it. Answer, ⌘J again.

<img src="docs/media/needs-input.gif" alt="Pressing ⌘J twice jumps the camera to each session that needs input">

</td>
</tr>
<tr>
<td width="50%" valign="top">

**Plan the loop, then press Start.** ✎ Plan (⌘⇧L) turns a swarm into its
loop's flow diagram. Wire steps on it, edit the selected one from the bottom
bar, undo with ⌘Z, and dry-run before spending anything.

<img src="docs/media/plan.png" alt="Planning mode: Goal, Agent and Done steps wired on a diagram, with the plan's template and prompt ($goal, $round, $limit) in a side panel">

</td>
<td width="50%" valign="top">

**Everything is a command.** ⌘K reaches every action and setting, and opens
on what needs you first.

<img src="docs/media/palette.png" alt="The ⌘K command palette over the canvas, its first rows acting on the selected branch: reply, fork, ask aside">

</td>
</tr>
<tr>
<td width="50%" valign="top">

**The whole board at a glance.** Zoomed out, each branch is a dot with
its status in words, so a failed or waiting branch stands out.

<img src="docs/media/overview.png" alt="The board zoomed out to 28%: swarms as small trees of status dots labelled done, needs input, running and failed, each inside its swarm's area">

</td>
<td width="50%" valign="top">

**Your keys.** Change any shortcut in Settings (⌘,, its own window) →
Keybindings: click it, press the new keys. Menus and hints follow.

<img src="docs/media/keybindings.png" alt="Settings → Keybindings: every shortcut with its keys; click one to change it">

</td>
</tr>
<tr>
<td width="50%" valign="top">

**Help where you are.** ⌘/ shows every shortcut beside what the canvas's
words mean: session, branch, swarm, worktree, loop, round.

<img src="docs/media/help.png" alt="The Shortcuts and terms sheet: a glossary of the canvas's words beside every shortcut">

</td>
<td width="50%" valign="top">

**Find anything.** ⌘F searches every conversation; the bar says which
card each match is in, and ↵ flies to the next.

<img src="docs/media/find.png" alt="Find for 'token': 1 of 3 in Design token refresh, the match highlighted in its card">

</td>
</tr>
<tr>
<td colspan="2" valign="top">

**Light or dark.** Settings → General → Appearance: Dark, Light, or Match
system. Either way, colour only means state.

<img src="docs/media/light.png" alt="The same board in the light appearance: white cards on a pale grey canvas, the needs-input card outlined, its header tinted ochre">

</td>
</tr>
</table>

## Features

- **Swarm loops.** Every swarm has a goal and a loop that works toward it,
  from three templates: Repeat until done (one agent repeated until it says
  it's done; the "Ralph" loop), Best-of-N (parallel candidates in their own
  git worktrees, a judge picks a winner) and Implement ↔ Review (until the
  reviewer approves), plus an optional check command (e.g. `cargo test`, run
  only once you approve it). Bounded by round, budget, time and stall
  guards. ⌘K → "New swarm…", then "Loop · <swarm>… → Start loop".
  **Planning mode** (⌘⇧L or "✎ Plan") turns a swarm into its loop's flow
  diagram: click a step to edit it (the bottom bar edits what's selected),
  add steps, drag pass/fail wires between them, undo/redo with ⌘Z / ⌘⇧Z,
  and dry-run the plan first. Prompts say `$goal`, `$round`, `$limit` and
  `$feedback`, and `$step.reply` for an earlier step's result. Save a loop
  to reuse it, or to the repo to share it.
- **Talk to agents.** A docked composer aimed at a branch; permission
  requests and agent questions (AskUserQuestion, MCP forms) as inline cards;
  hook output shown inline; a "needs input" queue (⌘J), and "Allow all
  waiting requests" in ⌘K when several approvals wait (it asks first).
- **Steer agents while they work.** Reply while an agent is mid-turn and
  the message waits under the turn as **queued**, going in at the agent's
  next step (stopping the turn drops it). **⌘↩** instead puts it into the
  running turn at once, marked **steered**. **Ask aside** (hover a branch's
  header → "ask", or ⌘K) has a copy of the agent answer "what are you doing,
  what's left, anything blocking?" without interrupting the branch. The copy
  is told the whole current turn and has no tools, so it can only answer.
  Dismiss it (⎋), or keep the exchange as a branch: your first reply there
  continues from the original agent, tools and all, with the exchange in
  mind. Answered asides survive a restart. A loop takes **loop notes**
  ("stop touching the tests"), before it starts or while it runs, for the
  next round or every round; its agents and judges read them, and nothing
  restarts. **Update note now** has the metadata model sum up a session on
  demand.
- **Review before you merge.** "changes" on a branch's header (or ⌘K →
  Review session's changes) shows its worktree since it branched: files,
  untracked files and a coloured, scrollable diff; click a file to jump to
  it. Merge into the branch you pick, or remove the worktree (and its branch).
  A loop's page offers "Review the winner's changes".
- **Branching conversations.** Each agent session is a tree. Fork with a
  prompt, let the agent explore alternatives in parallel, branch from any
  earlier message, choose a winner and fold the rest.
- **Real terminals.** ⌘T opens your login shell in the session's worktree,
  right on the canvas (full VT emulation via `alacritty_terminal`: colors,
  vim/htop, scrollback, Nerd Font prompt glyphs). Click or ⌘L to type, ⌘E to
  hand the keyboard back to the canvas.
- **Command palette.** Everything is a command: ⌘K reaches every action and
  setting; menus, keybindings, buttons and the composer all dispatch the same
  actions.
- **Keyboard first, your keys.** Arrow keys move between branches, ⌘J
  goes to the next one that needs you, and every shortcut can be changed in
  Settings → Keybindings (menus and on-screen hints follow).
- **Help in the app.** ⌘/ (or Help → Shortcuts and Terms) lists every
  shortcut as you've set it, beside a short glossary of the canvas's words.
- **Bring any ACP agent.** overhead ships none: it runs whatever you
  choose in Settings → Agents (or `$OVERHEAD_AGENT`), else
  `claude-agent-acp` from your PATH. No agent yet? Settings → Agents →
  **Download the Claude adapter** fetches the latest standalone build (with
  the Claude CLI it runs), checks it against the checksum GitHub publishes,
  puts it in overhead's data folder and selects it. overhead looks for a
  newer one at launch and offers **Update** (old versions are removed once
  the new one runs). Settings shows which binary runs, from where, and its
  status.
- **Persistent.** Boards (including which Claude session backs each branch)
  survive restarts and resume where you left off. A file that can't be read
  is kept aside as a `.bad` copy and the top bar says so, instead of
  silently starting empty.
- **Infinite canvas, your order.** Sessions cluster by swarm and git
  worktree (or any grouping you pick) and never overlap. Drag a session by
  its header (zoomed out, by its title) to put it where you want in its
  group, or into another swarm; pin one (⌘K) to keep it first.
  Pan, scroll-to-zoom, level-of-detail, everything animated with springs.
- **What it costs.** The top bar shows what the board's agents have spent,
  by swarm on hover; each session's card shows its own.
- **Light or dark.** Settings → General → Appearance (or match macOS);
  terminals follow too.

> Status: early. See [Platforms](#platforms) for what runs where.

## Platforms

| | Status |
|---|---|
| **macOS** | Where it's used and verified every day. `scripts/install.sh` builds the app bundle. |
| **Linux** | Builds, lints and passes every test (including perf smoke) in CI on Ubuntu, and the app and its terminals have been run and checked under X11 (Xvfb), but not yet on a Linux desktop or Wayland. Shortcuts there are ⌘'s keys moved to Ctrl+Shift (⌘K is Ctrl+Shift+K; ⇧⌘D is Ctrl+Alt+Shift+D; ⌘= and other symbol keys are Ctrl+=), so plain Ctrl keys stay with the terminal; text fields use Ctrl+A/C/V/X. No system notifications or taskbar badge (they're silent there), and no installer: `cargo run --release -p overhead_app`. Needs gpui's system libraries: `pkg-config cmake clang libxkbcommon-dev libxkbcommon-x11-dev libwayland-dev libxcb1-dev libxcb-xkb-dev libx11-xcb-dev libx11-dev libfontconfig1-dev libfreetype-dev libvulkan-dev libasound2-dev libzstd-dev` (Debian/Ubuntu names). Reports welcome. |
| **Windows** | Not built or tested. |

**Accessibility.** overhead is drawn with gpui, which doesn't expose an
accessibility tree yet, so screen readers (VoiceOver) can't read it. What
it does: everything has a keyboard path (⌘K for every command, ⌘J to the
next branch that needs you, arrow keys between branches); text meets WCAG
AA contrast (4.5:1) on the canvas, swarm areas included; and state is never
colour alone (status words on cards and dots, and a ring on dots that need
you when zoomed far out).

## Download

Grab `overhead-vX.Y.Z-macos-arm64.zip` (Apple silicon) from the
[latest release](https://github.com/bengreenier/overhead/releases/latest).
It isn't notarized yet: open it once from System Settings → Privacy &
Security → Open Anyway, or run
`xattr -dr com.apple.quarantine /Applications/Overhead.app`. Releases are cut
by release-plz from Conventional Commits; see [CHANGELOG.md](CHANGELOG.md).

## Quick start

Requirements: Rust (stable, edition 2024), macOS with Xcode command line tools,
and for real agents any [ACP](https://agentclientprotocol.com) agent. For
Claude: an installed, logged-in [Claude Code](https://claude.com/claude-code)
(`claude`) and the `claude-agent-acp` adapter: one click in Settings →
Agents → Download the Claude adapter, or on your PATH (a standalone binary
from its [releases](https://github.com/agentclientprotocol/claude-agent-acp/releases),
or `pnpm add -g @agentclientprotocol/claude-agent-acp`).

```sh
# Try the UI with a scripted demo board (no agent, nothing saved):
cargo run -p overhead_app -- --demo

# Real agents (claude-agent-acp on your PATH, or OVERHEAD_AGENT=/path/to/agent):
# open a repository (defaults to the current directory).
cargo run -p overhead_app -- /path/to/repo

# Opt into ACP protocol v2 (preview): branch from any earlier message,
# agent-reported turn state. Falls back to v1 if the agent lacks it.
cargo run -p overhead_app --features acp-v2 -- /path/to/repo
```

### Install (the overhead you work in)

```sh
scripts/install.sh   # ~/Applications/Overhead.app + ~/.local/bin/overhead
overhead ~/src/your-repo
```

The installed app (release build, its own bundle id and process name
`Overhead`; no agent inside, it uses yours) is separate from dev builds you run with
`cargo run`: dev builds keep their data in `overhead-dev`, so working on
overhead *in* overhead never touches the app you're working in. Re-run the
script to update. Only one overhead edits a board at a time; a second one on
the same repo opens it read-only.

New agent sessions use overhead's permission mode (**Auto** by default;
"Ask first" in Settings → Agents to approve each tool call) and your chosen
model, regardless of your global Claude Code settings.

### Keys

Every ⌘ shortcut here can be changed in Settings → Keybindings (click one,
press the new keys); arrows, scroll and the text-editing keys stay fixed.

| | |
|---|---|
| ⌘K | command palette (everything is in here) |
| ⌘N / ⌘L / ⌘⇧D | composer: new session / reply / fork with prompt |
| ↵ / ⌘↩ | while an agent works: queue a reply for its next step / steer the running turn now |
| ⌘J | next branch needing input |
| ⌘Y / ⌘⇧Y | allow / reject the selected permission request (submit / skip a question) |
| ⌘D | let the agent explore alternatives |
| ⌘⇧↵ | choose the selected branch (fold its siblings) |
| ⌘. | interrupt the selected branch |
| ⌘T | new terminal (focused); ⌘L / click to type into the selected one |
| ⌘E / ⌘V | in a terminal: back to the canvas / paste |
| ⌘C | copy: the selected branch's latest reply, or a terminal's selection (drag; double/triple-click for words/lines). Hover an entry for "⧉ copy" |
| ⌘⇧L | plan the selected swarm's loop (toggle) |
| ⌘Z / ⌘⇧Z | undo a delete, move, pin or plan edit / redo a plan edit |
| ⌘⌥↑ / ⌘⌥↓ | move the selected session earlier / later in its group |
| ⌘F / ⌘G / ⌘⇧G | find on the board / next / previous |
| ← ↑ → ↓ | move between branches on the canvas |
| ⌘, | settings (a window of its own; esc or ⌘W closes it) |
| ⌘/ | shortcuts and terms |
| scroll / drag | zoom at cursor / pan (⇧ or ⌘ + scroll pans) |
| drag a header | move that session within its group, or into another swarm (zoomed out: drag its title) |
| ⌘0 / ⌘1 / ⌘= / ⌘- | fit / 100% / zoom in / zoom out |

## Configuration and data

| | |
|---|---|
| `OVERHEAD_AGENT` | ACP agent binary (default: Settings → Agents, then `claude-agent-acp` on PATH or in `/opt/homebrew/bin`, `/usr/local/bin`, `~/.local/bin`) |
| `CLAUDE_CODE_EXECUTABLE` | the `claude` the adapter runs (default: the one on PATH) |
| `OVERHEAD_DATA_DIR` | where settings and boards are saved |

Data lives in `~/Library/Application Support/overhead/` on macOS
(`$XDG_DATA_HOME/overhead` on Linux), or `overhead-dev/` for debug builds:
`settings.toml` (changed shortcuts sit under `[keybindings]`, e.g.
`zoom_in = ["cmd-k"]`) and per repository `boards/<repo>-<hash>.toml` (an index),
`boards/<repo>-<hash>.sessions/` (one file per session) and a `.lock` held
by the overhead that has it open. Never inside your repo.

## Repository layout

```
crates/
  overhead_app/        the gpui app (this is where the work happens)
    src/
      main.rs          app setup, menus, launch mode
      keymap.rs        every shortcut: defaults, your changes, the rules
      workspace.rs     root view; the single home of action handlers
      canvas.rs        infinite canvas (camera, animation, hit testing)
      layout.rs        pure layout with exact text measurement (text.rs)
      grouping.rs      clustering sessions by swarm/worktree/kind/status
      anim.rs          springs and keyed enter/move/exit tracks
      model.rs         Board, sessions, branch trees, NodeId, AgentUpdate
      commands.rs      every action + the ⌘K registry
      settings.rs      settings, their single definitions table, window
      composer.rs      docked composer; palette.rs ⌘K; input.rs text input
      backend.rs       AgentBackend trait, AgentCommand, MockBackend
      terminal.rs      terminal sessions: PTY + alacritty_terminal emulation
      loops.rs         swarm loops: plan/run model + pure loop engine
      loop_library.rs  saved loops (yours and the repo's); jev.rs judges
      find.rs          find on the board (⌘F); help.rs ⌘/ shortcuts and terms
      forms.rs         agent questions (ACP elicitation) <-> QuestionForm
      acp.rs           ACP backend (v1, and v2 behind `acp-v2`)
      persist.rs       TOML persistence; repo.rs git worktrees; mock.rs demo
    examples/acp_probe.rs  print everything an ACP agent sends
  overhead/            template library crate (placeholder)
scripts/fetch-claude-acp.sh   pinned Claude ACP adapter for CI and test runs (not shipped)
scripts/install.sh            install Overhead.app + the `overhead` command
NOTES.md               decisions, findings and follow-ups (the project log)
.claude/skills/        guides for agents working on this repo (see below)
```

## Development

```sh
cargo test  -p overhead_app [--features acp-v2]
cargo clippy -p overhead_app --all-targets [--features acp-v2]
cargo fmt   -p overhead_app
```

Run both feature sets before calling anything done. Features:
`runtime-shaders` (default; compiles Metal shaders at runtime so the Xcode
Metal Toolchain isn't needed) and `acp-v2`.

### For agents (and humans) coming up to speed

Start with **`NOTES.md`** (why things are the way they are, open follow-ups),
then the skills in `.claude/skills/`:

| Skill | Read it when |
|---|---|
| `overhead-architecture` | designing or placing any change; the invariants |
| `overhead-writing-code` | writing Rust here: recipes for actions, settings, board ops, agent updates; gpui gotchas |
| `overhead-testing` | adding behavior or fixing bugs; fixtures and commands |
| `overhead-run-and-verify` | seeing changes in the running app, driving it, perf and cost checks |
| `overhead-acp-agents` | anything touching agents, ACP, the adapter, v1/v2, board tools, the bridge, the metadata model |
| `overhead-loops` | swarm loops: plans, steps, judges, checks, planning mode |
| `overhead-workflow` | always: NOTES.md each turn, definition of done, PRs and merging |

## License

Dual-licensed under MIT or Apache-2.0, at your option.
