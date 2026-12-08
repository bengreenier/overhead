+++
title = "Getting started"
description = "Install overhead, try the demo board, open a repository."
weight = 1
+++

## Download

Download `overhead-vX.Y.Z-macos-arm64.zip` from the
[latest release](https://github.com/bengreenier/overhead/releases/latest)
(Apple silicon), unzip it, and move **Overhead.app** to Applications. Each
release lists what changed and carries a `.sha256` to check the download
against.

The app isn't notarized yet, so macOS stops the first launch. Open it once
from System Settings → Privacy & Security → **Open Anyway**, or clear the
download flag in Terminal:

```sh
xattr -dr com.apple.quarantine /Applications/Overhead.app
```

macOS is where overhead is used and verified every day; see
[Platforms](@/docs/platforms.md) for Linux and Windows. For the `overhead`
command (open a repository from your terminal), build from source below.

## Build from source

You need Rust (stable, edition 2024) and, on macOS, the Xcode command line
tools.

```sh
git clone https://github.com/bengreenier/overhead
cd overhead
scripts/install.sh   # ~/Applications/Overhead.app + ~/.local/bin/overhead
```

Re-run the script to update. The installed app is a release build with its
own bundle id; it carries no agent of its own and uses yours.

## Try the demo board

The demo runs a scripted board: no agent, no repository, nothing saved. It's
the quickest way to see the canvas.

```sh
overhead --demo
```

## Open a repository

```sh
overhead ~/src/your-repo
```

overhead opens the board for that repository (the current directory if you
leave it out). Only one overhead edits a board at a time; a second one on the
same repository opens it read-only.

On an empty board, type what you want the first agent to work on in the bar
at the bottom and press ↵. To use real agents you need one installed; see
[Agents](@/docs/agents.md). For Claude, that's an installed, logged-in Claude
Code plus its ACP adapter, which Settings can download for you.

## Your first five minutes

1. Press <kbd>⌘N</kbd> and describe a task. The agent's conversation appears
   as a card on the canvas.
2. When a card turns amber it needs you. Press <kbd>⌘J</kbd> to fly to it,
   answer in the bar at the bottom, and press ↵.
3. Press <kbd>⌘⇧D</kbd> on a branch to fork it with a different idea, and let
   both run side by side.
4. Scroll to zoom out and see the whole board at a glance.
5. Press <kbd>⌘K</kbd> for every command, or <kbd>⌘/</kbd> for every
   shortcut and what the canvas's words mean.
