# Vendored: Markdown only

Copied from https://github.com/pbakaus/impeccable at `9e460a87ef338ee9d12c7beed8fedc597a5af5f7`
(`.claude/skills/impeccable/SKILL.md` and `reference/*.md`), Apache 2.0
(see LICENSE).

**The `scripts/` launcher and its downloaded binary are deliberately not
vendored**, and overhead has no Node. So:

- Always take SKILL.md's **"Launcher unavailable"** path: say context loading
  didn't run, read PRODUCT.md / DESIGN.md if present, then the playbook.
- Never run `npx impeccable …` (login, install, update) or ask the user to
  sign in; skip any step that needs `impeccable <verb>` (detect, shot,
  live, generate, build-phase, comp-diff, hooks, pin).
- overhead is a native gpui app: the surface mode is **Operate**. Prefer the
  native references (`audit.native.md`, `adapt.native.md`, `operate.md`)
  and verify by screenshot per the overhead-run-and-verify skill (capture by
  window id) instead of the web `shot` command.
- CSS/HTML specifics translate to gpui: tokens live in `theme.rs`.
