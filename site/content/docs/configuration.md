+++
title = "Configuration and data"
description = "Environment variables, and where settings and boards live."
weight = 8
+++

## Environment

| Variable | |
|---|---|
| `OVERHEAD_AGENT` | the ACP agent binary to run (see [Agents](@/docs/agents.md)) |
| `CLAUDE_CODE_EXECUTABLE` | the `claude` the adapter runs (default: the one on PATH) |
| `OVERHEAD_DATA_DIR` | where settings and boards are saved |

## Where things live

Data lives in `~/Library/Application Support/overhead/` on macOS
(`$XDG_DATA_HOME/overhead` on Linux). Never inside your repository.

- `settings.toml`: your settings. Changed shortcuts sit under
  `[keybindings]`, for example `zoom_in = ["cmd-k"]`.
- `boards/<repo>-<hash>.toml`: a board's index, one per repository.
- `boards/<repo>-<hash>.sessions/`: one file per session.
- a `.lock` held by the overhead that has the board open.

Boards, including which agent session backs each branch, survive restarts
and resume where you left off. A file that can't be read is kept aside as a
`.bad` copy and the top bar says so, instead of silently starting empty.

Development builds keep their data in `overhead-dev/`, so working on overhead
*in* overhead never touches the app you're working in.
