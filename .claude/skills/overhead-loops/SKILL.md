---
name: overhead-loops
description: How swarm loops work in overhead_app — LoopPlan/LoopRun, templates (Ralph, Best-of-N, Implement ↔ Review, Custom), step graphs (Agent/Judge/Check with pass/fail edges), guards, judges (agent + submit_verdict, VERDICT lines, Jev), check commands, planning mode, merge/cleanup, and how the pure engine is driven and tested. Use when touching loops.rs, jev.rs, the planning inspector, loop palette items, or anything that starts, judges or finishes a run.
---

# Swarm loops

A loop is what makes a swarm more than a pile of sessions: a goal, a plan of
steps, guards, and a run that keeps going until the goal is met or a guard
trips. All of it lives in `loops.rs`; history and reasons are in `NOTES.md`
("Swarm loops, phase 1", "Planning mode", "Loop templates").

## The model

- `Swarm.plan: LoopPlan`: template, prompt, carry, done marker, `Guards`,
  model, and `steps: Vec<Step>`. Every edit bumps `rev`. Edits go through
  `LoopChange` → `LoopPlan::apply` (then `normalize`), never by poking
  fields.
- `Swarm.run: Option<LoopRun>`: at most one. `state` (`RunState`, ending in
  `Finished(FinishReason)`), per-iteration `history` (`IterationRecord`),
  and `tokens`: where the run is. A `Token` (stable `id`) holds its `step`,
  the `active` sessions (with their `Role`), `candidates`, `checks`, a
  pending `awaiting_approval`, the judge's `verdict`, `asking`, `merging`,
  and for a parallel branch its `lane`, `group`, `split`, `placement`
  (worktree), `branch` and own `head`; `outer` stacks the branches it is
  nested in (`Frame`s, restored innermost first as inner Joins finish);
  `join` (`JoinWork`) is a Join's merge in flight; `resume` marks a step a
  restart cut off. Outside a Split there's one token. Engine
  functions take a token id (`tid`) and every report carries one
  (`CheckReport.token`, `MergeReport.token`, `jev_done(…, token, …)`);
  `run.active()` / `checks()` / `awaiting_approval()` / `asking()` span all
  tokens. Per-token reads: `candidates(tid)`, `head_of(tid)`,
  `head_branch_of(tid)`, `placement_of(tid)`; move with `run.at(tid,
  step)`. Saves from before tokens are migrated in `settle_after_load`.
- **Templates** (`LoopTemplate`) generate the steps (`preset_steps`):
  - `Ralph`: one agent repeated until its reply contains the marker
    (`<promise>DONE</promise>`).
  - `BestOfN`: N workers in their own worktrees, a judge picks the winner;
    the next round builds on the winner's branch.
  - `ImplementReview`: an implementer and a reviewer whose feedback drives
    the next pass.
  - `Custom`: any step edit in planning mode switches to this; it is never
    regenerated from template parameters again.
- **Steps** form a graph: `Step { work, exits }`, where each `Exit` maps an
  `Outcome` (`Pass` / `Fail` / `Named(String)`, saved as a plain string) to
  `Next::Step(id)` or `Next::Finish` (`step.exit(&outcome)`,
  `step.outcomes()`). An exit's optional `max` caps how often it's taken
  **per round** (`run.taken`, cleared in `advance`); after that the outcome
  goes to `then` (`exit.fallback()`, Done when unset; a fail that ends there
  is "“Check” still fails after 3 retries"). A cap on an exit back to the
  entry never applies, and `problems()` says so. The **first step is the
  entry**: going back to it (or finishing) ends a round; any other exit,
  even to an earlier step, stays in the round. List order is display only.
  Plans saved with `on_pass` / `on_fail` are migrated by `normalize`.
  - `Agent { prompt, workers, carry, decides }`: `carry` is Fresh / Same
    conversation / Fork previous; `decides` makes the marker the pass test.
  - `Judge { prompt, options }`: reviews the latest work (agent or Jev).
    `options` are named outcomes ("needs tests"): the judge's prompt gets a
    line listing them, `submit_verdict`'s `verdict` enum includes them
    (`AgentDefaults.verdict_outcomes` → `app_tools::Offer.outcomes`), and
    `parse_verdict` keeps any other `VERDICT: <word>` in `Verdict.outcome`.
    The engine matches it loosely (`same_name`); an unknown name is a fail.
    Jev can only pass or fail.
  - `Human { prompt, options }`: the run stops and asks you. The question
    goes on the latest work's card as a `QuestionForm` (`human_form`: one
    pick per outcome, "Approve" / "Send back" / options, each saying where
    it goes, plus optional feedback typed first), so ⌘J, the pulse and
    notifications find it with no extra code. `token.asking` holds the
    card; `asked_by_loop` lets `Workspace::respond_to_form` send the answer
    to `human_done` instead of the agent (Skip = send back, Cancel = stop).
    `withdraw_question` takes it down on answer / Stop / finish / Start.
    Needs an agent step before it (`problems()`).
  - `Merge`: merges `run.head_branch` (the judge's winner), else the head's
    worktree branch, into the run's checkout via `LoopEffect::Merge` →
    `repo::merge_branch` → `merge_done`. Nothing to merge passes; a
    conflict or dirty checkout fails (default exit: stop). Sets
    `run.merged`, so the finish-time auto-merge skips it.
  - `Split { lanes }` / `Join { wait }` (inserted together as
    `NewStep::Parallel`): entering a Split makes one worktree per lane
    (`make_worktree`, from `head_branch_of`) and one token per lane, each
    following its lane's exit. Lane agents get a "commit your changes"
    suffix and "↺ 1.lane" titles. A lane that reaches the Join `arrive`s
    and waits; `JoinWait::All` / `Any` / `First` decide, then `collapse`
    turns the branches back into one token. A pass merges the counted
    branches into a fresh join worktree (`LoopEffect::Merge` with
    `branches`), and the run goes on there with `head_branch` = the join's
    branch (so a later Merge step merges it). A fail takes the Join's fail
    exit. A lane leaving for Done or the entry collapses everything too.
    Inside a lane anything goes: fan-out (`start_candidates` branches from
    the lane; a judge's winner becomes the lane's `branch` / `placement`;
    with no judge `pick_candidate` takes the first that didn't fail a
    check), Merge (merges into the checkout one at a time: a second
    waits `queued` until `merge_done` runs `start_queued`), and Splits
    (child tokens push the parent's `Frame` onto `outer`; `arrive` counts
    a sibling that split again as in only once its own branches joined;
    `collapse(.., Some(group))` removes the group's tokens and their
    descendants and pops the frame; the inner Join's worktree branches from
    the outer lane's branch, and its result becomes the lane's branch).
    `branch_region` walks nested Splits as part of a lane, continuing after
    their Join. `parallel_problems()`: each Split has a Join of its own,
    lanes don't share steps or lead back to their Split, and only a Split's
    own lanes lead into its Join (`follow` also refuses a lane reaching a
    Join that isn't `join_of(token.split)`). New steps added inside a lane
    get fail edges within it (`branch_at`). Worktrees come from
    `new_worktree` (adds `-2`, … when a name is taken; records them in
    `run.made` for `cleanup_plan`). A restart mid-branches keeps them: each
    busy token gets `resume`, Resume re-enters its step in its own worktree
    (a fan-out gets fresh candidate worktrees), tokens at their Join stay;
    `remap_worktrees` (called from `persist::reconcile_worktrees`) keeps
    every saved worktree id pointing at the right place.
  - `Check { command, codes }`: shell command, exit 0 passes; needs the
    user's approval before it first runs (`LoopControl::Approve`). `codes`
    (`CodeOutcome { code, outcome }`, edited as "2 = flaky, 3 = needs setup",
    `parse_codes`) turn exit codes into named outcomes; codes may share a
    name. `repo::run_check` returns the code (`None` = killed / timed out /
    couldn't run → plain fail); with several candidates any pass passes,
    else the first failure's named code decides.
- **Per-step settings** (`Step.model`, `.mode`, `.timeout`, all
  `None` = the loop's): `overrides(plan, Some(step), env)` / `with_step`
  for agents and judges (also in `reconfigure`), `timeout` (minutes, 0 =
  none) for checks. Inspector rows "Model", "Permissions", "Timeout".
- After a restart, a question or merge in flight sets `run.resume_step`:
  Resume enters that step again instead of retrying the round.
  `settle_after_load` returns the sessions whose turns were cut off, and
  `Board::settle_after_load` marks them idle (the loop starts new ones, so
  they don't show "needs input").
- **Step results**: `follow` records what each step produced as a
  `StepResult` in `run.results` (one per step, latest wins, kept across
  rounds): `reply` (agent's final message, numbered per candidate; a judge's
  reply), `feedback` (judge feedback, check failure), `output` (check),
  `outcome`, `branch`. Prompts read them as `{{name.field}}`, where `name`
  is `step_name(title)` ("Write tests" → `write_tests`), filled by
  `LoopPlan::fill_results` before the built-in `{{goal}}`… (a step that
  hasn't run yet fills as empty). Renaming a step rewrites references
  (`rename_refs`); `problems()` flags unknown steps/fields, ambiguous names
  and steps that never run. `result_variables(step)` feeds the inspector's
  "Results it can use" (`StepControl::Note`) and the composer hint, marking
  steps that can only have run last round. A judge picks its evidence the
  same way: `{{spec.reply}}` in its prompt.
- **Guards**: `max_iterations` (5), `budget_usd` ($5), `max_minutes` (60),
  `stall_after` (2 identical replies), `check_timeout_minutes` (10),
  `max_agents` (none): a token whose step would exceed it is `queued` and
  `start_queued` starts it when there's room. Time limit and Stop reach
  every branch.
  `spent()` sums every session the run touched, this round's included.
  On a local model (`AgentDefaults.costs_are_estimates`) costs are list
  price estimates: the budget never trips and the header hides them.
  Rounds check iterations and budget in `advance`; a cycle inside a round
  (Check ↔ Fix) is checked in `within_round_guards`: the budget, and at most
  `max_iterations` entries per step per round (`run.visits`), so an exit
  cap ≥ `max_iterations` could never reach `then`; `problems()` says so.
- **Guided setup**: `Recipe { done: DoneWhen, attempts, effort }` (palette
  "New swarm…" → `SetUpLoop`) picks a template and guards.

## How the engine is driven

The engine is **pure**: it reads and edits the `Board` through its methods
and returns `Vec<LoopEffect>`; the workspace performs them.

| Engine call | Called by the workspace when |
|---|---|
| `control(board, swarm, LoopControl, env)` | Start / Pause / Resume / Stop / Approve |
| `tick(board, env)` | after agent updates are applied (backend poll), while any run is unfinished |
| `check_done(board, CheckReport, env)` | a `RunCheck` command finished (or timed out) |
| `jev_done(...)` / `resume_jev(...)` | a Jev request answered / was lost across a restart (`jev_waiting`) |
| `reconfigure(board, defaults)` | agent defaults change (mode/model) for live loop sessions |
| `settle_after_load` | via `Board` load: a running run comes back Paused, and a half-done iteration is retried from its first step on Resume |
| `merge_plan` / `cleanup_plan` | finishing: merge the winner's branch, remove loop worktrees |

`LoopEffect` is `Agent(AgentCommand)`, `RunCheck { cwd, command, timeout, … }`
or `Jev { candidates, pass_at, … }`. Results come back with the same
`(swarm, iteration, step[, key])` so a stale answer can be ignored.
`LoopEnv` carries what the engine can't know: agent defaults, model label,
`now`, `cwd_for`, and `make_worktree` (creates `overhead/<name>` branches).

## Judging

- **Agent judge:** gets the judge prompt and, when the agent supports MCP
  over ACP, the app's `submit_verdict` tool (`app_tools.rs`); otherwise it
  answers with `VERDICT: PASS|FAIL`, `WINNER: n`, `FEEDBACK:` lines.
  `parse_verdict` handles both; keep them in sync. The tool carries
  `_meta: {"anthropic/alwaysLoad": true}`: Claude Code hides MCP tools
  behind ToolSearch otherwise, and a judge that sees only the name writes
  VERDICT lines or calls it blind with invented arguments. Keep the lines
  as the fallback (agents without MCP over ACP); don't require the tool.
- **Jev judge** (`JudgeWith::Jev`, `jev.rs`): one HTTPS request with the
  goal and each candidate's evidence (final message, check result, git
  changes; Jev can't read files). Passes when p(achieved) ≥ `pass_at`.
  Who answers is `Settings.jev_provider` (`JevProvider`): TypeSafe (needs
  `TYPESAFE_API_KEY`/`JEV_API_KEY`), Ollama (`<OLLAMA_HOST>/v1/systemone`,
  default model `kev:latest`, no key; Ollama 0.35+, `ollama pull kev`), or
  Custom (`jev_endpoint`, key sent if set). `jev_endpoint` / `jev_model`
  empty = the provider's default; `JevConfig::missing()` says why it can't
  ask. Test runs: `jev_provider = "Ollama"` in the scratch settings.toml.

## Loop notes (steering a loop without restarting it)

Editing a running loop's plan pauses it and restarts every mid-step agent,
so the human steers with notes instead. `LoopNote { text, every_round,
used_in }` lives on `LoopRun::notes` while a run is going, or on
`Swarm::loop_notes` before one starts (Start moves them into the run).
`loops::notes`/`notes_mut` pick whichever applies, and `add_note` adds one.
Every Agent step's prompt gets "Notes from the human watching this loop:"
with one bullet per note (`LoopRun::notes_for`). Judges get them with "weigh
them in your verdict" (`start_judge`). A one-round note belongs to the round
that first used it, so every worker in that round sees it, and is dropped
after (`notes_used`). Nothing pauses or restarts. The palette's "Loop ·
<swarm>…" page adds and removes notes, and the rail shows "· N notes".
Test: `notes_reach_the_next_rounds_prompt_without_a_restart`.

## Saved loops (`loop_library.rs`)

- Files: `<data dir>/loops/<slug>.toml` (yours, every board) and
  `<repo>/.overhead/loops/` (shared with the repo), beside the three
  built-ins (`built_ins()`). A file is `name`, `description`, `[plan]` (a
  bare `LoopPlan` file loads too, named by its file). `to_toml` /
  `from_toml` drop check approvals (`portable`): whoever runs a loop
  approves its commands. `list()` returns entries plus parse errors;
  `find()` is case/punctuation-insensitive, yours over the repo's over
  built-ins, and built-ins answer to ralph / best_of_n / implement_review.
- Applying one: a built-in is `LoopChange::Template` (keeps the swarm's
  prompts and settings); a saved loop is `LoopChange::Plan` (replaces the
  plan, keeps this swarm's `approved` and `rev`). Not while a run is going.
- ⌘K: "New swarm from a saved loop…" (then asks the goal), and per swarm
  "Save loop as…" / "Save loop to this repo…" (composer
  `ComposerMode::SaveLoop`), "Use a saved loop…", "Copy loop as TOML",
  "Paste loop from clipboard", "Export loop to a file…" / "Import loop
  from a file…" (gpui `prompt_for_new_path` / `prompt_for_paths`).
  `CommandContext.loops` is listed fresh each time the palette opens
  (`Workspace::loop_library`). The planning inspector repeats these under
  Template, from `Workspace::saved_loops` (re-read when planning opens and
  after saves).
- Agents save with `save_loop` (to mine or repo); the repo, or replacing a
  saved loop, goes through `ask_or_run` (`BoardAction::SaveLoop`).
- Agents: `list_loop_templates` (all loops; `name` or `swarm` → that loop
  as JSON) and `configure_loop` with `template` (any loop's name) or
  `steps` (`from_json`: string ids, `kind`, settings, `exits` to ids or
  "done", `{to, max, then}` for capped exits; pass defaults to the next
  step, fail to done; `JSON_HELP` is the format's description in the tool
  schema). Whole-plan changes apply first, other settings on top; the
  reply lists `problems()`. `approve_check` takes a `command` (or the one
  the run waits on, else the first unapproved check step's).

## Editing on the diagram and dry runs

- `PlanGraph` steps carry `ports` (`PlanPort`: outcome, label, where it
  leads) and `problems` (`step_problems`). Cards draw the ports; dragging
  one (`canvas::PortDrag`) onto a card dispatches `StepChange::Exit`; × on a
  port is `StepChange::Unwire`. The selected card has a delete × and an
  "Add after" toolbar (`render_add_toolbar`). Card height includes
  `PLAN_PORT_ROW` when a step has ports.
- Undo: `Workspace::change_plan` records the plan before every undoable
  change in `plan_history`; `step_plan_history` undoes / redoes (⌘Z /
  ⇧⌘Z in planning). Route plan edits through `change_plan`, not
  `board.update_loop`, so they can be undone.
- `dry_run.rs`: `DryRun::start` copies the swarm into a private board and
  starts the real engine there; `waiting()` lists each token's choices,
  `pick(token, outcome)` feeds the matching fake result (reply with or
  without the marker, `VERDICT:` lines, check exit codes, a Human answer,
  a merge result). The canvas highlights `Workspace::dry_run`'s steps
  (`CanvasView::set_dry_run`).

## Planning mode and the inspector

⌘⇧L or "✎ Plan" turns a swarm into its loop's flow diagram
(`LoopPlan::graph` → `PlanGraph`) with an inspector. The inspector and the
⌘K loop items are generated from **one table each**: `fields()` (plan-level
`LoopField`s) and `step_fields()` (the selected step's editor; "Where it
goes" is `StepControl::Exits` → one `ExitRow` per outcome: destination,
limit, then, and `LoopChange::InsertStep` to put a step on that path). Add a loop
parameter there, not in the UI, and both surfaces get it. `problems()`
lists what would stop a plan from starting (unwired outcomes, missing
steps, a judge that's the entry or has no agent upstream, no pass path to
Done); show it, don't duplicate it. Graph walks (`reachable`, `back_edges`)
follow `step.takeable()`, never a non-deciding agent's leftover fail exit. The diagram (`layout::plan_positions`) puts steps in columns
by depth over forward edges and stacks steps sharing a column; loop-backs
(`PlanEdge.back`, found by walking the graph) dip under the rows, or arc
over the top (`over`) when a step sits under one of their ends.

## Adding loop behavior

1. Model it: a `LoopPlan`/`Step` field (`#[serde(default)]`, old boards
   must load) plus a `LoopChange`/`StepChange` variant handled in `apply`.
2. Expose it: a `LoopField` or `StepField` row (and `graph()` if it should
   show on the diagram).
3. Engine: change `tick`/`control`/`check_done`, returning effects rather
   than doing I/O. New I/O = a new `LoopEffect` variant handled in
   `Workspace::apply_loop_effects`, reported back through an engine call.
4. Mock: make `--demo` able to exercise it where practical.
5. Tests (in `loops.rs`): `random_plans_always_end_within_their_guards`
   fuzzes random plans with random outcomes: keep it passing (no hang
   with nothing to wait for, guards hold). `board_with_swarm()`, `env(now)`,
   `fake_worktree`, and `reply(board, &target, "…")` to finish an iteration;
   assert on the effects returned and on `run.state`/`history`. Cover the
   guard that stops it and a restart (`settle_after_load`).

## Verifying in the app

`--demo` has auth-rewrite on "Repeat until done" and perf-sweep on a
custom loop that branches after its check (Measure → Check → Review, or
Optimize → Check), neither started.
Starting one with real agents costs money; use `scripts/with-ollama.sh` and a
throwaway repo (see `overhead-run-and-verify`) and keep `max_iterations`
small. Check commands need approval in the UI before they run.
