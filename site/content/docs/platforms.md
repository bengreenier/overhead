+++
title = "Platforms and accessibility"
description = "What runs where, and what overhead does for keyboard and contrast."
weight = 9
+++

## Platforms

| | |
|---|---|
| **macOS** | Where overhead is used and verified every day. |
| **Linux** | Builds and passes every test in CI on Ubuntu, and has been run under X11, but not yet checked on a Linux desktop or Wayland. Shortcuts move ⌘ to <kbd>Ctrl</kbd>+<kbd>⇧</kbd> (⌘K is Ctrl+Shift+K), so plain Ctrl keys stay with the terminal. No system notifications or installer yet: `cargo run --release -p overhead_app`. Reports welcome. |
| **Windows** | Not built or tested. |

## Accessibility

overhead is drawn with gpui, which doesn't expose an accessibility tree yet,
so screen readers (VoiceOver) can't read it. What it does today:

- Everything has a keyboard path: <kbd>⌘K</kbd> for every command,
  <kbd>⌘J</kbd> to the next branch that needs you, arrow keys between
  branches.
- Text meets WCAG AA contrast (4.5:1) on the canvas, swarm areas included,
  in both appearances.
- State is never colour alone: status words on cards and dots, and a ring on
  dots that need you when zoomed far out.
