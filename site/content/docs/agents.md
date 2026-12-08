+++
title = "Agents"
description = "Which agent overhead runs, the Claude adapter, permissions and models."
weight = 6
+++

overhead ships no agent. It reaches agents over the
[Agent Client Protocol](https://agentclientprotocol.com) (ACP), with Claude
Code as the first.

## Claude Code

You need an installed, logged-in [Claude Code](https://claude.com/claude-code)
(`claude`) and its ACP adapter, `claude-agent-acp`. The easy way:
**Settings → Agents → Download the Claude adapter** fetches the latest
standalone build, checks it against the checksum GitHub publishes, puts it in
overhead's data folder and selects it. overhead looks for a newer one at
launch and offers **Update**.

You can also put a standalone `claude-agent-acp` from its
[releases](https://github.com/agentclientprotocol/claude-agent-acp/releases)
on your PATH.

## Which agent runs

In order: `$OVERHEAD_AGENT` when it's set, then the agent chosen in
Settings → Agents, then `claude-agent-acp` on your PATH or in
`/opt/homebrew/bin`, `/usr/local/bin` or `~/.local/bin`. Settings shows
which binary runs, from where, and its status.

## Permissions

New sessions use overhead's permission mode, regardless of your global
Claude Code settings. Pick it on the first-run screen or in Settings →
Agents:

- **Ask first**: agents ask before every edit and command.
- **Accept edits**: agents edit files freely and ask before commands.
- **Plan only**: agents read and propose; they change nothing.
- **Auto** (the default): agents act on their own and ask only before risky
  actions.

## Models

Choose the model new sessions use in Settings → Agents. Each card shows its
model ("opus 5.5", the full name on hover), how full its context is, and
what it has cost.

## Outside agents

Settings → Board tools → "Let outside agents use the board" lets an agent
running elsewhere read and act on the board through overhead's MCP server:

```sh
claude mcp add overhead -- overhead mcp
```
