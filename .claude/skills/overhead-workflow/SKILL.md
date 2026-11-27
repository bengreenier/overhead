---
name: overhead-workflow
description: Working agreements for developing overhead — keeping NOTES.md current every turn, verifying before claiming done, reporting cost and test counts honestly, research-before-building, and how to scope and finish a change. Use at the start of any task in this repo and before reporting results.
---

# Working on overhead

## Every turn

- **Update `NOTES.md`** at the repo root when the turn produced anything worth
  keeping: a decision and its reason, a finding about an external system
  (gpui, ACP, Claude), a follow-up, a gotcha. Edit existing entries rather
  than duplicating; tick or remove follow-ups that are done. Sections:
  *Running*, *Follow-ups*, dated feature/finding sections, *Decisions*.

## Before building on an assumption

- Read the dependency's real source, not memory: gpui examples under
  `~/.cargo/registry/src/*/gpui-0.2.2/examples/`, crate sources via
  `curl https://crates.io/api/v1/crates/<name>/<ver>/download`, npm packages
  via `npm pack` into a scratch dir (read only — don't run them).
- For agent behavior, run a small probe (`examples/acp_probe.rs`) before
  writing app code against it.
- Check freshness: packages get renamed/deprecated (e.g.
  `@zed-industries/claude-code-acp` → `@agentclientprotocol/claude-agent-acp`).

## Definition of done

1. `cargo fmt`, clippy (`--all-targets`) and tests clean for default **and**
   `--features acp-v2` (see `overhead-testing`).
2. Anything user-visible verified in the running app, with screenshots read
   back (see `overhead-run-and-verify`). If you couldn't verify something,
   say so explicitly.
3. Bugs found while verifying are fixed *and* get a regression test.
4. NOTES.md updated.
5. The report says what changed, what was verified and how, what wasn't, real
   test counts, and approximate agent cost if real agents were used.
6. A PR is open (see Git), with a screenshot if anything visible changed.

## Scope and design

- Prefer fixing the root cause over patching symptoms; when you do take a
  shortcut (e.g. a temporary remap instead of stable ids), say so at the time
  and log it as a follow-up.
- Introduce stable identities and abstractions *before* the first feature
  that needs them, not after.
- Gate unstable protocol features behind Cargo features (`acp-v2`) with a
  fallback, until they stabilize.
- Keep `--demo` working: the mock backend should exercise new agent features
  so UI work doesn't require paid agent calls.

## Git

When work is complete and verified (definition of done above), commit and
open a PR without being asked; never commit unverified work. Merge only
when the user says to.

- **Conventional Commits** for messages and PR titles (`feat(canvas): …`,
  `fix: …`, `ci(perf): …`, `docs(readme): …`). Branch off `main` first; one
  change per PR. End commit messages and PR bodies with the attribution
  lines from the session instructions.
- **Open PRs with REST**: `gh pr create` (GraphQL) is flaky here, so use
  `gh api repos/<owner>/<repo>/pulls -f title=… -f head=… -f base=main -f
  body=…`.
- **A screenshot in every PR that changes something visible.** Images go on
  the orphan branch `pr-screenshots` (never `main`), resized to 1440 px,
  and the body links `https://github.com/<owner>/<repo>/blob/pr-screenshots/<name>.png?raw=true`.
  See `overhead-run-and-verify` → "Screenshots and recordings".
- Run `cargo fmt` after *any* edit (including sed one-liners): CI's Format
  check fails otherwise. `Cargo.lock` is committed; keep it in step with
  dependency changes.
- **No force-push** (the permission classifier blocks it) and no rebasing
  shared branches: bring `main` in with `git merge origin/main`.

### Merging (when the user says "merge")

1. For each PR, in dependency order: merge `origin/main` into its branch
   (NOTES.md conflicts: keep both sides, main's first; anything else, stop
   and resolve by hand), push, then squash-merge with REST:
   `gh api -X PUT …/pulls/<n>/merge -f merge_method=squash -f
   commit_title="<title> (#<n>)"`. It can 502 or say "merge already in
   progress": retry a few times, checking `"merged":true`.
2. Don't wait for CI to go green first; verify instead: pull `main` and run
   fmt, clippy and tests for both feature sets locally.
3. Then start CI on `main` (`gh workflow run pr_validation.yaml --ref
   main`). If it fails, read `gh run view <id> --log-failed`, reproduce
   locally (Linux CI has no global git identity, no Metal, etc.) and fix in
   a new PR. The perf smoke step is informational and never fails the
   build; don't chase its numbers.
4. Delete a branch only after `gh pr view <n> --json state` says `MERGED`
   **and** no open PR targets it (deleting a PR's head closes it; deleting
   its base closes the PRs on top).

Stacked PRs (B based on A's branch): CI only runs for PRs targeting `main`.
After A is merged, retarget B (`gh api -X PATCH …/pulls/<B> -f base=main`),
merge `origin/main` into B (conflicts are usually A's own lines: keep B's
side) and push.
