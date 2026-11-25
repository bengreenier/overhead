---
name: overhead-workflow
description: Working agreements for developing overhead — keeping NOTES.md current every turn, the no-Node rule, verifying before claiming done, reporting cost and test counts honestly, research-before-building, and how to scope and finish a change. Use at the start of any task in this repo and before reporting results.
---

# Working on overhead

## Every turn

- **Update `NOTES.md`** at the repo root when the turn produced anything worth
  keeping: a decision and its reason, a finding about an external system
  (gpui, ACP, Claude), a follow-up, a gotcha. Edit existing entries rather
  than duplicating; tick or remove follow-ups that are done. Sections:
  *Running*, *Follow-ups*, dated feature/finding sections, *Decisions*.
- **Don't add Node** (or anything that needs it at runtime). Prefer Rust or
  self-contained binaries.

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
open a PR without being asked; never commit unverified work. Use Conventional Commits (`feat(acp): …`,
`fix: …`, `ci: …`, `docs: …`) for messages and PR titles. Branch off `main` first and end the
message with the attribution line from the session instructions.
`Cargo.lock` is committed; keep it updated with dependency changes.

GitHub's GraphQL API is flaky here: if `gh pr create` fails, create the PR
with REST (`gh api repos/<owner>/<repo>/pulls -f title=… -f head=… -f
base=main -F body=@file`). Merges can 502 or say "merge already in
progress": retry `gh api -X PUT …/pulls/<n>/merge -f merge_method=squash`
a few times, checking `"merged":true`, before assuming it failed. Run
`cargo fmt` after *any* edit (including sed one-liners): CI's Format check
fails otherwise.

Merging PRs (when asked): wait for CI, merge only on green, then confirm
`gh pr view <n> --json state` says `MERGED` **before** deleting the branch.
Deleting the head branch of an unmerged PR closes it. If CI fails, read
`gh run view <id> --log-failed`, reproduce locally (Linux CI has no global
git identity, no Metal, etc.), fix, push, and wait again.

Stacked PRs (B based on A's branch): CI (`pr_validation`) only runs for PRs
targeting `main`. Squash-merge A, retarget B (`gh api -X PATCH
repos/<owner>/<repo>/pulls/<B> -f base=main`), then `git merge origin/main`
into B's branch (conflicts are usually A's own lines: keep B's side) and
push. Don't rebase + force-push: force-pushes are blocked by the permission
classifier. The push starts B's CI; if a bare retarget doesn't, close and
reopen B. Delete A's branch only once A is `MERGED` **and** no open PR targets it
(deleting a PR's base branch closes that PR).
