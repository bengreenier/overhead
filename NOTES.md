# Notes

Running log of decisions, findings and follow-ups for overhead. Newest
sections first within each heading.

## Running

```sh
./scripts/fetch-claude-acp.sh            # once: pinned, checksummed adapter
cargo run -p overhead_app -- [repo-dir]  # real agents over ACP (default: cwd)
cargo run -p overhead_app -- --demo      # scripted demo board, no agent
```

The agent is found via `$OVERHEAD_AGENT`, then Settings → Agents, then
`claude-agent-acp` on `PATH` (or the usual bin folders). The adapter runs the
Claude Code it ships with; overhead no longer points it at the `claude` on
`PATH` (adapters from v0.114.0 refuse an older one).

## Onboarding

`README.md` is the entry point. Development guides live as project skills in
`.claude/skills/` (`overhead-architecture`, `-writing-code`, `-testing`,
`-run-and-verify`, `-acp-agents`, `-workflow`). Keep them current when an
invariant, recipe or workflow changes — they're how future agents learn the
project.

- Dogfooding (2026-11-25): development moves into overhead itself.
  `scripts/install.sh` installed `~/Applications/Overhead.app` (ad-hoc
  signed: osascript notifications) and `~/.local/bin/overhead`; open the
  repo with `overhead ~/src/overhead`. Rebuild with `scripts/install.sh`
  after merges (quit Overhead first). Session rules that lived only in chat
  are now in the skills: clipboard save/restore, REST fallback and merge
  retries for GitHub, merge-not-force-push for stacked PRs, fmt after any
  edit.

## Follow-ups

- [x] Performance plan (2026-11-26; done in #74–#81): `docs/perf/plan-2026-11-26.md`.
      Rendering hasn't regressed since the stress report (144 sessions
      streaming 24% CPU; 1,024 streaming 50%, 85 fps panning). Newly found:
      the save snapshot (23–149 ms at 1,024 sessions, every 5 s while dirty)
      and metadata job scanning (11–60 ms every 2 s when on) run on the UI
      thread and scale with the board. Order: fix the harness (its summary
      disagrees with its own log) → incremental, off-thread saves → reap idle
      `claude` processes (~320 MB each) → lazy/incremental metadata jobs →
      a per-frame relayout budget → animations (the 100 ms zoom-transition
      stall, cheaper paths zoomed out, one GPU trace) → zoom floor / grouped
      counts / startup. Shaders: gpui 0.2.2 has none (fixed Metal
      primitives); a fork would buy effects (lensing, bloom), not speed, since
      frame time is CPU-side.
- [x] Is gpui the limit? Tested 2026-11-26 (temporary probes, reverted):
      - Pan fps is capped by input cadence: a 2-session board with 1 ms
        frames pans at 96-98 fps, like the 1,024-session board. The "110
        fps" target is unreachable with `drive` (120 Hz events); judge by
        frame time instead. 144 sessions: 97 fps, frames 1-2 ms avg.
      - Panning rebuilds everything on screen every frame: static board,
        0 relayouts, still 1.7 ms render + 3.3 ms gpui layout/paint per
        frame (62% CPU) at fit. gpui has no subtree transforms (only SVG
        sprites take one) and `cached()` views replay only when not
        notified, so panning can't reuse last frame's elements.
      - GPU: all glows off → 3.5 → 1.7 ms/frame, p95 8.6 → 3.2 ms; the
        nebula alone off → no change. The cost is the many star/card glows
        (gpui's shadow shader: 4 samples/pixel over size + 6× blur), not
        the nebula.
      - Zooming: 8.1 ms frames vs 3.7 panning, same render cost. Snapping
        zoom to 5% steps → 5.8 ms: about half the extra is text shaped and
        rasterized again at each new size (gpui caches by size, last two
        frames only).
- [x] Cheaper glows at fit (2026-11-26, `perf/cheap-glows`): only bright
      branch stars (running, waiting, failed) glow. Pan at fit, same
      session: GPU 3.5 → 3.1 ms/frame avg, p95 8.6 → 7.3 ms; whole frame
      6.8 → 6.45 ms. Tried first: pre-blurred glow sprites (`paint_image`
      per star, cropped to what shows): GPU 2.9 / p95 6.3 ms, but each
      `paint_image` costs CPU (atlas lookup + scene insert), so whole frames
      went to 7.5 ms and idle CPU up; dropped. Dim halos peaked near 4%
      alpha and are invisible at normal size (checked magnified).
- [x] Big boards and startup (2026-11-26, plan items 5 and 7,
      `perf/big-boards`): minimum zoom defaults to 4% (presets 3/4/10/25/50%),
      enough for ~500 sessions on screen; swarm names truncate instead of
      hiding while 10 characters fit. On big boards (20+ waiting, 2+ swarms)
      the top bar shows the three swarms with the most waiting branches;
      each chip jumps to its next one (`NextNeedsInputIn`). Startup: loading
      1,024 sessions × 20 turns took 480 ms parsing one TOML file at a time;
      now on up to 8 threads, 95 ms (`perf_smoke_startup_load`).
- [x] At 4% the outermost swarm name overlaps its first star (the header
      band is thinner than the text); place it beside the cluster instead.
      Done in fix/far-out-overlaps (2026-11-28).
- [x] Animations (2026-11-26, plan item 8, `perf/animations`):
      8.2 connectors are batched into one path per color, skipped when
      entirely off screen, and straight when zoomed out; lineage arcs use
      at most 48 dashes (was 600). Paths at fit: 92 → 7 ms/s; CPU untouched
      42 → 34-38%, pan@fit 68 → 53%. 8.1: the harness now measures whole
      frames (`frame_*`: render through paint) and dropped frames
      mid-animation (`anim_gap`), and has a ⌘1 phase. The ⌘1 zoom from fit:
      worst frame 19 ms, worst gap mid-animation 20 ms (target: no frame
      > 25 ms). Earlier "55-100 ms gaps" were quiet stretches, not stalls
      (the harness counted each phase's idle tail). 8.3: Metal System Trace
      (pan at fit, 1,024 sessions): GPU busy 32%, 4.3 ms/frame avg, p95
      9.6 ms (over 120 Hz's 8.3 ms), mostly fragment work.
- [x] GPU at fit (2026-11-28, `perf/zoom-to-fit-gpu`): re-traced first
      (Metal System Trace, pan at fit, 1,024 sessions, 10% live, ~526
      waiting): p95 7.1–7.5 ms, max ~17.6 ms. Nebula off / background stars
      off: no change (noise). Bright-star glows off: p95 3.4, max ~5.
      The halo is invisible at that size even magnified with contrast
      boosted, so below FAR_ZOOM (dots only) bright stars don't glow; from
      FAR_ZOOM in they look as before. After: p95 3.4 ms, max 5.6–6.3, GPU
      busy 22 → 14%; CPU frame time unchanged (4.4–4.8 ms). Tried: a
      smaller blur (p95 5.1–5.4) and two flat translucent disks (GPU as
      cheap as none, but much louder than the real glow).
      Visible change: hundreds of overlapping halos left a grey haze over
      the whole board at fit; that's gone (darker sky, swarm colours show).
- [x] Relayout budget (2026-11-26, plan item 4 part 1, `perf/relayout`):
      `layout::layout_budgeted` always lays out changed sessions on or near
      screen (2× the view), then gives off-screen changed sessions 2 ms,
      stalest first (`SessionCache::fresh_at`); the rest keep their old
      frame. A 250 ms timer comes back for leftovers. Per-frame catch-up
      (tried first) kept a streaming board redrawing nonstop: 88% CPU.
      Smoke test: 33 → 6.9 ms per relayout while 10% streams, no session
      more than 16 frames behind. Harness (1,024 × 10%): untouched 33→36 fps,
      47→42% CPU, max frame 29→22 ms; pan@fit 79→91 fps, max 28→17 ms;
      pan@100% 79→87 fps, relayout 26→5.7 ms.
- [x] Each branch measured once (2026-11-26, `perf/relayout`): layout
      measured every fork's subtree, then laid it out (measuring again), so
      a branch was measured once per level above it. `layout_node` now lays
      children out from x = 0 and shifts them under the parent. Full layout
      91 → 55 ms; pan@fit max frame 14.9 ms (< 16 target), 93 fps.
- [x] Plan item 4 part 2 (2026-11-28, `perf/fit-relayout`): profiled at
      fit, 1,024 sessions, 10% streaming. (1) Relayout was 16 ms: a
      streaming session re-measured every entry of every branch, Markdown
      parsed each time. Measured entries are now cached by a hash of what
      shapes them (`SessionCache::entries`, two 16k generations; only the
      growing entry is new): 16.3 → 6–7 ms. (2) gpui laid out and painted
      ~4,000 star elements per frame far out: stars that are only a dot
      and rings are now painted in one `gpui::canvas` (`Paint::far_dots`);
      those with a status word or hover name stay elements, and far-out
      agent cards (empty) aren't built unless selected. (3) Finding room for
      "needs input" scanned every star per waiting star: stars are sorted
      by y and searched by rows (`stars_between`). Result: untouched frame
      28.8 → 12.6 ms, CPU 60 → 39%; pan@fit 7.7 → 4.2 ms avg, max 37.5 →
      14 ms, 88 → 96 fps. Targets: max < 16 ms met; untouched ≤ 30% CPU not
      (connector paths ~2 ms/frame and relayout remain); 110 fps isn't
      reachable with the driver (input cadence, see above).
- (old text of the item:) Plan item 4 part 2: per-branch relayout. At zoom-to-fit everything
      is on screen, so the budget can't help (relayout still 11–14 ms
      there); the plan's targets (pan ≥ 110 fps, max < 16 ms, untouched ≤
      30% CPU) aren't met yet. Also: the worst gap between frames stays
      ~55 ms in every phase while builds max out at 22 ms, so something
      else on the UI thread (probably applying the stream itself) stalls.
- [x] Lazy metadata jobs (2026-11-26, plan item 3, `perf/lazy-meta-jobs`):
      `meta::next_jobs(board, state, jobs, room, busy)` returns only the jobs
      the app has room for (2 at once), skipping subjects in flight. Finding
      work only counts and hashes; transcripts are built for the returned
      jobs, and `MetaState`'s lists are indexed once per scan (they were
      searched linearly per session, O(n²)). 1,024 sessions × 20 turns:
      63 ms → 0.03 ms with work waiting, 2.1 → 0.5 ms with nothing to do.
      `meta_jobs` (all jobs) is test-only. Verified live: Ollama retitled a
      session.
- [x] Idle agents sleep (2026-11-26, plan item 2, `perf/reap-idle-agents`):
      after `agent_sleep_after_min` (settings.toml, default 10, 0 = never)
      of no change to a session (its `Board::revision`), and when
      `Board::can_sleep` allows it, the workspace sends `AgentCommand::Sleep`.
      The backend closes the ACP session (its `claude` process exits, about
      300 MB each) and keeps it dormant, so the next message or fork resumes
      it via `session/resume`. Spike on Ollama: the process exited at the
      idle mark, a later message brought it back, and the agent still
      remembered the earlier turn. Found along the way: `settle_helpers`
      took every helper's node mutably every tick, bumping its revision ~11
      times a second (constant re-saves and relayouts, and helpers never
      looked idle). It now looks before it writes. Sleep is file-only (no
      settings UI row yet).
- [x] Incremental, off-thread saves (2026-11-26, plan item 1,
      `perf/incremental-save`): `persist::changes_since` compares each
      session's `Board::revision` with its revision at the last save and
      clones only changed sessions; `persist::save_changes` serializes and
      writes them (and the index) in the background. UI-thread save cost
      on 1,024 sessions × 20 turns with one session changed: 154 ms →
      0.15 ms; on the 1,024 × 10%-streaming board 24 → 2 ms per second. The
      full `snapshot_board`/`save_board` stay for tests. Verified: a change
      survives a restart; a test checks incremental saves load identical to
      a full save after output, a rename, a label and a removal.
- [x] Perf harness fixed (2026-11-26, plan item 6, `perf/harness`): `[perf]`
      lines now come from a reporter thread every second with `t=` (wall
      clock) and `save_ms` / `meta_ms` / `paths_ms`; `run.sh` picks each
      phase's lines by time (it sliced by line count and reported another
      phase's numbers) and samples CPU during the phase. New `perf_smoke.rs`
      (1,024 sessions: save snapshot 154 ms, metadata scan 63 ms, full layout
      85 ms) runs in CI with generous limits. First honest run, 1,024
      sessions × 10% streaming: untouched 32 fps / 49% CPU, panning 79 fps;
      relayout 25 ms × 11/s; save snapshots 23 ms/s (≈115 ms every 5 s);
      connector paths 38–79 ms/s (~1 ms a frame zoomed out).
- [x] Jev judges (requested 2026-11-26, `feat/jev-judges`): a loop's judge or
      review step can be answered by Jev, TypeSafe's "System One" decision
      model (typed questions → typed answers with probabilities), instead
      of an agent session. Loop field "Judge with": Agent (default) / Jev;
      board tools `configure_loop { judge_with }`.
      - API: `POST https://api.typesafe.ai/v1/systemone` with
        `{state, model, questions}` → `{model, answers, usage}`. "Jev-
        compatible" = that contract at another endpoint (jev-cli's custom
        provider). settings.toml `jev_endpoint` / `jev_model` (default
        jev-latest), overridden by `JEV_ENDPOINT` / `JEV_MODEL`; the key
        only from the environment (`TYPESAFE_API_KEY`, else
        `JEV_API_KEY`). $0.042 per million input tokens; 64k-token
        requests, 32k per question.
      - Questions: `pass` (noul; pass at p >= 0.5) and, with several
        candidates, `winner` (choice). Jev can't open files, so the state
        is the goal, each candidate's final message, its check result and
        its git changes (`repo::changes`: status, diff vs HEAD, last 3
        commits with patches, small new files), ~100k chars max.
      - Engine: `LoopEffect::Jev` → the app asks off the UI thread →
        `loops::jev_done` (stale answers ignored; an error stops the run
        with why). Verdicts go through `apply_verdict`, shared with agent
        judges. The demo fakes it.
      - Verified: unit tests, and live: a real implement → review loop
        (gemma on Ollama implementing) judged through a local
        Jev-compatible mock via JEV_ENDPOINT: one request, bearer key, the
        goal, final message and git changes in state; the mock's p=0.87
        finished it "done". New files were only `?? name` in the evidence
        then, so their contents are now included. Not tried against the
        real TypeSafe API: no key here.
      - Then (same PR): a lost answer is asked again. The workspace keeps
        the requests in flight; `loops::jev_waiting` lists runs at a Jev
        judge step with nothing running, and any without a request in
        flight (the app quit mid-request) get `resume_jev` on the next
        tick. Verified live: the mock held its first answer, the app was
        killed then, and on relaunch the second request went out at once
        and the loop finished. The pass threshold is per loop ("Jev passes
        at" 50–90%, `configure_loop { jev_pass_at }`).
- [x] Labels and notes on the work (requested 2026-11-26; built, see
      "Labels and notes (2026-11-26)" below):
      labels are custom tags shown as chips; notes are long-form text a
      dev records alongside the work.
- [x] Agent board tools, phase 1 (2026-11-25, `feat/agent-board-tools`):
      agents act on the board through the app's MCP-over-ACP server
      ("overhead", which already carried `submit_verdict`). Tools: `board`,
      `read_branch`, `spawn_agent` (new session in the caller's swarm and
      worktree), `message`, `wait`. Calls are forwarded as
      `AgentUpdate::BoardRequest` and answered with
      `AgentCommand::BoardReply`; the transport keeps the responder, so a
      `wait` holds only its own reply (up to 30 min), never the connection.
      Settings → Agents: "Agent board tools" (Off / Read only / Own swarm
      (default) / Everywhere) and "Ask before risky agent actions" (default
      on; off = headless). Caps in settings.toml (`agent_max_spawns` 4,
      `agent_max_depth` 2, `agent_max_live` 12) hold even headless: each
      agent is a ~320 MB process. Our own tools skip the agent's MCP
      permission prompt; policy lives in the workspace. Verified on Ollama:
      the lead spawned "Pong", its first `wait` used a wrong argument, it
      read the error and retried, `wait` returned "latest reply: pong".
      Decided: `fork` of the caller is left out (forking a branch mid-turn
      ends its turn; needs "fork when the turn ends").
- [x] Board tools phase 2 + saved lineage (2026-11-26, same PR #66):
      `create_worktree`, `create_swarm`, `configure_loop` (every loop field
      by name; unknown keys are errors), `loop` (start/pause/resume/stop),
      `approve_check`, `merge_loop`, `remove_worktree`, `delete_session`.
      Lineage (`Board::lineage`: helper → spawning branch, swarm → creating
      session) is saved in the board index; helpers count toward the cap
      only while on the board. Own swarm = the caller's swarm + swarms it
      created. Risky (approval card with approvals on, else run):
      approve_check, merge_loop, remove_worktree, delete_session, and
      starting a loop with no budget or no time limit. The card is a
      PermissionRequest on the caller's branch with our own option ids;
      `Workspace::resolve` routes every card answer (click, ⌘Y, typed
      yes/no) and handles ours locally; interrupting the branch declines it.
      UI handlers were split into `try_*` (merge, loop control, remove
      worktree, delete session) so agents and people share one path.
      Verified on Ollama: create_swarm → configure_loop(budget null) → loop
      start showed the card; typed "no" returned "The human declined this
      action." Headless (approvals off): create_worktree, then
      remove_worktree "tmp-wt" removed it with no card, after a restart.
      Found: agents name worktrees by the name they created them with, so
      that resolves too.
- [x] Board tools phase 3 (2026-11-26, `feat/board-tools-phase3`):
      - Lineage arcs on the canvas: a dashed accent arc, bowed upward,
        from the branch that called spawn_agent to the helper's trunk (star
        to star zoomed out, header sides up close; brighter while the
        helper works). Drawn in the connector layer from `hit_nodes`; both
        ends off the same side of the view are skipped. The demo board has
        one (token refresh → reviewer).
      - Helpers look and act like Claude's own subagents (decided with the
        user 2026-11-26): `spawn_agent` makes a branch under the caller's
        (`Board::add_child_branch`, which doesn't pause the working
        parent) with a fresh conversation (`AgentCommand::Start` on that
        branch), still async (wait). Naming a swarm/worktree, or calling
        from outside, makes a session (arc). `branch_self` forks the
        caller right now (session/fork mid-turn works) as a child branch
        and answers with the fork's final reply. The fork's history ends
        inside the caller's call, so its prompt is framed ("you are the
        branch… don't repeat that call"); unframed, gemma re-called it.
        Finished helpers are settled to done (`Board::settle_helpers`):
        they report to their agent, not to the human; an approval still
        needs the human. Lineage entries can name a branch
        (`Spawned::node`).
      - Claude Code kills an MCP tool call after `MCP_TOOL_TIMEOUT` (hard
        wall clock; progress doesn't extend it): a long branch_self came
        back "The operation timed out." We now set it to 31 min for our
        agents unless the user set one.
      - Bridge for outside agents: Settings → Agents → "Let outside agents
        use the board" (default off) listens on a Unix socket in the temp
        dir named by a hash of the data dir (socket paths max ~104 bytes);
        `overhead mcp` is a stdio MCP relay to it: `claude mcp add overhead
        -- overhead mcp`. Outside calls use caller `bridge::OUTSIDE`
        (session 0): scope Own swarm widens to the whole board, `fork` is
        refused, and risky actions are refused unless approvals are off (no
        branch to put a card on). Reply ids from the bridge start at 2^48
        so `board_reply` routes them back. Outside helpers go in the main
        worktree.
      Verified: a shell MCP session through `overhead_app mcp` (initialize,
      tools/list = 14, spawn_agent, board, delete_session refused, fork
      refused); a real Claude Code (Ollama) with `--mcp-config` called
      `wait` through the bridge and got the helper's reply. `fork` live: the
      agent got "Queued…", ended its turn with "original", then a branch
      "Reply with just the word forked" was created from it and ran. Found: asked
      for "your fork tool", gemma used Claude Code's built-in Agent tool.
      Fixed two ways: the tool is now `branch_self` ("not a subagent"),
      and Settings → Agents → "Claude's own subagents" (default off, per
      the user: our helpers replace them) takes the Agent tool away. There's no env var for that: the adapter
      passes `_meta.claudeCode.options` on session/new|fork|resume to
      Claude Code, so we send `disallowedTools: ["Agent", "Task"]`
      (`acp::session_meta`). New sessions only (live ones keep their
      tools). Verified: same "list your tools" prompt on Ollama, setting
      on → "Agent, AskUserQuestion, Bash…", off → no Agent.
- [x] Test runs use MLX on Apple silicon (2026-11-27): `with-ollama.sh`
      defaults to `gemma4:e4b-mxfp8` on arm64 macOS (`uname` gate) and
      `gemma4:latest` (GGUF) everywhere else. Ollama picks the engine from
      the weight format (safetensors tags → MLX, GGUF → llama.cpp) and
      shows it in `ollama ps` RUNNER. Measured on the M3 Pro: decode ~1.6x,
      harness tool turn 6–19 s vs ~20 s. Claude Code tool calls: mxfp8 6/6,
      GGUF 5/5, 4-bit `e4b-mlx` (nvfp4) 3/9 (so not that one), `12b-mlx`
      5/5 at ~55 s. App metadata default (`meta.rs`, `gemma4:latest`)
      left alone: it's a product default for any platform.
- [x] Test runs on a local model (2026-11-25): `scripts/with-ollama.sh CMD…`
      points Claude Code (and so overhead's agents via claude-agent-acp) at
      Ollama's Anthropic-compatible API (Ollama ≥0.14; here 0.40.14), maps
      all model aliases to `overhead-test-<model>-65536` (created on demand
      with num_ctx; Ollama's default here was 32k), disables nonessential
      traffic. Verified: CLI tool call and an overhead session (thinking,
      Bash tool, needs input) on gemma4:latest, ~20 s/turn; gemma4:12b ~60
      s; ornith-1.5:9b erratic. Cards show Claude Code's $ estimate (not
      billed). Gotchas: macOS grep has no `\s`; `grep -q` + pipefail fails
      on a match; `ollama create -f -` doesn't read stdin.
- [x] [P1] **Stress/perf test** (2026-11-25; every fix below done, the
      last in #149 and #152, 2026-11-29): report in
      docs/perf/stress-2026-11-25.md, harness `scripts/perf/run.sh` with dev
      hooks `OVERHEAD_STRESS` (mock.rs) and `OVERHEAD_PERF` (perf.rs).
      Rendering holds ~98–120 fps up to 1,024 sessions idle; the limits are
      screen space (~60 sessions visible at the 10% min zoom), streaming on
      huge boards (1,024 sessions × 410 streaming → 70 fps, 50 ms hitches)
      and, for real agents, ~320 MB per active `claude` process, CPU for
      builds and 4–5 GB per built Rust worktree. Fixes, in order:
  - [x] Incremental layout (only the session that changed): per-session
        revisions (`Board::revision`, bumped in `session_mut` and the bulk
        loops) key `layout::SessionCache`; the canvas uses `layout_with`.
  - [x] Text-wrap cache: hashed keys (text kept in the value for
        collisions), two 16k generations instead of clear-at-8192.
  - [x] Spark redraws: 30 fps when only sparks move, none while the
        window is inactive (43% → 24% CPU with 43 streaming at 144
        sessions). Also made the ghost bookkeeping after relayout linear.
        Left: ~22 ms relayouts when ~400 sessions change per poll
        (per-branch layout / staggering if it ever matters).
  - [x] Min zoom 3–5% or a galaxy band; abbreviated swarm names far out.
        (Done in perf/big-boards: 4% minimum, names truncate far out.)
  - [x] Collapse edge beacons per edge with a count; group needs-you.
        (Already done: one tab per edge, "↓ 3"; top-bar swarm chips.)
  - [x] Reap idle `claude` processes, resume on demand. (Already done:
        "Idle agents sleep", `sleep_idle_agents`, above.)
- [x] [P1] **Long Exposure visual world** (2026-11-25; the user's "galaxy
      of thoughts / neurons" brief, chosen from three directions shown as a
      Claude artifact). Rules in DESIGN.md. Night palette (amber = needs
      you, the only warm colour), parallax starfield, swarm nebulae, agent
      sessions as floating titles over glowing branch cards; zoomed out,
      branches are stars in constellations (middle band adds name, state,
      latest line; far band is points of light); a spark runs down a
      connection on new output; off-screen needs-you branches are edge
      beacons; settled labels say "· 4m ago" (30s redraw tick). Verified on
      the demo and with a real agent (spark burst contact sheet, beacon
      click, ages advancing).
  - [x] Zoomed-out titles that don't fit (swarm, worktree, session) are
        hidden instead of truncated to "Pr…", and shown whole in a small
        label while hovered, branch names under stars
        too. Behind Settings → Canvas → "Titles on hover" (`hover_titles`,
        default on; off restores "…" truncation). (2026-11-25, user
        feedback.) Only one label at a time: nested hover areas (worktree >
        session > branch) used to stack two overlapping labels with gpui
        `group_hover`; the canvas now tracks what's under the pointer
        innermost-first (`HoverTitle`, `track_hover`) and labels only the
        first whose name is hidden.
  - [x] Terminals in the middle band were still empty boxes (their grid
        isn't drawn zoomed out): now a star under the title with
        running / exited N and the last two readable screen lines
        (`readable_line` drops prompt-theme glyphs and bare prompts). Also:
        hover titles clear when the pointer leaves the canvas (moves stop
        arriving there, so the last label used to hang).
  - [x] Opening animation (user-chosen from mocks, 2026-11-25): the
        galaxy is released from a black hole (Lensing) on launch, a quick
        quarter-turn on the demo. `Intro` / `IntroFrame` / `intro_warp` in
        canvas.rs; the workspace calls `intro_ready(quick)` once the
        backend leaves Starting. Gotchas: the board loads after the canvas
        is built (don't decide "empty" in `new`), and the window shows
        ~1s after the canvas exists (start the clock at the first frame).
        Setting "Intro animation" (default on). Quick has no other trigger
        yet (no in-app board switching).
  - [x] Trail length as elapsed running time, and ages that outlast a
        restart (2026-11-29, `feat/entry-timestamps`). Ages: per branch,
        not per entry: `ReasoningNode::output_at` (Unix s, saved; set in
        `Board::apply` for updates that are output, `output_target`) →
        `NodeFrame::output_at` → "done · 4m ago" (old boards fall back to
        the runtime mark). Running time is runtime only
        (`OutputMark::running`; loading settles every branch out of
        running): "running · 4m" from a minute in, and the lit part of
        its connection grows 20% → 100% over 5 min (`trail_fraction`).
        Verified live on a streaming board (trail ~20% → ~55% → ~75%
        across 3 min; header "running · 1m"). Middle-band star captions
        say it too ("running · 1m", `feat/caption-running-time`).
- [x] [P1] **Visual design pass** (every item below done; later
      critiques are logged as their own entries) (2026-11-25, dogfooding: "still feeling
      very developer designed"). Installed two design skills with
      `npx skills add … -a claude-code` (project-level, pinned in
      `skills-lock.json`; `npx skills install` restores them):
      `impeccable` (pbakaus/impeccable: critique / audit / polish / typeset
      / layout / colorize playbooks, native references; its launcher fetches
      a checksum-verified engine binary, no Node) and `frontend-design`
      (anthropics/skills: aesthetic direction, AI-default tells). The user
      prefers npx installs over hand-vendoring (an earlier Markdown-only
      copy, #52, was closed). PRODUCT.md written (init: author-first then
      developers; job = glance and steer many; position = spatial thinking).
      First critique (demo board, 2026-11-25): 25/40. P1s: overview zoom
      unreadable (blank boxes, ~5px headers, clipped titles); needs-input
      shares selection blue; four nested bordered containers. P2s: template
      chrome (eyebrows, AGENT/TERM badges, dot strings, stock palette, flat
      type) and a blank first run. text_faint is 3.1:1 on surface.
      Snapshot in `.impeccable/critique/`.
      User picked: all five, overview first, refine-and-keep-dark identity.
  - [x] Readable overview (P1, `$impeccable layout`). Below `LOD_ZOOM`
        everything uses screen-size text (`LOD_TEXT` = 11px): swarm and
        worktree names stay readable (inner ones drop when their header
        band can't fit them), each session gets a header band with its
        title ellipsized, and each branch shows its status word, label and
        as many latest output lines as fit (`lod_preview`). Boxes too small
        for words are filled with their status colour, so state still
        reads at 12%. gpui gotcha: text only ellipsizes when laid out as a
        block with a definite width — a flex-row child is measured at its
        natural width and just clips.
  - [x] Needs-input signal (P1, colorize). Selection is a neutral light
        outline (`Theme::selection`; the card's at 45% so the branch's
        reads first). A branch needing the human gets a full-strength warm
        border, a tinted header and its status as a filled pill; zoomed
        out its box is tinted. Only waiting / running / failed branches get
        a coloured outline now; done and idle are quiet.
  - [x] Fewer frames (P1, quieter). Swarms and worktrees are areas, not
        boxes: no outline, a faint neutral lift per level (was blue /
        purple / green tints), the all-caps kind label is gone, and padding
        is tighter (cluster padding 20→14, header 46→38, card padding
        12→10). Session cards keep their border but drop the shadow (one
        elevation). Zoomed out, the outermost group's name leads (a step
        larger, medium weight).
  - [x] Type scale, chrome, contrast (P2, typeset). Canvas roles at 100%:
        group name 16 medium, session title 14 medium, branch label 12 (in
        text colour, was muted 11), status/meta 11, context % 10 (nothing
        below 10). Dropped the AGENT/TERM badges; SETTINGS, SUBAGENT and
        plan step kinds are sentence case. `text_faint` #5f6878 → #808a9b
        (3.1:1 → 5.0:1 on surface, 4.5:1 on raised).
  - [x] First-run empty state (P2, onboard). An empty board (no sessions,
        no swarms) shows a centred panel: "Nothing on the canvas yet", one
        line on what the canvas is, and three starts — Ask an agent (⌘N),
        Set up a loop (guided) (new `SetUpLoopGuided` action: opens the
        palette on the wizard via `CommandPalette::enter`), Open a terminal
        (⌘T) — each saying what will appear. Gone once anything exists.
- Dogfooding feedback, round 1 (2026-11-25). Tried a 3-worker Best-of-N
  swarm on overhead itself and quit after ~5 minutes. What hurt:
  - [x] [P0] **Permission mode didn't reach running agents**, and the
        default was "Ask first". The default is now Auto; changing mode or
        model in Settings sends `AgentCommand::Reconfigure` for every agent
        session (a running loop's agents keep the loop's own override).
        Verified live: Ask first → Auto mid-session, then the next Bash call
        ran without a prompt.
  - [x] [P0] **Boxes grow without limit**: output got too long too fast.
        A branch's entries are capped at `LayoutConfig::max_entries_height`
        (420 world px) and scroll inside the box, following the latest
        output until you scroll up (back to the bottom to follow again).
        Plain scroll over an overflowing box scrolls it; elsewhere it still
        zooms. A thumb shows position; find jumps scroll to the match. The
        real swarm board went from boxes thousands of px tall to fitting on
        one screen at 100%.
    - [x] Settings → Canvas → Branch height (Short 280 / Medium 420 /
          Tall 640 / Very tall 960, into `LayoutConfig::max_entries_height`),
          and a "↓ new output" pill at the bottom of a live branch you've
          scrolled up on (`FollowLatest` → `CanvasView::follow_latest`
          drops its scroll so it follows again). 2026-11-28,
          `feat/box-height-and-new-output`; verified live on a streaming
          board.
  - [x] [P1] **Need-input highlight is taller than the box it marks.**
        The pulse overlay wasn't clipped, so a ring around a box taller
        than the view ran over the status bar and composer. Now drawn under
        a content mask of the canvas bounds. Seen on a copy of the real
        swarm board.
  - [x] [P1] **Picking a loop type needs guidance**: ⌘K → "Set up a loop
        (guided)…" asks how you'll know it's done → one approach or several
        → how many attempts → how big, with advice for the highlighted
        answer in a pane under the list. The last page's rows create the
        swarm (`SetUpLoop(Recipe)`: template, workers, rounds, budget ×
        attempts, time), then the composer asks for the goal and, for "a
        command passes", the check command (`Composer::then`). Palette rows
        gained `note` (advice) and `asks` (the page's question).
  - [x] [P1] **Typing "yes" in the composer while a tool waits for
        approval just queues a prompt**: the approval stayed pending. Now a
        reply to a branch waiting on approval is read by
        `PermissionRequest::option_for_reply`: yes/ok/go ahead allow once,
        "always…" picks the always option, no/deny/stop reject; anything
        said beyond that ("no, keep the file") goes on as a message. Other
        text is still sent as a message. The composer placeholder says an
        approval is waiting. Verified live in Ask-first mode: "yes" ran the
        command with no stray message; "no, keep the file…" rejected `rm`
        and the agent got the reason.
  - [x] [P2] Settings → General "Simulate live activity" also paused *real*
        agent output (it gated backend polling). Now only a backend that
        says `AgentBackend::simulated()` (the mock) pauses, and the setting
        is "Animate the demo" ("Demo board only… Real agents always
        stream."). The TOML key stays `simulate_activity`. Verified live:
        off, a real agent's output still streamed.
  - [x] [P2] The palette had no permission-mode entries ("auto" found
        nothing). Every choice setting's values are now also
        search-only rows ("Permissions: Auto", "Model: Opus", …; the
        current one says "current"); they're hidden on an empty query.
        Verified live: ⌘K "auto" → Enter switched mode, and the next Bash
        call ran without asking.

- [ ] [P2] **Replace the prebuilt Claude ACP adapter with our own Rust adapter.**
      We currently run the standalone `claude-agent-acp` binary (Bun-compiled,
      ~88MB, no Node install needed) fetched by `scripts/fetch-claude-acp.sh`. The
      goal is a workspace crate that speaks ACP (agent side, via the
      `agent-client-protocol` crate) and drives the native `claude` CLI with
      `claude -p --input-format stream-json --output-format stream-json`, so the
      stack has no JavaScript at all. The app only talks ACP, so this swap doesn't
      touch the app.
  - Easy parts: session new/prompt/cancel, streaming text/thinking/tool calls,
    permission prompts (`--permission-prompts host`), whole-session fork
    (`--resume <id> --fork-session`).
  - Hard parts: forking mid-conversation (the SDK does it by rewriting the
    session JSONL transcript, an undocumented format); the SDK↔CLI stream-json
    control protocol is semi-internal and may change between CLI versions.
- Board persistence split (2026-11-24): `<board>.toml` is now an index
  (swarms, worktrees, `session_order`); each session lives in
  `<board>.sessions/<id>.toml`. A save rewrites only sessions whose TOML
  changed (`persist::Written`: id → hash, shared with the background
  writer), writes the index last, and removes files of deleted sessions.
  Single-file boards still load and move out on their next save; an
  unreadable session file skips that session, not the board. Verified live:
  the scratch board migrated (3.7 KB index + 4 files) and reloaded intact.
  Still stores full transcripts; trimming / `session/load` replay remain
  options if files get large.
- [ ] [P2] ACP v2 is opt-in (`--features acp-v2`) while it's Preview in both the
      Rust crate and the adapter. Make it the default once it stabilizes.
- The hover "⑂ branch" button (2026-11-24): verified with real mouse events
  in `--demo`. It appears only on user messages with an agent cursor
  (sent this session; the demo's seeded messages have none), and clicking it
  opens the composer as "branch before …"; sending forks a sibling. Driving
  tip: plain scroll zooms around the cursor (⌘/⇧-scroll pans), so fit (⌘0)
  then scroll-zoom on the target.
- Zoomed-out (LOD) session titles were painted under the branch boxes;
  they're now a labelled pill drawn above them (`canvas::lod_title`).
- Subagents (2026-11-24): we advertise the `subagents` client capability.
  A `subagent_update` for a new child id sends `AgentUpdate::SubagentStarted`;
  the board adds a fork under the parent branch (`ReasoningNode.subagent` =
  its kind, `agent_session` = child id) and queues a bind; the workspace
  sends `AgentCommand::BindSubagent`, and acp binds the child and replays
  what it buffered meanwhile (`PendingChild`: notifications, permission
  requests, state). Child state maps to status (running / idle→done,
  refusal→failed). `session_message`s show as the subagent's task (on the
  child) and "↩ Subagent replied" notes (on the parent; Claude's
  `<tools-used-before-summary>` tag stripped). Not replyable and not
  forkable: the adapter refuses `session/fork` on a child ("its parent
  session runs it"), so the composer, Fork, Branch-at and ⌘D explain that
  instead; ⌘. stops one (`session/cancel`, granted per child). Fixed along
  the way: a subagent's permission requests were auto-rejected (unknown
  session id). Verified live: branch + task + tool output, its permission
  prompt approved on its branch, fork refused (now blocked up front), Stop
  → `idle/cancelled`. v2 doesn't opt in yet. `OVERHEAD_DEBUG_ACP=1` logs
  every raw v1 session update.
- Tool output, diffs and plans (2026-11-24): `tool_detail::ToolDetail` is
  built from a tool call's ACP `content` JSON (same in v1 and v2): output
  text (code fence stripped, last 10 lines) or a line diff of
  `oldText`→`newText` (header `file +a −r`, changed lines only, removals
  first; edits over 400 lines are summarized). Stored on `Entry.detail`
  (serde-optional), laid out as extra mono lines with a `Tone` per line
  (`EntryFrame.tones`) and colored on the card. v1 `plan` updates become
  one in-place "Plan · n/m" checklist entry. Verified live: Read/Bash output
  and an Edit diff (`notes.txt +1 −1`). The adapter didn't offer a todo tool
  in that session, so plans are unit-tested only.
- v2 plans (2026-11-24): `plan_update` items map per plan id
  (`plan-<id>` entries, so several plans coexist; cancelled steps show ✗
  and count as finished); Markdown plans show their first 20 lines;
  `plan_removed` drops the entry (`AgentUpdate::RemoveEntry`). Unit-tested;
  the adapter (v0.110.0) offered no todo tool over v1 or v2 live.
- Tooltips (2026-11-25): `tooltip.rs` — `tip(text)` and
  `tip_with_keys(text, action)` (adds the bound shortcut; gpui's fallback
  of the action name is treated as none) for `.tooltip(…)` on stateful
  elements. On: status-bar pills (need input, zoom, Commands) and grouping
  label, composer mode chips and new-session target, loop rail buttons
  and ✎ Plan, entry hover buttons (copy, branch, copy code), the context
  meter and the terminal resize grip. Labels wrap near the window edge;
  the shortcut never squeezes. Verified live in the demo: need-input,
  Commands (at the right edge) and an entry's "copy" tooltips.
- Copy code blocks (2026-11-25): a Markdown code block's first line
  (`RichLine::copy`) carries the whole block; hovering the message shows
  "⧉ copy code" there, which dispatches `CopyText` → the workspace's copy
  (flash "Copied N lines"). Verified live in the demo: the wrapped
  `let token = …` block copied as its original single line.
- Markdown (2026-11-24): agent messages that look like Markdown
  (`markdown::looks_like_markdown`) are parsed with pulldown-cmark
  (CommonMark + tables, strikethrough, task lists) into blocks of styled
  runs, then laid out like every entry: each block wrapped up front with
  the app's `TextMeasure`, runs mapped onto the wrapped lines
  (`EntryFrame.rich`), one line height, a blank line between blocks. Drawn
  by `canvas::render_rich_line`: headings bold, lists with markers and
  hanging indents, `code` and code blocks in mono on a surface fill,
  quotes with a bar, rules, links underlined in the accent color, tables
  flattened to `a │ b` rows. Lines with bold or code wrap at 90% width,
  since styled runs are wider than the plain text measured. Plain prose,
  user messages and thoughts keep the plain path.
  Links open in the browser on click; inline code is measured with its
  spaces/punctuation swapped for same-length letters so the wrapper never
  splits it (`refresh()` stays whole); headings are 15/14/13 px by level
  inside the 17 px line height, wrapped narrower in proportion.
- Settings → Agents (2026-11-24): an "Agent" row shows the resolved binary,
  where it came from (`acp::AgentSource`: $OVERHEAD_AGENT > Settings > PATH
  > bundled), its live status, and errors; "Choose…" (native file picker)
  and "Use default" set `Settings.agent_command`. Changing it restarts the
  backend in place (`Workspace::switch_agent`) and re-attaches saved
  branches; refused (and reverted) while agents are running. A Settings
  path that doesn't exist is an error, not a silent fallback. Card headers
  keep the cost in its own fixed slot; title/detail truncate instead.
  Verified live: broken path → error shown → "Use default" switched to the
  bundled adapter without restart → a saved branch resumed ("resumed").
- Question forms (2026-11-24): text and number fields are clickable rows
  (`FocusFormField`) that point the composer at that field ("Answer “TTL
  (minutes)”…"); unfocused, typing fills the first unanswered text/number
  field. Numbers are validated (whole numbers for integer fields) and get
  −/+ steppers (`StepFormNumber`); rejected text stays in the composer with
  the reason flashed. Typed answers submit only once every required field
  is answered (a choice counts as answered by its `_custom` text);
  otherwise the focus moves to the next one. Fixed: number fields couldn't
  be answered by typing at all. The demo's "ask me…" question has a
  required TTL field to show this.
- Self-hosting gap #2 done (2026-11-24): copying out. Cards: a hover
  "⧉ copy" on every entry (`CopyEntry`; `Entry::copy_text`: text as
  written, tool calls as `$ cmd` + output/diff), ⌘C on the canvas copies the
  selected branch's latest reply (`CopySelected`), ⌘K "Copy latest reply /
  latest command output / branch transcript (Markdown)" (`CopyFromBranch`;
  `Board::branch_entries` walks ancestors). Terminals: mouse selection on
  the grid via alacritty's `Selection` (drag; double-click words,
  triple-click lines), painted in `Palette::selection`; ⌘C in the Terminal
  context copies it (`TerminalCopy`, else falls through); typing clears it.
  The canvas records each grid's on-screen origin and cell size while
  painting (`GridAt`) to map the mouse to cells. Verified live: ⌘C, hover
  copy, transcript, and a dragged terminal selection all pasted exactly.
  Not done: clicking a code block to copy just it (copy the entry instead).
- Self-hosting gap #5 done (2026-11-24): notifications and a dock badge
  (`notify.rs`). Dock badge = branches needing input (same as the ⌘J pill;
  `NSDockTile`). Notifications while the window isn't active, when a branch
  newly needs input or a loop finishes: `notify::Rules` collects events and
  sends one notice once a burst has settled (`DEBOUNCE` 1.5 s; "2 agents need
  you"), dropped if the window comes forward first or the branch was already
  answered. Off in the demo, in read-only instances and via Settings →
  Agents → Notifications. macOS: `UNUserNotificationCenter` (click lands on
  the branch, like ⌘J) only once authorized; otherwise `osascript display
  notification` (no click-through). Found live: macOS refuses ad-hoc-signed
  bundles ("Notifications are not allowed for this application", no
  prompt), and this machine has no signing identity, so the installed app
  uses the osascript path; click-through is untested. `OVERHEAD_DEBUG_NOTIFY=1`
  logs notices, authorization and delivery. Verified live: badge counted
  needs-input in the dock (dev and bundle); with the window hidden, a turn
  ending showed a banner (dev build and bundle); with it frontmost, none.
  Follow-ups: [P2] Linux/Windows notifiers. Signing (2026-11-25):
  install.sh now signs with `$SIGN_IDENTITY`, else the keychain's first
  "Apple Development"/"Developer ID Application" identity, else ad-hoc (and
  says which). Click-through is still unverified: this machine has no
  identity (add an Apple ID in Xcode → Settings → Accounts → Manage
  Certificates, re-run install.sh, allow notifications when asked).
- Terminal niceties (2026-11-25): (1) the focused terminal's cursor
  blinks (530 ms half-period, `cursor_phase_on`; a redraw task runs only
  while a terminal has focus; typing restarts it, `reset_blink`); (2) a
  "◢" grip at a terminal card's bottom-right drags to resize it in whole
  cells (`grip_at`, `resized_grid`, 20×4 to 400×200, via `ResizeTerminal`);
  (3) Settings → Terminals → Font size (11/12/13/14/16, default 12): the
  terminal's text size and line height (`terminal::line_height`) flow
  through `LayoutConfig::terminal_font`, `TextMeasure::cell_width(size)` and
  `TermView`, so cards keep cols × rows and resize with the text. Verified
  live (demo): cursor absent then present 530 ms apart; dragging the grip
  gave `tput` 69 × 18; font 16 enlarged the card with the grid intact.
  Text typed or composed through the input method (#36) restarts the
  blink too.
- Terminal mouse for programs (2026-11-25): when the focused terminal's
  program turns on mouse reporting (1000/1002/1003, SGR 1006), presses,
  drags and releases (left, middle, right) and the wheel go to it as xterm
  sequences (`terminal::mouse_bytes`, SGR or X10; shift-drag still
  selects); a full-screen program without it (less, man: alt screen +
  alternate scroll) gets arrow keys for the wheel
  (`alternate_scroll_bytes`); otherwise the wheel scrolls history as before.
  Right-clicks elsewhere still do nothing. Verified live (demo): with
  `printf '\e[?1000h\e[?1006h'; cat -v`, a click printed
  `^[[<0;34;10M^[[<0;34;10m` and the wheel `^[[<65;34;10M`; `seq 200 |
  less` scrolled with the wheel.
- Terminal IME (2026-11-25): text keys (no Ctrl/⌘, a single-character key
  or space: `terminal::types_text`) now go through the platform input
  method instead of `key_bytes`; the workspace is the terminal's
  `EntityInputHandler` (registered by an invisible layer over the canvas
  while a terminal has focus): committed text is written to the PTY,
  composing text (`terminal_preedit`) is drawn underlined at the cursor and
  the IME's candidate window opens there (`CanvasView::terminal_cursor_bounds`
  from the recorded grid origin and cell size). Named keys keep `key_bytes`
  even though they carry a key_char (an early version sent Enter/Tab to the
  IME, which dropped them). Verified live (demo): ⌥E E and ⌥N N typed
  "café naño" with the accent shown while pending; Enter ran it, Tab
  completed /tm → /tmp, Ctrl-C cleared a line. CJK input not tried (no
  such input source here).
- Terminal scrollback across restarts (2026-11-25): each terminal's
  history (scrollback + screen as plain text, last 5,000 lines,
  `history_of`) is written to `<board>.sessions/<id>.scrollback` when it
  changed (checked every 5 s on the save timer, and on quit), and deleted
  with its session. A relaunch replays it into the new terminal before the
  shell starts (`restored_bytes`: CRLF lines plus a faint "restored from
  the last session · new shell below" divider); a restart (⌘K) carries the
  current history over instead of the saved one. Colors and styles are
  kept: each row is saved as text with SGR escapes (`styled_row`,
  `sgr_for`: named/bright, 256-color and truecolor fg/bg; bold, dim,
  italic, underline, inverse, hidden, strikeout); plain rows have none, so
  older plain-text files still load. Verified live: `RED` (red) and
  `GREEN-BG` (green background) and the prompt's colors came back after a
  relaunch. Verified live (scratch repo): `echo kept-across-restarts;
  ls` and its output showed again above the divider after relaunching.
- Long branches, finished (2026-11-25): tool output folds per entry. A
  tool call's output shows in its branch's latest turn and folds to
  "▸ N lines" once a newer message arrives (`tool_output_open`); clicking
  the entry flips it (`ToggleToolOutput`, runtime `tools_toggled`). Measured
  (debug build, demo, `OVERHEAD_DEMO_TURNS=200` adds a 200-turn session,
  FPS meter while panning at 100%): folded (default, 3 turns) 30 fps, the
  same as a normal board (31); "All" turns 8 fps before, 36 fps after
  culling: `cull_entries` builds only on-screen entries of a branch and
  collapses each off-screen run into one spacer of the same height (layout
  was already cached; the cost was building ~600 entry elements per frame).
- ACP v2 background work (2026-11-24): probed live on the v2 build. The
  adapter lists background work on every `state_update` (`background`:
  `[{"type":"terminal","terminalId":…}]`), exactly as the spec says:
  running [] → running [term] → idle [term] → (task ends) idle [] →
  running [] (the agent woke itself) → idle []. Now `BackgroundSnapshot`
  replaces the branch's set from that list, and once an agent lists
  background work the v1 heuristics (count starts, retire the oldest on a
  task-notification turn) switch off for the connection. Fixed: a running
  state when no turn was in flight now marks the branch running (the woken
  turn showed "needs input" before). `OVERHEAD_DEBUG_ACP=1` now also logs
  raw v2 updates (`[acp2]`); `Shared::new` lets tests drive
  `v2::on_notification` with recorded JSON. v2 slash commands use the same
  `availableCommands` shape (seen live). Verified live (v2, Sonnet, ~$0.15):
  "⧗ 1 background" during the sleep, "running" during the woken turn,
  waiting with no chip after.
- FPS meter (2026-11-24, user request): Settings → General → "FPS meter"
  (off by default) shows a small counter and a 15 s line graph at the top
  right of the canvas (`fps.rs`). It counts frames the canvas renders
  (`FrameLog`, fed from `CanvasView::render` only while on): 0 when idle,
  up while panning/zooming/animating/streaming. Sampled every 250 ms; the
  graph scales to 30/60/120/240. The find bar moved to top center to make
  room. Verified live (demo): 31 fps while panning, 0 after, the spike kept
  in the graph; 19 fps during a find's camera flight, both panels showing.
- Self-hosting gap #4, part 2 (2026-11-24): ⌘F find. A bar over the
  canvas (`find.rs`) searches every entry's model text on the board, any
  case (`Board::search` → (branch, entry)); shows "n of m"; ↵/⌘G next,
  ⇧⌘G previous, esc closes. Each match unfolds its turn if folded
  (`Board::reveal`), flies the camera to the entry itself (`focus_entry`,
  `entry_rect` from the laid-out lines, not the whole branch) and tints it
  (`Paint::highlight`). View menu: Find…, Find Next, Find Previous.
  Verified live (demo): "turn number 2" in folded history → "1 of 2", the
  branch unfolded and the message tinted; ↵ → "2 of 2" on the reply that
  quotes it; esc cleared it. Tool-output folding and the 200-turn
  check followed on 2026-11-25 (below).
- Self-hosting gap #4, part 1 (2026-11-24): long branches fold. A node
  shows its last N turns (a turn starts at a user message;
  `ReasoningNode::fold_point`; Settings → Canvas → "Turns shown per branch",
  2/3/5/10/All, default 3) under one "▸ N earlier turns" row; clicking it
  (`ToggleHistory`, runtime `history_open`) shows them with a "▾ Fold N
  earlier turns" row. Layout measures only what's shown; kept entries keep
  their real index (copy/branch). ⌘K → "Go to branch…": every branch as
  "Session › branch" with its status. Verified live (demo): a five-turn
  branch showed "▸ 2 earlier turns" + turns 3–5; clicking expanded it;
  "Go to branch…" filtered to a branch. Remaining for #4: ⌘F find (unfolds
  the matching turn), per-entry folding of bulky tool output, and the
  200-turn frame-rate check.
- Self-hosting gap #7 done (2026-11-24): context fill. Each branch header
  has a thin meter + percent (`Usage::context_fraction`), faint below 80%,
  the waiting color from 80% and the failed color from 95%
  (`context_level`); the card header shows the trunk's figure beside the
  cost ("$0.06 · 3% ctx"). A context that more than halves from 10k+ tokens
  adds a notice "↻ Context compacted (26k → 8k)" (`/compact` or the agent's
  auto-compaction; live probe: usage_update `used` 25942 → 8315 right after
  the compact tool). No hover tooltip (the app has none yet), so the
  window size isn't shown. Verified live: meters and card figures on the
  scratch board (Sonnet's 1M window: 3%). Not seen live: the high/critical
  colors and the notice (unit-tested with the live numbers).
- Self-hosting gap #6, part 2 (2026-11-24): slash commands and @files.
  Each session's `available_commands_update` (v1 and v2, read as JSON by
  `acp::slash_commands`) lands on the board (`Board::commands_for`, runtime;
  new sessions use the latest list any agent sent). Composer: text that is
  `/word` lists matching commands (prefix first; description · input hint);
  a last word `@…` lists matching files from `git ls-files --cached --others
  --exclude-standard` in the prompt's worktree (cached 15 s). ↑/↓ choose
  (`TextInput::set_completing` turns up/down/tab into `Navigate`/`Complete`),
  Tab or ↵ inserts, ↵ on a fully typed command sends it. A picked file stays
  as `@path` in the text and is also attached (file link). Commands are sent
  as plain text, which Claude Code runs. Verified live: `/comp` listed
  /compact, /computer-use, /autocompact; ↵↵ ran /compact ("Compact
  conversation" tool; rawOutput preTokens 25942 → postTokens 8315, useful
  for gap #7); `@gree` + Tab gave `@greeting.txt` and a chip, and the agent
  Read that file directly (no search) and quoted it. The list includes the
  user's own skills (the adapter reports them as commands).
- Self-hosting gap #6, part 1 (2026-11-24): images and files in prompts.
  `backend::Attachment` (Image bytes + mime, or File path) rides on
  `AgentCommand::Start/Send/Fork` and the four prompt actions; acp.rs maps
  them to `ContentBlock::Image` (base64) and `ResourceLink` (`file://`,
  escaped) after the text, on v1 and v2 (`attachment_parts`). Images go only
  to agents advertising `prompt_capabilities.image`; otherwise a notice says
  they were left out. Composer: ⌘V with an image on the clipboard (no text)
  attaches it (`InputEvent::PastedImage`); dropping files attaches images
  as images and anything else as a file link; chips above the input, ✕ to
  remove; text may be empty when something's attached. The board's user
  entry lists them ("🖼 pasted-1.png · 76 KB"); the bytes aren't stored, so
  resumes/forks don't resend them. Verified live: a pasted card screenshot
  reached Sonnet, which read its title and "BG DONE". Dropping files verified
  live (2026-11-25, Sonnet ~$0.06): a .txt dragged onto the composer
  showed its 📎 chip, went as a `resource_link`, and the agent Read it
  (asking first, since it was outside the repo) and answered its code
  word. Remaining for #6: slash
  commands (`available_commands_update`) and @file picking. Thumbnails
  (2026-11-25): sent images are saved as `<data dir>/images/<hash>.<ext>`
  (`store_images_in`, once per content) and listed on the user entry
  (`Entry::images`, persisted); layout adds a 72 px row
  (`EntryFrame::height`), the canvas draws them with `gpui::img`. Verified
  live (demo): a pasted card shows as a thumbnail under its message.
- Self-hosting gap #8 done (2026-11-24): background tasks work over ACP.
  Probe (v1, Sonnet, ~$0.07 per run): Bash `run_in_background` returns a
  `backgroundTaskId` in the tool response, the turn ends, and when the
  command finishes the adapter runs an unprompted turn closed by a usage
  update with `_claude/origin.kind = "task-notification"` — so an agent in
  overhead can wait on CI like we do. Board: "⧗ N background" chip on the
  branch while tasks are out (runtime only), the branch goes running when
  it wakes and back to waiting when that turn ends (unless a prompt of ours
  is in flight). Details in the ACP skill. Verified live: chip shown during
  a 45 s sleep; the agent woke itself, said "woke", chip cleared, branch
  waiting. Done (2026-11-25): a waiting branch with tasks out isn't
  "needs input" (`ReasoningNode::needs_input`/`waits_on_human`): no ring,
  badge, ⌘J stop or notification; its header reads "⧗ N in background"
  in muted text. Approvals/questions still count; the session's own status
  stays "waiting". Verified live (Sonnet, ~$0.14 for two runs): no
  "need input" count while a 25 s task ran, badge 1 after "BG DONE".
- Self-hosting gap #3 done (2026-11-24): worktrees while running. The
  workspace re-reads `git worktree list` every 3 s on a background thread
  (`WORKTREE_RESCAN`) and `Board::sync_worktrees` merges it by path: new
  ones added (fresh ids), branch renames followed, ones git dropped marked
  missing (runtime set; cluster title "… (gone)", sessions stay grouped).
  ⌘K: "New worktree…" (composer names it; `repo::add_worktree` at
  `.claude/worktrees/<name>` on `overhead/<name>`, then a new-session prompt
  there), "Remove worktree…" (never forced; branch kept; forgotten if no
  session uses it), "Move session to worktree…" (grouping only). Claude
  Code's EnterWorktree is followed: its tool-call update carries
  `_meta.claudeCode.toolResponse.worktreePath/worktreeBranch`
  (`acp::entered_worktree`) → `AgentUpdate::EnteredWorktree` regroups the
  session (adding the worktree ahead of the rescan). Empty worktrees show
  in "New session in…" lists, not as clusters (clusters come from
  sessions). ExitWorktree is followed too (2026-11-25): its response has
  `action`, `originalCwd`, `worktreePath`, optional `restoredCwd` (where
  the cwd ended up when the original was gone); `acp::exited_worktree` →
  `AgentUpdate::ExitedWorktree` moves the session to the deepest board
  worktree holding that directory (`Board::worktree_containing`). A
  removed worktree is then marked missing by the rescan as usual. Verified
  live (Sonnet, ~$0.08): Enter "exitprobe" then Exit keep → the session
  sat in the main cluster at the end.
  Verified live: a shell-made worktree listed within 5 s; New worktree
  created `overhead/ui-made` and opened a prompt there; Remove worktree
  removed `shellmade` and kept its branch; an agent's EnterWorktree moved
  its session into a `worktree-follow-me` cluster.
- Self-hosting gap #1 done (2026-11-24): `scripts/install.sh` builds a
  release `Overhead.app` (bundle id `dev.overhead.app`, executable/process
  `Overhead`, adapter in `Contents/Resources/agents/`, ad-hoc signed) plus
  an `overhead` shim; `acp::dev_adapter` also looks in the bundle. Debug
  builds default to `…/overhead-dev` (`persist::data_dir`). Boards take an
  advisory lock (`<board>.lock` with the holder's pid, `persist::lock_board`
  via std `File::try_lock`); a second instance shows a read-only notice and
  never saves. run-and-verify drives dev instances by pid only. Verified
  live (scratch install + data): host ran as `Overhead` with the bundled
  adapter; a dev `--demo` instance was driven and killed by pid with the
  host untouched; a second instance on the host's board showed "Read-only
  … (pid 6443)" and wrote nothing.
- [x] Self-hosting gaps (2026-11-24, all eight done by 2026-11-25), plans in
  https://claude.ai/artifact/ToovWAdZdfERFUZvP8GLsX. Blockers: (1) dev build
  collides with the app you work in (same process name, data dir, board,
  no lock); (2) no copying from cards or terminals; (3) worktrees read once
  at launch, none created from the app. Friction: (4) long sessions don't
  fold, no search; (5) no OS notifications or dock badge; (6) composer is
  text-only (images, slash commands, @files); (7) context fill not shown;
  (8) background tasks over ACP untested. Suggested order: 1, 2, 3, 8, 5,
  6, 7, 4.
- [ ] gpui-kit upgrade (planned 2026-11-24, not started): plan doc
  https://claude.ai/artifact/W5qRTY31LCAVFNQ2KPVJwS. Key fact: gpui-kit 0.11
  pins `gpui-pre` 0.3.14 (not crates.io gpui 0.2.2), so phase 1 is a spike
  and phase 2 a GPUI port with no kit UI; then theme, then widget swaps
  (input → IME, palette → Command, settings, inspector, toasts), then
  markdown/Kbd/Tooltip/Menu. Canvas, layout, terminal and domain stay ours.
  Open decisions are listed in the doc.
- [ ] Terminals, next (selection/⌘C done; IME and scrollback in PRs):
      mouse reporting to apps, cursor blink, drag-to-resize and a terminal
      font setting are done (see "Terminal niceties" / "Terminal mouse").
      Linux checked 2026-12-05 (see "Terminals on Linux").
- [x] Terminals on Linux (2026-12-05, `fix/linux-terminal`). Ran the app in
      an Ubuntu 24.04 arm64 container (OrbStack) under Xvfb with llvmpipe
      Vulkan, driven by xdotool, screenshots with `import`. Scratch scripts:
      `scratchpad/linux/{Dockerfile,start.sh,run.sh,key.sh,snap.sh}`.
      Found and fixed:
      - Terminal text letter-spaced ("r o o t"): Menlo doesn't exist, and
        gpui on Linux matches family names exactly (no fontconfig aliases),
        so it fell back to DejaVu Sans, a proportional font forced onto
        cells sized by its "m". `text::mono_font()` now picks the first
        installed of Menlo, DejaVu Sans Mono, Noto Sans Mono, Liberation
        Mono, Ubuntu Mono, Adwaita Mono, Cascadia Mono, Consolas (chosen once
        at launch, `text::init_fonts`). macOS still gets Menlo.
      - Wide chars (CJK, emoji) overlapped on every platform: gpui's
        `force_width` puts glyph i at cell i, and `screen()` dropped the
        wide char's spacer cell. The spacer is now a space in the same run.
        Side effect: the card's two-line preview shows "你 好" (small,
        not fixed).
      - Typed "é" vanished in bash when the app had no locale (launcher or
        Dock starts often have none): readline in the C locale reads the
        two UTF-8 bytes as Meta keys. Shells now get `LANG=C.UTF-8`
        (`en_US.UTF-8` on macOS) when LC_ALL/LC_CTYPE/LANG are all unset,
        like Alacritty.
      Worked as-is: bash login shell, TERM/COLORTERM, 16/256/truecolor, bold,
      vim (insert, Esc, yank/put, alternate screen), Ctrl-C, `exit 3` →
      "exited 3", wheel scrollback, typing returns to bottom, Super+V paste
      (xclip), htop mouse click (F10 Quit), restore after relaunch, palette
      resize to 80×24 + restart, Super+E/Super+N, box drawing.
      Not covered: Wayland, real IME (fcitx/ibus), HiDPI scale, OSC 52 copy.
- [x] [P1] Linux shortcuts used Super (shown ❖): gpui's "cmd" is the logo
      key there, and desktops claim many (GNOME: Super+L locks the screen).
      User's call (2026-12-05): Ctrl+Shift by default. `feat/linux-ctrl-shift`
      (stacked on `fix/linux-terminal`): `keymap::platform_key` translates
      the macOS table off macOS: ⌘+letter/named key → Ctrl+Shift, ⇧⌘+letter
      → Ctrl+Alt+Shift (Ctrl+Alt alone hits desktops: Ctrl+Alt+L locks
      Ubuntu), ⌘+digit/symbol → Ctrl (gpui on Linux reports Ctrl+Shift+= as
      "ctrl-+", so it would never match). Applied to defaults, Reset, the
      "is it the default" check and the fixed ⌘W; user overrides are
      literal ("cmd" = Super). Text fields use plain Ctrl (`keymap::text_key`);
      ⌘←/⌘→ and the character palette are macOS-only; inputs also shadow
      Ctrl+Shift+Backspace (delete session) while typing. Labels off macOS
      read "Ctrl+Shift+K" (`keymap::show`/`binding_text`; tooltips and the
      palette no longer use gpui's `keystroke_text_for`, which printed
      "ctrl-shift-K"). The first-run card's text column got `min_w_0` (the
      longer label pushed it out of the card). Verified in the Xvfb
      container: labels, Ctrl+Shift+T/E/N/K/V, Ctrl+, , Ctrl+C reaching the
      shell, Ctrl+A in the composer, Keybindings page. Tests:
      `off_macos_defaults_use_ctrl_shift_and_never_collide`,
      `keys_read_as_words_off_macos`; three keymap tests now use the
      platform's defaults (they failed on Linux first).
- Xvfb quirk (test only): with no window manager gpui never draws its first
  frame until a visibility change; `run.sh` unmaps and maps the window.
- [x] [P2] Bump the pinned adapter deliberately (2026-11-29,
      `chore/adapter-0.113`): v0.110.0 → v0.113.0 (v0.110.1 and v0.111.0
      shipped without binaries; v0.112.0 and v0.113.0 have them). Checksums
      from the release's own asset digests. Changelog, what touches us:
      MCP-over-ACP requests now name their session and tool call
      (additive), refused MCP servers no longer block session start, error
      text is plain, a background-task tool call fix. Verified: acp_probe on
      Ollama (new session, prompt, cursor, fork at it remembers prompt 1
      not 2); the app on Ollama in a scratch repo with Ask first and sleep
      after 1 min: "needs approval" on Write, ⌘Y wrote hello.txt, the
      session's `claude` exited after a quiet minute, a reply resumed it
      and was answered. Not exercised: closing a session (unchanged path).
      Note: acp_probe sets no mode, so there the session used the machine's
      default (auto) and Write didn't ask; the app sets the mode itself.
- [x] [P1] Adapter v0.115.0 + `agent-client-protocol` =5.6.1 (2026-12-04,
      `chore/acp-bump`). Found: adapters from v0.114.0 refuse an installed
      Claude Code older than 2.1.328 when `CLAUDE_CODE_EXECUTABLE` names it
      (MCP servers now go over stdin), and overhead set it to the `claude`
      on PATH, so every session (they all carry our MCP server) failed with
      "Couldn't start a session: … too old". That hit the Settings download
      (#159 gets the latest). overhead no longer sets it: the adapter runs
      the Claude Code it ships with; a user's own CLAUDE_CODE_EXECUTABLE is
      inherited. 5.6.1 routes MCP-over-ACP requests by server id. Verified
      on Ollama: real-agent test, acp_probe (fork at cursor remembers prompt
      1), and the app: `mcp__overhead__board` listed the board. Note: in
      Auto mode on Ollama, MCP calls fail with "Auto mode is unavailable"
      (its classifier needs Anthropic's API); use Accept edits for local
      test runs.
- [x] [P1] **Agents driving overhead: gaps closed** (review 2026-12-04,
      done 2026-12-05, `feat/agent-tools-gaps`). The 17 board tools vs the
      human's actions left agents unable to: answer a helper's question
      (`wait` said only "needs input"), stop a helper, pick a helper's model
      or mode, fork or choose among a helper's branches, rename, move a
      session, or dry-run a loop; and they got no primer. Now 24 tools:
  - `wait`/`read_branch` show what a waiting branch waits on
    (`board_tools::pending_report`): a question's fields and options ("answer
    it with answer"), or an approval only the human can give. A loop's own
    Human-step question is the human's too.
  - `answer` (fields by key, by option value or label; `text` fills the
    one required field, since Claude's questions carry an optional custom
    field; `skip`). Approvals stay the human's.
  - `interrupt` (also withdraws a waiting approval card), `fork_branch`
    (a branch under the forked one; fork twice to compare), `choose_branch`
    (`check_choose`: never folds the caller or branches it can't steer),
    `rename`, `move_session` (helper sessions it started), `dry_run_loop`
    (walks the real engine on a copy; "pass" unless `outcomes` say
    otherwise; allowed read-only).
  - `spawn_agent` takes `model` (the human's aliases) and `mode` (never
    looser than the human's: plan < ask < accept edits < auto).
  - Steering rule in one place: `board_tools::may_steer` (own session or
    helpers it started; Everywhere: any).
  - Primer: agents with the tools get `board_tools::PRIMER` appended to
    their system prompt (`_meta.systemPrompt.append`; claude-agent-acp
    reads it in `sessionSystemPrompt`).
  - Verified on Ollama (Accept edits; Auto refuses MCP calls on local
    models): a lead spawned a plan-mode helper that used AskUserQuestion,
    `wait` showed the question's fields, the lead answered (its `text` try
    hit the two-field case, since fixed; it retried with the field key)
    and the helper replied "sqlite". Second run: spawn → interrupt →
    fork_branch → wait → choose_branch ("no alternatives": a fork sits
    under its branch, so the descriptions now say fork twice) → rename →
    create_swarm/configure_loop ralph → dry_run_loop ("round 1: Agent →
    Done, Finished: done"). The local model fixed its own wrong arguments
    from the errors.
- [x] CI flake (2026-12-05, `fix/start-deadline-stderr`): main's run after
      #161 failed `an_agent_that_dies_at_launch_says_why`: on a busy runner
      the 1 s start deadline fired before the dead agent's stderr line was
      read, so it said "didn't answer" instead of why. The deadline now
      waits up to 3 s more for that line (the app's message too, not just
      the test); the test's deadline is 2 s. Passed 5× and 3× under 12
      busy loops locally.
- [ ] [P2] `crates_release.yaml` is manual-only (`workflow_dispatch`) so pushes to
      main don't run release-plz; re-enable `push: main` once a crate is meant
      for crates.io.

## Daily-driver gaps: steering and status (2026-12-05, task list)

Research (adapter v0.115.0 pinned; read in the 0.113.0 package source):
- v1 advertises `agentCapabilities._meta.claudeCode.promptQueueing`: a
  `session/prompt` sent while a turn runs waits and becomes the next turn.
  It also serves `_session/steering` (advertised as
  `InitializeResponse._meta.steering.supported`): params `{sessionId,
  prompt, _meta?: {steering: {idleBehavior: "promptRequired"}}}`, result
  `injected` | `startedNewTurn` | `promptRequired {noRunningTurn}`. The
  message goes into the running turn. While a permission or question is
  open, it waits until that's answered (`steeringPriority`).
- v2 steers automatically: a prompt sent while busy gets priority `now`
  (or `later` while an input request is open). `session/cancel` also drops
  queued prompts (`cancelQueued`).
- The app uses neither on purpose. `Board::send` appends the user entry
  at the end of the branch and sets Running. Chunks still streaming from
  the current turn append after it (`AgentUpdate::Chunk` pushes onto the
  last entry), so the old turn's reply reads as an answer to the new
  message. When the first turn ends, the status likely flips to Done while
  the queued turn is still to come.
- Editing a running loop's plan pauses it and restarts every mid-step
  agent (`loops.rs` ~6710). Prompts already support `$goal`, `$round`,
  `$limit`, `$step.reply` and `{{previous}}` (`LoopRun::feedback`).
- Status: summary notes and labels come from the metadata model
  (`meta::Job::Summary`), only when a provider other than Agent is set,
  every 15 min. `session/fork` mid-turn works (see Board tools).
- Changes: `repo::changes(dir)` (status/stat text for judges) exists.
  There's no diff view.

Tasks, in order. Each one is a PR that is tested and checked live on
Ollama.

- [x] S1. Probe mid-turn sends (2026-12-05, `feat/steer-probe`). Raw
      JSON-RPC probe against v0.115.0 on Ollama (`sleep 20` turn, second
      message at 12 s), plus the app (which ran PATH's 0.113.0):
      - v1 `session/prompt` mid-turn: queued until the next step. A running
        tool finishes first (FIRST-DONE printed). When Claude Code takes the
        queued message in, the first prompt resolves `end_turn` with zero
        usage, and everything after belongs to the second prompt (which
        carries the usage). There is no user-message echo, so the client
        can't see where it went in.
      - v1 `_session/steering` mid-turn: `{outcome: "injected"}` at once. A
        running Bash call is moved to the background ("Command was moved to
        the background … so that a message that arrived while it was running
        can reach you"), the model answers right away, and it stays one
        prompt with one result. `InitializeResponse._meta.steering.supported`
        = true.
      - v2 `session/prompt` mid-turn: steers like the v1 steering call (the
        tool ends early), resolves at insertion with a `messageId`, and
        echoes `user_message` + `cursor_update` where it went in. v2
        initialize needs `info`; there's no `session/set_mode`.
      - App bugs found: (a) the message is appended at once, splicing into
        the agent's thinking ("…Finally" / message / ", I need to tell the
        user…"), so S2 has to fix placement. (b) Fixed here: the first
        prompt's early end withdrew open approvals and set the branch to
        needs input while the queued turn ran. `Shared::prompting` now
        counts prompts per branch and only the last one settles it
        (`a_prompt_sent_mid_turn_keeps_the_branch_running`). Checked live:
        the branch stays running until the queued reply is done.
      - The probe script is in the session scratchpad (`probe/probe.py`);
        it isn't worth keeping in the repo.
- [x] S2. Queued messages (2026-12-05, `feat/queued-messages`). A send
      while the branch runs goes to `ReasoningNode::queued` (runtime),
      drawn after the entries dimmed with a dashed border and a "queued"
      tag. It goes into `entries` when the agent takes it: on v1 that's
      `AgentUpdate::QueuedTaken` (sent when a prompt ends while another is
      still in flight); on v2 it's the `UserMessageId` echo, which places it
      with its id. If the turn ends first (`SetStatus` Waiting/Done), the
      queue is flushed into entries and the branch stays Running, since the
      adapter runs them next. Interrupt and Error drop the queue with a
      notice. The mock queues like v1. Dropped from the plan: removing a
      queued message. Neither protocol can take back a prompt once it's
      sent, so the button would lie. Checked live (Ollama, v1).
- [x] S3. Steer now (2026-12-05, `feat/steer-now`). ⌘↩ in the composer
      (Ctrl+Enter elsewhere; `input::SubmitAlt`) on a running branch
      dispatches `SteerMessage`. The board puts the message in at once,
      tagged "steered" (`Entry::steered`, persisted), and the backend sends
      `AgentCommand::Steer`: on v1 that's `_session/steering` with
      `idleBehavior: promptRequired`, falling back to a prompt unless the
      outcome is `injected`; on v2 it's a plain prompt. `can_steer()` comes
      from initialize `_meta.steering.supported` (v1) or is always true on
      v2. The composer hint reads "↵ queue · ⌘↩ steer now" only when it
      applies. Dropped from the plan: a palette item, since steering needs
      typed text and the composer is where that happens. Checked live
      (Ollama, v1).
- [x] S4. Ask aside (2026-12-05, `feat/ask-aside`). Palette item "Ask
      aside: how's it going?…" on any branch that isn't a subagent opens
      `ComposerMode::Aside`, prefilled with `DEFAULT_ASIDE` (↵ asks it as
      is). `AgentCommand::AskAside` forks the branch's session as it stands
      (v1 `session/fork`), keeps the copy in `Shared::asides` (its message
      chunks go into a buffer; with no branch, its permission requests are
      refused), and prompts it with the question plus "answer briefly, don't
      act". The answer comes back as `AgentUpdate::AsideAnswered`, which the
      workspace shows in a panel at the bottom right (`render_asides`):
      "Keep as branch" (`Board::adopt_aside` + `EndAside { keep }` binds the
      copy; the parent isn't paused) or "Dismiss" (closes the copy). Plan
      mode was tried first and dropped: its instructions took over the
      answer ("I am currently in Plan Mode…"). The copy runs in "default"
      (ask-first) mode, where every ask is refused. v2 says "not available
      with ACP v2 yet". Checked live (Ollama, v1): the answer described the
      branch's real state. "Keep" was checked in the demo.
- [x] S5. Loop notes (2026-12-05, `feat/loop-notes`). `LoopRun::notes`
      (persisted `LoopNote { text, every_round, used_in }`). The palette's
      "Loop · <swarm>…" page has "Add a note for the next round…", "Add a
      note for every round…" and "Remove loop note…" while the loop runs or
      is paused (`ComposerMode::LoopNote`, `loops::add_note`). Each Agent
      step's prompt gets "Notes from the human watching this loop:" with a
      bullet per note (`notes_for`). A one-round note belongs to the round
      that first used it, so every worker in that round sees it, and is
      dropped after (`notes_used`). Nothing pauses or restarts. The rail
      shows "· N notes". Judges don't get notes (they judge against the
      goal). Dropped from the plan: "send to the running steps now". Steer
      the step's branch with ⌘↩ (S3) instead. Test:
      `notes_reach_the_next_rounds_prompt_without_a_restart`.
- [x] S6. Update this note now (2026-12-05, `feat/refresh-note`). Palette
      "Update session note now" (`RefreshNote`) builds the session's
      summary job (plus labels when they're on) with `meta::jobs_now` and
      starts it right away (`Workspace::start_meta_job`, pulled out of
      `run_meta`). It ignores the refresh interval, the summary toggle and
      an earlier failure's rest. It refuses, saying why, when there's no
      reply yet, when a person wrote the note, or when the metadata model is
      off; that last message points to Ask aside. Dropped from the plan: a
      card action, since the palette item is enough. Checked live (Ollama as
      the metadata model, automatic notes off).
- [x] S7. Review a branch's changes (2026-12-05, `feat/review-changes`).
      Palette "Review session's changes" (`ReviewChanges`; hidden in the
      demo) opens a panel over the canvas (`render_review`): a file list
      with +/− counts, files not yet added to git, and the unified diff
      (`gpui::uniform_list`, so only visible lines render; capped at
      `repo::REVIEW_LINES`). It's gathered off the UI thread by
      `repo::review`. A session in its own worktree is compared with the
      merge-base of the main checkout's branch (`repo::current_branch`), so
      it covers commits and uncommitted work; any other session shows its
      uncommitted changes. The footer has "Merge into <base>"
      (`repo::merge_branch` on the repo root, then the panel reloads) and
      "Remove worktree" (the existing action, never forced). It warns when
      files aren't committed, since a merge takes commits only. Added lines
      are now green (`Theme::diff_added`), in cards too: Done's starlight
      couldn't mark them. Not done: Esc to close (× only), per-file
      jumping, syntax colours, and a card button. Checked live (scratch repo
      with a worktree: commit + staged change + untracked file; merge made
      the merge commit).

- [x] Steering polish (2026-12-05, `feat/steering-polish`): the review
      panel takes focus with its own key context (`ReviewOverlay`): ⎋
      closes it and arrow keys stop moving the canvas selection behind it.
      Clicking a file jumps the diff to its section (`file_starts` +
      `UniformListScrollHandle`). A card with queued messages says "running
      · N queued". The loop page has "Review the winner's changes" (the
      run's head session) before Merge. Esc for asides, syntax colours and v2
      asides: done in the next entry.

- [x] Asides on v2, ⎋ for asides, code colours (2026-12-05,
      `feat/aside-esc-syntax-v2`). v2 asides: the fork is configured with
      mode "default"; because a v2 prompt answers when it goes in, the reply
      counts as done when the copy's turn goes `Idle` after `Running`
      (`AsideState { reply, running, done }`, a oneshot; an idle before it
      ran is stale). Checked live on v2 (Ollama). ⎋ on the canvas dismisses
      the newest aside (`DismissLatestAside`, `CANVAS_KEYS`; with no aside
      it passes the key on). Code colours in the review diff: `syntax.rs`, a
      line scanner (keywords, strings, comments, numbers) picked by file
      extension (Rust, JS/TS, Go, C-family, Python, shell, Ruby,
      TOML/YAML, SQL; none for Markdown or text). Added and removed lines
      get a tinted background so the colours show. Gotcha hit: a scripted
      edit against text from before `cargo fmt` missed silently (the ⎋
      binding wasn't added); the live check caught it.

## Steering follow-ups (2026-12-05, after #180)

- [x] Findability (`docs/steering-features`): README "Steer agents while they
      work" and "Review before you merge" features, plus a ↵ / ⌘↩ row in
      Keys. Help has Queued / Steered / Aside / Loop note terms and rows
      for ⌘↩ and ⎋. Settings → Keybindings has a fixed "While typing a
      reply" block (↵, ⌘↩, ⇧↵, ⎋). Card headers show "ask", "changes" and
      "note" on hover (not on subagents or folded branches).

- [x] Rough edges (`fix/steering-rough-edges`):
      - The queued box's 1px dashed border now comes out of its padding, so
        it's exactly as tall as layout says. The remaining cut-off while
        streaming is the card's height spring catching up; it's gone once
        the reply settles.
      - Asides send `recent` (the branch's latest work as the board shows
        it, `meta::transcript(.., 2000)`) inside the prompt, since the
        forked session may not have saved the running turn yet.
      - A reply while the turn waits on an approval (Blocked) is queued
        like one mid-turn, instead of being appended and flipping the
        branch to Running.
      - Loop notes can be added before a run (`Swarm::loop_notes`; Start
        moves them into the run). Judges get them too ("weigh them in your
        verdict"). `loops::notes`/`notes_mut` pick the run's notes or the
        pending ones.
      - Answered asides are saved with the board (`Board::asides`, in the
        board file) and come back after a restart. A restored one has no
        live copy: keeping it adds the branch with the saved session id,
        which resumes on use; dismissing it closes nothing.

- [x] Review panel (`feat/review-merge-targets`): long lines scroll
      sideways (`ListHorizontalSizingBehavior::Unconstrained` sized from
      the widest line). The cap is now 100,000 lines, which only bounds
      memory since the list draws what's on screen. "into <branch> ⇄"
      cycles the merge target through every other checkout (main first,
      from `repo::worktrees`). "…and branch" removes the worktree, then
      deletes its branch only if merged (`git branch -d`, new
      `repo::delete_merged_branch`), and says when it kept unmerged work.
      Checked live: a conflicting merge says "Didn't merge overhead/feat:
      merge conflict" and leaves no MERGE_HEAD; sideways scrolling and
      target cycling work.

- [x] Live checks (`test/steering-live`, Ollama):
      - v2 steering in the app: ⌘↩ mid-turn shows "steered", the agent
        answers it, and the saved board holds one entry for it (with the
        echo's id, `steered = true`), not a duplicate.
      - v1 stop with a queued message: the tool call is rejected, the
        branch says "The message queued for this turn wasn't sent.", and
        no reply to it arrives 30 s later.
      - Keep as branch (fresh): replying on the kept branch works ("first
        planet you named" → Mercury).
      - Keep a restored aside after a restart: this failed ("This branch
        has no agent session to continue."). Fixed: keeping a restored
        aside now sends `AgentCommand::Attach` so the branch resumes the
        saved session ("last planet" → Earth, correct).
      - Review merge conflict: covered in the review PR.

- [x] Fully fixed (`fix/steering-fully`):
      - Cut-off while streaming: a card that follows its newest entry
        scrolls by what its height spring hasn't caught up yet
        (`frame.rect.h - a.rect.h`), so the live line and queued messages
        stay visible while it grows. Checked in the demo mid-stream.
      - Asides see the real state and can't act. The copy's source
        (`AsideAsk::source`): at rest, a fork as it stands; mid-turn with a
        cursor before the turn (v2), a fork there; otherwise (v1 mid-turn),
        a fresh session in the same folder that reads the conversation as
        the board shows it (`meta::conversation_text`). It's always told the
        whole current turn (`meta::turn_so_far`: thinking, tool calls and
        their status, pending approval or question, queued messages). It
        gets no tools (`aside_meta`: `claudeCode.options.tools = []`): the
        local model told "don't run tools" had tried to redo the work. A
        mid-run fork had shown it a half-finished tool call it tried to
        finish ("interrupted, re-running").
      - Keep as branch no longer continues the tools-less copy: the kept
        branch holds a `seed` (the exchange), and its first reply forks the
        parent's session (with tools) and says the seed before the message.
        This works the same after a restart (no Attach needed). Checked
        live: the agent quoted the side question back.

- [x] Docs match the final behavior (`docs/steering-final`): README (ask
      aside: no-tools copy, keeping continues from the agent, survives a
      restart; loop notes before a run and for judges), help terms, the
      Keep tooltip, loop-note copy ("its agents and judges read it"). Agent
      guides: overhead-acp-agents "Mid-turn messages, steering and asides";
      overhead-loops "Loop notes".

- [x] install.sh's closing hint names Settings → Board tools (the outside
      agents setting moved there in #171).

## Zoomed-out truncation: options (2026-12-07, discussion only)

User: truncation across zoom levels still feels weird; wants a balance
between overload and uselessly cut names. Inventory of what we do now
(canvas.rs):
- Five cutters, each with its own guessed glyph width: `fit_words` 0.52em,
  `shorten`/`text_fits` 0.55em, `wrap_name` 0.58em, session titles
  0.55×0.92. None measure, so names get cut while there's still room, or
  run over the edge.
- Each cuts differently: session titles mid-word ("Review auth/to…"),
  branch names wrap to 2 lines at words, previews cut at a word, paths cut
  from the front, cluster/session names hidden (hover) under 10 chars.
- Room is decided per item (card width / `caption_width` / `title_width`),
  so the same name flips full → cut → hidden as you zoom, with no
  hysteresis.
Options offered: (A) measure with the text system, one `fit_text`;
(B) one cutting policy; (C) a short-form ladder (full → part before "·" →
hidden) instead of cutting; (D) map-style labels placed by priority that
drop instead of shrinking; (E) hysteresis at the zoom thresholds.
Recommended A + C + D (E is cheap and comes with it). User: "do it all
as you propose".

Built (`labels.rs`, `place_labels` in canvas.rs):
- [x] A: `GlyphWidths` measures with the font's advances (cached per
      char, regular and medium); the five guessers (`fit_words`,
      `wrap_name`, `shorten`, `shorten_path`, title/caption estimates)
      are gone.
- [x] C: `labels::forms`: whole → two lines (balanced, broken at " · ",
      dot dropped) → part before " · " → path tails → hidden. With hover
      titles off, a word cut with "…" is the last rung (the setting's
      meaning).
- [x] D: `Plan::place` places by priority (needs you, selected, failed,
      running, idle, done; titles before branch names), in a 96px grid,
      avoiding other stars. State words are reserved first (a done
      branch's "done" was run over); chips are added afterwards via
      `Plan::grow` (they had cost "Review auth/tokens" its name).
      Previews go in a second pass in what room names left.
- [x] E: `GROW_SLACK` 6px to grow back to a longer form than last frame.
- [x] Group names use the same ladder (no more `.truncate()` zoomed out).
- Not changed: full-size card/group headers still use gpui's truncate
  (left-aligned, ≥65% zoom); terminal star lines are mono excerpts.
- Verified in the demo at 23/28/35/44%: no overlaps; Proposal A/B/C step
  to their short forms at 23%; hover shows "Proposal B · 401
  interceptor".
- Merged as #195 (2026-12-07, 3c09955): check.sh OK on main (380/382),
  pr_validation dispatched on main, app reinstalled.

## Critique #2 fixes (2026-12-07)

Merged as #193 (2026-12-06); main checks green (368/370 tests), CI validation passed, app reinstalled.

User: fix all four groups; #192 merged first. Built on `design/critique-2`:
- Blue means working only: `accent` is now a light neutral (#cfd2d7) for
  controls, links and focus (▶ Start, toolbar buttons, "update", drop line,
  markdown links, plan selection). Settings' adapter note and "Edits apply
  from the next round" went neutral. The note popover lost its one-sided
  accent edge and its border-under-shadow (one elevation).
- Drag is visible: `drag_grip` (two dot columns, drawn) in the first card
  header's left margin on hover; a one-time tip on a real board's second
  session (`Settings::seen_drag_hint`, `SettingChange::SeenDragHint`).
- Undo and keys: `Board::remember_arrangement` / `undo_arrangement` (last
  30, not saved) before every drag, pin, swarm move and keyboard move; ⌘Z
  takes the newer of the last delete and the last arrangement. ⌘⌥↑/←
  and ⌘⌥↓/→ (`MoveSessionEarlier/Later`, also in ⌘K) move the selected
  session in its group.
- Found while verifying: moving a session within its group could reorder
  the groups (they follow their first session's place in the board's
  order). `Board::reorder_within` only permutes the slots the group's own
  sessions hold; drags in the same group and keyboard moves use it.
- Zoom bands: `LOD_ZOOM` 0.65; a long branch name wraps to two lines when
  there's a line to spare (`name_wraps`), which there isn't at 25% (rows
  too short), so names still cut there; from ~38% they're whole.
- Tests: `arrangements_undo_moves_pins_and_swarms`,
  `reordering_within_a_group_leaves_everyone_else_in_place`.

## Arrange anywhere + pin (2026-12-07)

User picked from "what next": 2 drag at every zoom, 3 pin, then 4 a fresh
critique. Built on `feat/arrange-anywhere`:
- Drag works at every zoom: `session_handle` is the first card's header at
  full size, else (compact layout) the band the title floats in; zoomed
  out an invisible hand-cursor strip marks it. Verified at 25%.
- Pin: `Session::pinned` (serde default, skipped when false),
  `Board::toggle_pin`, `TogglePin` (⌘K "Pin/Unpin session", hover toolbar
  "pin"/"unpin" on the first card), "pinned" after the title. Pinned
  sessions lead only their innermost group (`grouping::fill`), so groups
  keep their order. Test: `pinned_sessions_lead_their_group_without_moving_groups`.
- Critique #2 (native, design review only): 31/40 (was 30). P2: blue is
  both accent (Start, links, toolbar, update, drop line) and running;
  amber adapter note in Settings; drag/pin invisible until tried. P3: 60%
  body ~8px; middle band cuts branch names. Also: no ⌘Z for moves.
- Known edge (from #190, not fixed): with "compact zoomed out" off, the
  zoomed-out session title floats over the first dot (agent sessions have
  no title band at full-size layout).

## Reddit-style review, round 8 (2026-12-08)

Fresh shots after #202 (⌘J → ⌘⇧D fork composer, ⌘N new-session composer,
⌘/, light 23%). Verdict 9/10 (same). Issues: 1 at 23% "started →" butts
into the session titles above it ("refresh" sits on "started"); lineage
labels aren't obstacles to the label planner; 2 the first entry's hover
"copy" chip is clipped by the entries viewport (its top is cut off under
the header line); 3 the new-session line "New agent in auth-rewrite ›
auth/tokens" is a click-to-change control that looks like plain text; 4
Fork mode's line is identical to Reply's, so nothing says the text starts
a new branch beside Proposal C rather than replying to it.
User: "fix all". Built on `review/reddit-8`:
- [x] 1. Zoomed out, "started →" goes above the line only if clear of
      every placed label (`paint.plan`), else below it, else not drawn.
- [x] 2. `cull_entries` tells the builder an entry is at the window's top;
      its hover chip then floats on the entry's bottom edge instead.
- [x] 3. New-session placement drawn as a bordered control with ▾ (inner
      element: a flex_none + truncate box collapsed to "N").
- [x] 4. Fork mode's line: "Fork · a new branch beside <branch>".
- check.sh CHECKS-OK.

## Reddit-style review, round 7 (2026-12-08)

Fresh shots after #199 (demo: ⌘F "token", ⌘K "for", scroll-zoom to 30%,
light 28%, plus round 6's set). Verdict 9/10 (up from 8.5). Issues:
1 ⌘F frames the match with its card's header under the find bar (title
and chips hidden); 2 ⌘K "for" lists 7 unrelated settings ("Refresh names
and notes: Every hour") under the one real hit: fuzzy matches scattered
letters across words; 3 at 30% "Proposal A · silent refresh" takes its
full name and Proposal B gets none (greedy placement, ties left to right):
a name for everyone should beat one long name; 4 nothing selected, the
composer's right side still says "⌘L to reply". Carried: long replies run
off the window at 100%.
User: "fix them all". Built on `review/reddit-7`:
- [x] 1. Found entries frame with their branch's header (`with_header`)
      when it fits.
- [x] 2. `commands::tight_match` (substring, every word, or word initials);
      the palette drops scattered matches when any tight one exists.
      "for" → Fork…, ask before risky… (was 8 rows).
- [x] 3. `Plan::place`: needs-you first; then every calm name reserves its
      shortest whole form before growing (`Grid::remove_owned`). Test
      `a_name_for_everyone_beats_one_long_name`.
- [x] 4. Nothing selected: no "⌘L to reply" (empty board: "⌘L to type").
- Found while verifying: #198's 6px LABEL_GAP dropped "Review auth/tokens"
  at 23% (titles there have 2.7px to spare). LABEL_GAP is now 2px. And
  #199's lifted "started →" ran into titles zoomed out: lift full size only.
- check.sh CHECKS-OK (389/391).

## Reddit-style review, round 6 (2026-12-07)

Fresh shots after #197 (demo at 100% via ⌘J, 28%, 23%, ⌘K; empty repo).
Verdict 8.5/10 (same; polish landed, new seams show). Issues:
1 at 28% "Proposal A · silent refreshProposal B": neighbouring names touch,
no gap (23% shortens them, so it's the band in between); 2 palette details
clip mid-word with no ellipsis ("sliding session", "any ACP"); 3 empty
board: the composer is right there but says "Start a session to have
something to reply to" — you must ⌘N before typing; 4 ⌘J framing cuts the
sibling session's card at the window's right edge; 5 "↓ ●" amber pill at
the bottom-left has no words; 6 swarm areas are left-ragged (perf-sweep
sticks out past auth-rewrite's left edge). Carried: Auto is the default.
Praise: model ladder in headers, light theme, redo, first-run panel.
User: "all". Built on `review/reddit-6`:
- [x] 1. `labels::LABEL_GAP` (6px each side) in `Plan::place` and `grow`:
      names keep clear of each other; at 28% the proposals show their
      short forms. Test `neighbouring_names_never_touch`.
- [x] 2. Palette details cut at a word with "…" (`detail_room` +
      `labels::cut_words`). The palette now renders in `UI_FONT` (it used
      the system font, so measured widths were short); key glyphs count a
      full em (⌘⇧ come from a fallback font).
- [x] 3. Empty board: Reply/Fork with no target start the first agent
      (`StartSession(Default::default(), …)`); placeholder "What should the
      first agent work on?", aim "Nothing here yet: ↵ starts an agent".
      Not submitted live (would start a real agent).
- [x] 4. `frame_top` slides sideways (`clear_center`) so window edges cut
      no card while the target stays in view. ⌘J now shows Review whole.
- [x] 5. Off-screen beacon reads "↓ needs you" / "↓ 3 need you".
- [x] 6. Top-level areas lined up on the left share the widest left reach
      (`aligned_reach`); perf-sweep no longer sticks out.
- check.sh CHECKS-OK (385/387).

## Reddit-style review, round 5 (2026-12-06)

Fresh shots after #193 (demo at 100/38/25%, ⌘K, ⌘J, empty repo). Verdict
8.5/10. Issues: 1 launch/⌘J camera centres the card and clips the swarm
title (first line read is "Repeat until done · not started"); 2 hover
toolbar butts into the card name ("silent refre|ask"); 3 a session's dot is
amber at 38% (a fork needs you) but grey at 100%, unexplained; 4 at 25%
content spills out of swarm areas (bench's terminal lines past perf-sweep's
bottom, Profile cold start's dot left of its area); 5 empty board's composer
says "click a branch to reply" with no branches; 6 vocabulary carried over
(loop row, "q3", unlabeled dashed "started" line when zoomed out); 7 demo
has no costs so the board-spend total never shows in the demo or README
shots; 8 no light theme (carried). Praise: neutral accent makes amber pop,
⌘K context-first, first-run panel, zoom bands.
User: "fix em all". Built on `review/reddit-5`:
- [x] 1. Jumps (⌘J, any `focus`) frame the branch with its swarm's context:
      `context_candidates` (whole swarm, swarm top-left → branch, swarm top
      above branch), the first that fits at the jump's zoom
      (`Canvas::with_context`), placed near the window's top (`frame_top`);
      the focus hold re-frames the same way. Launch itself is a fit with
      nothing selected (the clipped view came from ⌘J).
- [x] 2. Hover toolbar on the header's own ground (tinted when waiting)
      behind a 28px fade, title row only, so names fade out before "ask".
- [x] 3. Zoomed-out session title dot = its first branch's own status (was
      the session roll-up: amber at 38%, grey at 100%).
- [x] 4. `area_reach`: a swarm's area grows (screen px, capped 160) to hold
      its sessions' zoomed-out titles; compact terminals get
      `COMPACT_TERMINAL_HEIGHT` 280 for their three-line caption.
      Also: `wrap_name` breaks long zoomed-out names between words itself
      (gpui put "Proposal C · sliding…"'s "…" on a line of its own).
- [x] 5. Empty board's composer: "Nothing here yet: ⌘N (or New session)
      starts an agent".
- [x] 6. Loop row "↺ Loop: <template> · <state>" with a tooltip; "started →"
      / "← started" names the lineage arc at every zoom; demo label "q3" →
      "ship by Q3".
- [x] 7. Demo branches report usage (`mock::spend`, steady figures): top
      bar $3.46, cards' context and cost. Exposed fork headers cramming a
      context meter into the title row: forks now show it only at 80%+.
- [x] 8. Light theme: `Settings.appearance` (Dark default / Light / Match
      system), `Theme::light`, state/chip/diff/syntax/tool colours moved
      into `Theme` fields, `Palette::light` for terminals, `apply_theme` in
      main (on settings changes and `observe_window_appearance`), workspace
      observes `Theme` to repaint the cached canvas and swap terminal
      palettes. Contrast test for both themes. Settings switch knob now
      contrasts its track (was text-on-accent, near-invisible in light).
- Docs: README hero/overview recaptured + light.png row, DESIGN.md light
  tokens and the new rules.
- Merged as #194 (2026-12-07); main checks green (372/374), CI validation passed, app reinstalled.
- Known: macOS draws the title bar in the system's appearance, so forcing
  Light on a dark Mac leaves a dark title bar (Match system agrees).

## Reddit-style review, round 4 (2026-12-07)

Written as an /r/dev post from fresh screenshots after Graphite (#188) and
the critique fixes (#190): demo at 100/80/48/25%, palette, find, help,
planning, empty repo. Verdict 8/10 (unchanged; looks better, same gaps).
Issues: 1 can't arrange the canvas (auto-layout only); 2 empty state's CTA
panel vs. the composer at the bottom, and a fresh top bar that leads with
an adapter-update sentence plus "Agent: Claude Agent 0.113.0"; 3 (withdrawn:
wrong) "Claude-only in practice"; 4 hover-only
card actions, "note" means the metadata model; 5 no light theme; 6 vocabulary
load (Round, Trail, Jev, q3, "Repeat until done · not started"); 7 middle
zoom repeats the worktree under each session and cuts titles; 8 no
board-wide spend (per session and per loop run only). Praise: ⌘J, honest
accessibility section, the zoom bands, demo terminals.
User picked 1, 2, 4+7, 8 (all but 3 and 5). Built (`review/reddit-4`):
- [x] 1. Drag a session by its header (first card's or a terminal's; open
      hand cursor) to reorder it in its group or move it into another swarm
      (`SessionDrag`, `drop_slot`, `Board::move_session`; order = the
      board's session order, which layout and grouping follow). A 3px
      accent line shows the slot (pinned to the window edge when the
      sibling's tree is off screen) and a chip says "Move X here / to
      swarm" or why not (other worktree, kind, status grouping). Full-size
      zoom only. Tests: `sessions_move_before_after_or_to_the_end`,
      `dragged_sessions_land_between_siblings_and_stay_in_their_worktree`.
      Verified by driving real drags (scratchpad `drag` helper).
- [x] 2. The adapter-update sentence left the top bar: the agent label
      gains an accent "update" link (tooltip says versions; click opens
      Settings → Agents via `OpenAgentSettings` / `open_window_at`). The
      first-run panel follows ⌘N: its three options become "↓ Type what you
      want in the bar below, then ↵" (`Composer::is_new_session`).
- [x] 8. Board-wide spend in the top bar (`board_spend`, by swarm in the
      tooltip; none for local-model estimates or before any cost).
- [x] 4. Hover toolbar: "note" → "summarize", plainer tooltips.
- [x] 7. Zoomed out, a session's worktree name shows once per swarm
      (`repeated_worktree`); full-size cards still each name theirs.
- Fixed the stale "colourless starlight" comment in `theme.rs`.
- Not done (not picked): 5 light theme.
- #3 was wrong and is withdrawn: any ACP agent runs (Settings → Agents or
  `$OVERHEAD_AGENT`; README "Bring any ACP agent"), and other models run
  through the Claude adapter, e.g. a local Ollama model via
  `scripts/with-ollama.sh` (how real-agent tests run). The review judged
  from the UI (Claude model picker, "Agent: Claude Agent") without checking
  the README or settings; check the docs before claiming a gap.
- The fair part (discoverability) fixed in-app, at the user's ask: Settings
  → Agents says "the Claude adapter by default, or any ACP agent
  (Choose…)" and has a visible line on local models (or, when
  ANTHROPIC_BASE_URL points elsewhere, which server models come from);
  Model says it's the Claude adapter's list (local servers map the names;
  other agents pick their own). The top bar says "Agent: … via <host>"
  (`backend::model_server`) and clicking it opens Settings → Agents. ⌘K
  "Change agent or model…"; ⌘/ gained an "Agent" term.

## Critique of Graphite (2026-12-07)

- `$impeccable critique` (native: design review only): 30/40. P1: header
  hierarchy (swarm/worktree/session rows read alike, ~170px of meta before the
  first card); root card header has no title. P2: amber adapter-update notice
  spends the needs-you colour; connectors are the faintest ink and the dashed
  cross-session link is unexplained; status/meta text 8–9px at fit zoom.
  Snapshot in `.impeccable/critique/` (gitignored).
- User picked: everything, restructure OK. Built:
  - Session titles live in the first card's header (`RootTitle`,
    `LayoutConfig::root_header` 46, `NodeFrame::header`); agent sessions no
    longer get a 44px row above (`agent_header` is 0 at full size, the
    compact band zoomed out). Labels, worktree, model, context, cost on the
    card's second line.
  - Worktree groups inside swarms: small muted label (`inner_cluster_header`
    26), path on hover.
  - Neutral: status-bar flash messages (were orange), label chips (were a
    hue per label, incl. amber/red/green/blue), "started" lineage arcs (were
    accent blue; now labelled "started" at the crest). Connectors brighter
    (text_muted 0.55).
  - `LOD_ZOOM` 0.45 → 0.6 (cards' body text was ~6px at 45%); header text
    floored at 9px (`legible`).
  - Palette lists "Review session's changes" in the demo too, with why it
    can't; aside composer line shortened.
  - Not changed (deliberate): far-band swarm names stay beside their areas
    (the band is ~8px tall there); a selected card that needs input keeps
    the white selection outline (amber stays in its header tint, pill and
    ring).

## Redesign: Graphite, the category standard (2026-12-06)

- Asked for a cybercore redesign; the direction round (The Cyber Homepage /
  Net Void / Circuit Transit) ended with the user taking the category
  standard, craft bar Zed and Raycast. Recorded as a brand commitment in
  PRODUCT.md; direction contract in `.impeccable/surfaces/`.
- Built: graphite palette in `theme.rs` (blue = running and accent, amber =
  needs you, red = failed, done neutral; notices no longer amber). The
  starfield became a world-space dot grid (`paint_grid`, 24-unit lattice
  doubling as you zoom out). Swarm nebulae became flat, rounded section
  tints. Status dots, card halos, terminal dots and spark heads no longer
  glow; the card's border is its one elevation (radius 12). Settings: "Canvas
  grid", "Swarm areas"; the black-hole intro is off by default.
- Card header actions (ask, changes, note) float over the header's right end
  as a raised toolbar on hover; an always-laid-out hidden row had truncated
  every branch name.
- DESIGN.md rewritten ("Graphite", with tokens). README media in `docs/media/`
  recaptured (6 stills, 2 GIFs, keybindings) and alt text updated.
- Review: no shipped finish-reviewer agent exists in this harness, so the
  review was an in-thread pass over the captures (near / fit / far, palette,
  find, help, plan, settings).
- Merged as #188 (2026-12-06): checks pass on main, pr_validation passed,
  app reinstalled.

## Reddit-style review, round 3 (2026-12-05)

Written as an /r/dev post from fresh screenshots (demo + empty repo).
Verdict 8/10 (was 7): ⌘J, context palette, glossary, repo title and the
zoomed-out overlap fixes all landed. The user asked to fix 1–5 and 8:
- [x] 3. Permission default was a surprise (Auto on a fresh install). Auto
      stays the default (dogfooding round 1: Ask first stalled work), but
      the first-run panel now has "Before an agent acts" with the four
      modes as chips and a line on what the current one means
      (`AgentMode::what`); one click saves it. `feat/first-run-permissions`.
- [x] 1. Settings → Agents is a junk drawer; "Jev" unexplained; loop
      toggles under Agents. `feat/settings-sections`: three new sections.
      Agents keeps the agent, notifications, permissions, model and
      Claude's subagents; **Board tools** (scope, ask before risky actions,
      outside agents); **Names & labels** (the metadata model and its five
      options); **Loops** (merge the winner, clean up worktrees, and the
      judge, now "Yes/no judge": "the small model that answers yes or no,
      with how sure it is"; Jev is named in its details; providers read
      "TypeSafe (hosted)" / "Ollama (Kev, on this machine)"; the label
      picker says "The yes/no judge (Jev)"). Every message that pointed at
      "Settings → Agents" for a moved setting now names its new section
      (board tools errors, the outside-agent relay, Jev setup errors, the
      loop judge help, metadata label errors); the acp-agents skill too.
- [x] 2. An older adapter on PATH is used silently while the latest is
      offered just below. `feat/adapter-behind`: the running adapter's
      version comes from its status line (`running_claude_version`: Claude
      adapters only); when one overhead didn't download is older than the
      latest release (`outside_update`), Settings says so in orange, the
      button reads "Download v0.115.0 and use it (208 MB)" (the download
      already switches to it; the PATH copy is left alone), and the top bar
      says it once per run (`announce_agent_update`, also called when the
      agent reports its version, since the release check can finish first).
      Verified with this machine's pnpm-installed 0.113.0. The download
      itself wasn't rerun (unchanged since #159).
- [x] 4. The demo's terminals are real login shells showing user@host.
      `fix/demo-terminals`: in the demo, terminal sessions run
      `overhead demo-shell <name> <dir>` (`mock::demo_shell`) in the PTY:
      canned output ("bench" plays a cargo bench run), a `demo@overhead`
      prompt, and anything typed is answered "not run (this is the demo)";
      `exit` ends it. `Terminals::open` takes a program + args now. Found
      on the way: a terminal's zoomed-out caption was as wide as its card,
      so a long last line ran into the next caption; it's capped like a
      branch caption (halfway to the nearest star).
- [x] 5. Zoomed-out summaries cut to ~3 words ("write…"). Cause: the
      one-line caption was wrapped and clamped to one line, so gpui kept
      only the first wrapped line whenever `fit_words`' estimate (0.52em a
      character) ran long, and a path couldn't wrap at all. A one-line
      caption is now unwrapped and truncated at the exact width ("Viable as
      a baseline; …", "write 0042_backfill.sql"); two lines still wrap.
      `fix/far-summaries`.
- [x] 8. "⌘⇧enter" spelled out; swarm-header buttons peek under the top
      bar; a "Settings" heading under a window titled Settings.
      `fix/review-polish`: macOS labels draw named keys as symbols
      (`keymap::symbols`: ↩ ⎋ ⇥; gpui leaves them as words); a 16px fade
      (solid for 8) under the top bar hides slivers of anything scrolled
      almost out of view; the Settings sidebar heading is gone.
- Not taken now: 6. the dashed spawned-by line isn't explained; 7. the
  root card's header has no name.

## Metadata model (2026-11-26)

Asked for by the user: a second, configurable model that keeps names,
labels and notes up to date, so Claude can do the dev work while a local
model handles metadata. Claude Code titles sessions with its own small
model through the same endpoint as everything else (on the Ollama setup
gemma wrote "Mcp__overhead__spawn_agent…"), so this can't be split inside
Claude Code: the app makes its own calls (`meta.rs`).

- Protocol: Anthropic Messages (`POST <base>/v1/messages`), which
  Anthropic, Ollama ≥ 0.14 and gateways serve. `thinking: disabled` is
  sent: gemma4 otherwise spent the whole budget thinking and answered
  nothing (verified with curl; both honor it).
- Settings → Agents: "Names and labels by" (The agents (default, i.e.
  off) / Local model (Ollama) / Anthropic / Custom endpoint), job toggles
  (names, status labels, summary note), "Status labels picked by" (Jev
  (default) / the metadata model), `label_vocabulary` (blocked, needs
  review, done, risky) and `meta_model` / `meta_endpoint` in settings.toml.
  Key: `OVERHEAD_META_API_KEY`, else `ANTHROPIC_API_KEY` for Anthropic.
- Jobs (`meta::meta_jobs`, pure), only for sessions at rest (a turn
  ended): session titles (first reply, then at 2×/4×/… user turns), fork
  names (once a fork has replied), swarm names (still "swarm-N" with a
  goal), status labels (vocabulary only; Jev asks yes/no per label and
  keeps p ≥ 0.7), and a 2–4 sentence summary note. Labels and summary
  each remember the output fingerprint they last ran on (separately: one
  shared marker skipped the summary — found live).
- People win: "Rename…" (⌘K, for session/branch/swarm) marks a name as a
  person's (`MetaState::human_named`); model labels live in
  `Annotation::auto_labels` (fainter, italic chips; replaced each look; a
  person adding the same label takes it over, removing works on both); a
  person's note is never replaced. Claude Code's titles are dropped while
  a metadata model does names.
- Runs: every 2 s at most, two requests in flight, a minute's rest and a
  status-bar message after an error. State (`Board::meta`) is saved with
  the board.
- Verified live (Ollama agent, gemma4 as the local metadata model, Jev
  labels via the local mock): "swarm-1" → "startup-optimization"; the
  title → "Creating a haiku about refresh tokens"; Jev applied "needs
  review"; the summary note arrived once thinking was disabled. Fork
  naming is covered by unit tests only.

- Periodic refresh (2026-12-05, `feat/meta-refresh`, asked for by the
  user: "so that titles and whatnot stay up to date"). Before: titles
  redone only at 2×/4×/… user turns, fork and swarm names once, labels and
  summary at turn ends; nothing while an agent works, so a long run kept
  its first title. Now Settings → Agents → "Refresh names and notes"
  (`meta_refresh_minutes`: turn ends only / 5 / 15 (default) / 60): every
  job whose subject changed since it last ran is redone once the interval
  has passed, working sessions included (their first title and note come
  right away). Fingerprints: the conversation (`output_print`) for titles,
  labels, summaries; the node for forks; the goal for swarms (a model-named
  swarm follows a new goal). `MetaState::refreshed` (key, unix time,
  print), written when any job finishes. `meta::track_existing` records
  what an older version named as of now, so turning refresh on doesn't
  redo the whole board. People's names and notes stay theirs.

## UX review pass (2026-11-26)

`$impeccable critique` of the whole app scored 27/40 (snapshot in
`.impeccable/critique/`). The user picked: all P1s and P2s, plain words for
the jargon, and the minor items. Done in `fix/ux-review-pass`:

- **Undo delete**: ⌘⌫ takes a session off the board but keeps it 10 s
  (`Workspace::recently_deleted`, `UNDO_FOR`); "Deleted “X” · Undo ⌘Z" in
  the top bar; its agent/shell stops only when time runs out (or the next
  delete). `Board::restore_session` puts it back at its index;
  `CanvasView::restored` drops its exit ghost.
- **Captions under stars**: `layout::preview_of` (on `NodeFrame::preview`)
  — the agent's last prose sentence(s) (code, fences, shell output and
  markdown links stripped), else the tool's phrase with file names, else
  the prompt. Pre-cut to fit (`canvas::fit_words`; gpui's ellipsis
  misplaces centred text) and wrapped over the band's lines. Was: the last
  *wrapped* lines ("lines)", ").await?;", "le▍").
- **Names zoomed out**: hidden only when fewer than 10 characters would
  show (4 for a session that needs you); otherwise truncated. Matches the
  user's earlier "hide rather than truncate to meaninglessness".
- **Beacons**: one pill per edge ("↓ Profile cold start needs you", "← 2
  need you"), solid with a shadow, at the edge; goes to the nearest.
- **⌘1** lands on the selected branch, else the nearest; **find** marks the
  matched text in plain lines (not Markdown-rendered ones yet); **fit**
  frames branches/terminals (node rects are already board coordinates),
  not the layout's reserved width.
- Words: "trunk" shows as "main line" (`model::shown_label`; stored name
  unchanged), "Group: swarm › worktree", "Repeat until done" for Ralph,
  "stops if stuck ×2", no "rev N"; "1 session".
- Minor: entry hover toolbar floats on the entry's top edge; label filter
  pill in the top bar; composer's Reply/Fork look off with nothing
  selected; `$` hidden and the real model named when ANTHROPIC_BASE_URL is
  not Anthropic (`backend::costs_are_estimates`, `env_model`); long paths
  as "…/parent/name". Not changed: agent-written titles like
  "Mcp__overhead__…" (Claude Code names them).

## Labels and notes (2026-11-26)

Requested by the user: labels are custom tags shown as chips; notes are
long-form text a dev keeps alongside the work. Decided (defaults, built
without a round of questions): they go on **sessions and swarms**.

- Model: `Board::annotations: Vec<Annotation { subject: Subject::Session
  | Subject::Swarm, labels, note }>`, saved in the board index (dropped on
  load if the subject is gone). `add_labels` takes comma-separated text
  (cleaned: trimmed, `#` dropped, ≤32 chars, deduped ignoring case),
  `remove_label`, `set_note` (empty removes); an annotation with nothing
  left is dropped. Edits bump the session revisions (cached layout).
- Canvas: up to 3 chips (then "+n") after the card title and the swarm
  name, each in a steady muted hue picked by hashing the label; ✎ when
  there's a note. Clicking ✎ (or ⌘K "Show … note") opens the note as a
  popover under the header, over everything, with Edit and ✕; saving a
  note opens it. Hidden zoomed out. Tried first: the selected session's
  note pinned beside its card; it collided with the next session and
  covered branches, so it's on demand now.
- ⌘K (selected session, and its swarm): Add label…, Remove label…, Add/
  Edit note…, Show note, Remove note. Composer modes `Labels` (lists the
  labels already in use) and `Note` (multi-line, starts from the note).
- Agents: board tool `annotate { session | swarm, add_labels,
  remove_labels, note }` (read with just the subject); `board` shows
  `[labels: …] [note: first line]`.
- Verified in the demo (which now has labels and a note): chips, "+1",
  ✎ click opens the popover, Edit fills the composer, ⌘K add label.
- Then (same PR): **branch labels** (`Subject::Branch(session, node)`;
  ⌘K offers branch, session and swarm for a non-trunk branch; chips in
  the branch header; `annotate { branch }`), a **label filter** (⌘K
  "Filter by label…": sessions without it, on themselves, their swarm or
  any branch, dim like planning mode; a "Showing <label> ✕" pill at the
  top clears it), and **chips zoomed out** (two at most, right after the
  session title or swarm name, at reading size, only when they fit; the
  title width is estimated at 0.45em a character, measured ~0.41).

## Terminal sessions (2026-11-23)

- Real shells via `alacritty_terminal` 0.26 (PTY + VT parser + grid, the core
  Zed uses; pure Rust). `terminal.rs`: pure `screen()` (grid → styled runs)
  and `key_bytes()` (keystroke → bytes, xterm modifiers, DECCKM), a
  `Terminal` per shell, and the `Terminals` gpui entity keyed by session.
  Terminals don't go through `AgentBackend`; the old placeholder
  `OpenTerminal`/`TerminalLine`/`TerminalStatus` plumbing is gone.
- The board stores only shell name, cwd, cols × rows (persisted) and the exit
  code (runtime). Output lives in the emulator; restore = fresh shell in the
  same cwd and size.
- Layout is exact: card = cols × Menlo cell advance (via `TextMeasure`) +
  padding; drawing uses `shape_line(.., force_width = cell × zoom)`. Zoom
  never resizes the PTY; ⌘K "Resize terminal…" does.
- Shell: `$SHELL -l` directly. Leaving alacritty's shell unset goes through
  macOS `/usr/bin/login`, which always exits 0 (found live: `exit 3` showed
  0). Nerd Font families are font fallbacks after Menlo so prompt glyphs
  render.
- Input: a "Terminal" key context wrapping the canvas with `on_key_down`;
  bindings win first, so ⌘ shortcuts still work. ⌘⎋ never reaches the app
  on macOS, so ⌘E leaves. Plain scroll over the focused terminal moves its
  scrollback; typing returns to the bottom.
- Verified live: colors/bold, prompt glyphs, vim (insert, Esc, app-cursor
  arrows, alternate screen), Ctrl-C, scrollback by wheel, `exit 3` → failed
  status, resize (`tput` 80×24) and restart from ⌘K, restore after quit at
  120×36 in the repo dir, click-to-focus, ⌘E, palette focus-out. Idle CPU
  ~1.5% with a shell open.

## Swarm loops, phase 1 (2026-11-23)

- `loops.rs`: `LoopPlan` (template + params: prompt with `{{goal}}
{{iteration}} {{max_iterations}} {{previous}} {{marker}}`, carry, marker,
  guards) on every `Swarm`, plus an optional `LoopRun` (state, iteration,
  active target, history). Both persist in the board TOML; a restored running
  run is paused and its half-done iteration retried on Resume.
- Engine is pure: `loops::control(board, swarm, Start|Pause|Resume|Stop)` and
  `loops::tick(board)` change the board through its methods and return
  `AgentCommand`s. The workspace ticks after every backend poll.
- Ralph template only. Carry: fresh session per iteration (default; previous
  reply carried in `{{previous}}`), same conversation, or fork previous.
  Pass = last agent message contains the marker (`<promise>DONE</promise>`).
  Guards: max iterations, budget (checked between iterations), time limit
  (interrupts mid-iteration), stall (N identical replies).
- Consumed iterations are marked Done so they don't fill the ⌘J queue; loop
  sessions are titled "↺ n · …" and keep that prefix when the agent renames
  them.
- UI: ⌘K "New swarm…" (then set its goal), "Loop · <swarm>…" pages (start /
  pause / resume / stop, goal, prompt, carry, guards); a run rail row under
  each swarm's cluster header with status and controls.
- Verified: demo loop completes on iteration 3 (mock agent scripted for loop
  prompts); live with Sonnet: count.txt 1→2→3, done on iteration 4, $0.29.
- Empty swarms are drawn: `build_clusters` adds a root-level cluster for any
  swarm without sessions (whatever the grouping), layout reserves
  `empty_cluster` room, and the canvas shows "Set goal…" / "▶ Start loop".
  "New swarm…" pans to it.
- Loops are step graphs (2026-11-24): `LoopPlan.steps` (Agent with N
  workers / Judge / Check, each with `on_pass` / `on_fail` → a step or
  Finish), generated from the template + fields (`preset_steps`) until graph
  editing lands. The engine interprets the graph: an edge to an earlier (or
  the same) step ends the iteration and starts the next. It returns
  `LoopEffect`s (agent commands, and `RunCheck` for checks) instead of
  agent commands only.
- Check steps: a shell command (`sh -c`, in each candidate's worktree, else
  where the loop works); exit 0 passes; with several candidates it passes if
  any does and failing candidates aren't judged; failing output becomes the
  next `{{previous}}`. **Approval model (decided by me, per the plan): a
  command runs only after its exact text is approved once** (plan
  `approved` list); editing it needs a new approval. The run waits with
  `awaiting_approval` (rail "Approve check", ⌘K "Approve check and
  continue", status-bar notice), or pre-approve in the inspector. Checks run
  on a background thread (`repo::run_check`, output tail 4 KB); stale
  reports are ignored. Verified live: Ralph + `grep -qx hi hello.txt` in the
  scratch repo, approved from ⌘K, passed, completed.
- Check timeout (2026-11-24): `Guards.check_timeout_minutes` (default 10,
  "No limit" allowed; old plans get the default), a "Check timeout" field in
  ⌘K and the inspector, carried on `LoopEffect::RunCheck`. `repo::run_check`
  runs `sh -c` in its own process group and, past the limit, TERMs then
  KILLs the whole group (so `cargo test`'s children die too); the check
  fails with its output plus "⏱ Stopped: still running after N min." Output
  readers aren't waited on past 2 s, so a backgrounded child can't hang it.
  Verified live: a check-only custom loop running `sleep 120` with a 1 min
  limit was stopped at 1 min, no processes left, run failed with that
  feedback.
- Graph editing (2026-11-24): in planning mode, click a step card to select
  it (Goal/Done aren't selectable). The inspector shows a step editor from
  `loops::step_fields()` (title, prompt or command, approval, agents, each
  iteration, passes when, on pass / on fail → any step or Done) plus "Add
  after: Agent / Judge / Check" and "Delete step". Any step edit turns the
  plan into `LoopTemplate::Custom`, which `normalize()` never regenerates;
  picking a preset again replaces the steps. `add_step` inserts on the pass
  path and sends fails back to the nearest earlier agent; `remove_step`
  points edges into the removed step at its on-pass. `problems()` (no
  command, empty prompt, judge with no agent before it, missing targets,
  pass path that never reaches Done) is listed in the inspector, and Start
  refuses with the first problem. The camera re-frames when an edit resizes
  the diagram. Verified live in `--demo` (perf-sweep: add a Check, start is
  refused with "“Check” has no command.").
- Structured verdicts (2026-11-24): judges get the app's `overhead` MCP
  server over ACP with one tool, `submit_verdict {verdict, winner?,
feedback}` (`app_tools.rs`). A call becomes `AgentUpdate::Verdict`, stored
  on `LoopRun.verdict` and preferred over parsing the reply; text lines stay
  as the fallback (mock backend, v2 transport, agents without
  `mcp_capabilities.acp`). The adapter bridges to stateless MCP 2026-07-28
  (`server/discover`, not `initialize`). Our own tool is auto-allowed.
  Verified live (Sonnet, Implement ↔ Review): the judge called
  `submit_verdict` (pass) with no prompt, its reply had no VERDICT line,
  and the run completed.
- v2 transport offers the verdict tool too (2026-11-24): the MCP logic in
  `Shared` is transport-neutral (`offer_app_server`, `handle_mcp`,
  `is_app_tool`); v2 reads `capabilities.session.mcp.acp`. Verified live with
  `--features acp-v2`: discover → list → `submit_verdict(pass)`, no prompt,
  run completed.
- Worktree cleanup (2026-11-24): `loops::cleanup_plan` lists a finished
  run's app-made candidate worktrees (`.claude/worktrees/`, `overhead/`
  branches only) and deletes every candidate branch except the final
  winner's (with no winner, all branches stay). `git worktree remove` is never
  forced, so worktrees with uncommitted changes are kept and reported.
  Automatic when a run finishes if Settings → Agents → "Clean up loop
  worktrees" is on (default on); otherwise ⌘K "Loop · <swarm>… → Clean up
  worktrees". Verified live on the scratch repo (loser branch deleted,
  winner kept, both dirs removed) and in the demo (auto on / manual off).
- Merge winner (2026-11-24): `loops::merge_plan` merges a finished run's
  latest winner branch into the checkout the run started from (`git merge
--no-ff`, message names the branch, goal and swarm). `repo::merge_branch`
  refuses a target with uncommitted (tracked) changes and aborts on conflict.
  ⌘K "Merge winner" any time after a winner exists; automatic on completed
  runs if Settings → Agents → "Merge the winner" is on (default **off**).
  Auto order: merge, then cleanup (which keeps the winner's branch). Verified
  live (scratch repo `main` got the merge commit + greeting.txt) and in the
  demo (auto, status "merged …").
- Palette rows: titles never truncate; details shrink and stay one line;
  shortcut chips stay right-aligned.
- Fixed: `--demo` saved settings into the real data dir (toggling anything
  in the demo changed your settings). The demo now reads settings but never
  writes them.

## Loop templates (loops phase 3, 2026-11-24)

- Templates: **Ralph**, **Best-of-N** (N candidates in parallel, each in its
  own worktree; a judge picks a winner and decides; later rounds branch from
  the winner), **Implement ↔ Review** (implementer + reviewer until approved;
  defaults to same-conversation carry).
- Engine: `LoopRun.active` is now a list (workers, then a `Role::Judge`); an
  iteration ends when all of them finished. Old saves with a single `active`
  table still load (`one_or_many`). Records keep every session (`targets`) so
  budgets count judges and candidates, plus `winner` / `winner_branch`.
- Judges end with `VERDICT: PASS|FAIL`, `WINNER: n` (Best-of-N) and
  `FEEDBACK:`; `parse_verdict` is lenient about markdown, and no verdict line
  counts as a fail with the whole reply as feedback. Feedback becomes the next
  iteration's `{{previous}}`. Judge prompt is editable
  (`{{goal}} {{iteration}} {{candidates}} {{winner}}`).
- Worktrees: the app creates them where Claude Code puts its own,
  `<repo>/.claude/worktrees/<swarm>-<iteration>-<n>` on branch
  `overhead/<…>` (`repo::add_worktree`, injected into the engine as
  `LoopEnv::make_worktree`; the demo fakes paths). A failure stops the run
  with the git error.
- Fields declare which templates they apply to (`LoopField::applies`), so the
  inspector and ⌘K only show relevant ones; judged templates swap in a worker
  prompt without the done marker (edited prompts are kept).
- Verified: unit tests for both templates, verdict parsing, worktree
  creation against a real git repo, legacy load; demo runs of Best-of-N
  (2 rounds, winner from round 2) and Implement ↔ Review; live with Sonnet:
  Best-of-N ×2 in the scratch repo, both candidates committed on their own
  branches, judge picked candidate 1, done in round 1, ~$0.21.

## Planning mode (loops phase 2, 2026-11-23)

- Toggle per swarm: "✎ Plan" on the run rail, ⌘⇧L (selected session's
  swarm), or ⌘K. The swarm's cluster swaps its sessions for the plan
  diagram (`LoopPlan::graph` → `layout_plan`: steps left to right, loop-back
  arcs below with a guard chip); other swarms dim to 30%; the camera frames
  the swarm.
- Inspector (right-docked, 360px) renders `loops::fields()`, the single
  table ⌘K's "Loop · <swarm>…" pages also use. Choices are chips dispatching
  `UpdateLoop`; text fields (goal, prompt, done marker) open the composer
  (`ComposeLoopText`). New per-loop overrides: model and permissions.
- Edits bump `plan.rev`; a running iteration keeps its rev, and the inspector
  says "Edits apply from the next iteration" (`loops::edits_pending`).
- Found while verifying: plan steps were placed after `Tracks::end()`, so
  they never settled and planning mode spun the CPU at 100%. Fixed, and
  `Tracks::place` now debug-asserts it's called before `end()`. Also: the
  pulse-ring overlay repainted only with the workspace, leaving stale rings
  after camera moves; the canvas now emits `CanvasEvent::RingsMoved`.

## Proposed: swarm loops + planning mode (2026-11-23, decided; phase 1 done)

Proposal page: https://claude.ai/artifact/MZxbxd4jcsKUkCuyjPAzHa (private).

- A swarm optionally owns a `LoopPlan` (steps: Agent / Check / Judge / Human /
  Choose, edges Always/Pass/Fail, guards: iterations, $, minutes, stall) and
  `LoopRun`s pinned to a plan revision, checkpointed every transition.
- The **app** drives the loop with a pure `advance(plan, run, board, event) ->
effects` state machine over existing primitives (Send / Fork / new session /
  fork_alternatives / choose_branch / needs-input). Not agent-side Stop hooks:
  clients can't register hooks over ACP.
- Visual: per-swarm planning mode (cluster becomes a computed flow diagram +
  right-hand inspector; edits are `StepChange` actions shared with ⌘K) and a
  run rail (steps, iteration, budget, pause/step/stop) with an iteration ×
  step grouping.
- Phases: (1) engine + Ralph template, (2) planning mode, (3) fan-out with
  worktrees, check/judge/choose, (4) graph editing + app-hosted MCP verdict tool.
- **Decided (2026-11-23):** every swarm has a loop (not optional); the app
  drives it; worktrees are the agent's business (Claude Code puts them in
  `.claude/worktrees/`; if we ever create them ourselves, use that path);
  templates + parameters before free graph editing.
- Check steps: done (approval per exact command text, configurable timeout;
  see the loop sections above).

## Elicitation (AskUserQuestion) and notices (2026-11-23)

- Claude's **AskUserQuestion** reaches ACP clients only as `elicitation/create`
  (form mode), and only if the client declares `elicitation.form`; otherwise
  the adapter adds AskUserQuestion to `disallowedTools`. We declare form + url
  in v1 and v2. MCP servers' elicitations come through the same request.
- Adapter form shape: `question_<n>` = string with `oneOf [{const,title,
description}]` (array with `items.anyOf` for multiSelect) plus
  `question_<n>_custom` ("Other", free text). Response `accept` +
  `{key: value}`, `decline` = skip, `cancel` = fail the tool call.
- `forms.rs` maps request/response **via JSON**, so the v1 and v2 schema types
  (different Rust types, same wire shape) share one mapping. Tests round-trip
  through the typed v1 schema.
- Board: `ReasoningNode.question: Option<Box<QuestionForm>>` (not persisted,
  like `permission`; boxed to keep `SessionBody` small), status `Blocked`,
  label "needs answer". `AgentUpdate::QuestionAsked/QuestionResolved`,
  `AgentCommand::Answer { FormResponse }`.
- UI: question card in the node (exactly measured: `QuestionFrame::height`);
  click an option to pick (a lone single-choice question submits on pick);
  Submit / Skip / Cancel; typed composer text fills the "Other" field and
  submits; ⌘Y submits, ⌘⇧Y skips; ⌘K → "Answer question…". URL-mode forms
  show the link and open it on Submit.
- **Notices**: a hook's `systemMessage` arrives as `session/update` `notice`
  (v1 needs the `session.notices` client capability; v2 needs none) and
  becomes an `EntryKind::Notice` entry (italic, amber, ℹ/⚠/⛔). Hook lifecycle
  events themselves are not forwarded by the adapter, and clients can't
  register hooks over ACP.
- Turn end / interrupt withdraws a pending form with `cancel`
  (`Shared::withdraw`).
- Fixed while verifying: attached cards (permission and question) were
  under-measured by ~6px (layout used `entry_gap`; render uses `node_padding`
  margin + 1px borders); `CARD_BORDER` now accounts for it.
- Verified live with Sonnet: v1 (pick → "Blue"), v2 (pick → "Blue", and a
  real Stop hook's systemMessage shown as "ℹ Stop says: formatted 2 files").
  ~$0.13 per run. v1 notices not exercised live (same code path as v2 after
  JSON). URL-mode forms tested only by unit test.

## Stable node ids (2026-11-24)

- Every reasoning node has a `NodeId`, unique across the board, assigned by
  `Board::alloc_node` (or `Board::assign_ids` for built trees / older saved
  files — the migration is automatic on load). `Target` is
  `{ session, node: NodeId }`; tree paths are only used for traversal.
- Splitting a branch keeps the original id on the _continuation_ (it keeps
  the agent session, selection and animation track, so it slides into place);
  the prefix and the new branch get fresh ids. The backend needed no change
  for splits, so `AgentCommand::Remap` was removed.
- Branching before a branch's first message (e.g. "continued" after a
  split) adds a sibling under the parent instead of splitting.
- Why it wasn't done earlier: until branch splitting, branches only ever
  appended, so path == identity held. Lesson: introduce stable ids before the
  first structural edit, not after.

## ACP v2 + branch from any message (2026-11-24)

- Cargo feature `acp-v2` (→ `agent-client-protocol/unstable_protocol_v2`).
  With it, the backend initializes with protocol v2 and falls back to v1 if
  the agent doesn't advertise v2 sessions. Status bar shows "· ACP v2".
- v2 specifics handled in `acp.rs` `mod v2`: prompt response = accepted (it
  returns the user message id); a turn ends with `state_update: idle` (only
  if the turn was seen active — idles can be stale); message snapshots
  replace streamed chunks; permission mode and model are both config options
  (`mode`, `model`); updates during `session/resume` are dropped (it replays
  history we already have).
- Cursors: the Claude adapter sends `user_message` (id) then a
  `cursor_update` `before:<user message id>`. Board stores the cursor on the
  user entry. "Branch from here" (canvas ⑂ on hover, ⌘K → "Branch from
  earlier message…", composer "branch before …" mode) splits the node:
  prefix stays (remembers agent session + cursor), the original continuation
  moves under it as fork 0 (keeps its agent session), the new branch is fork
  1, forked at the cursor. The backend is told via `AgentCommand::Remap`
  so its target→session maps follow the moved branches.
- Forks now carry their source (agent session + optional cursor) from the
  board, so forking works from prefixes and from not-yet-resumed branches.
- The mock backend emits fake message ids/cursors, so branching also works in
  `--demo` without the feature.
- Verified live (Sonnet): v2 negotiated; A→B conversation; branched before
  the B message with "say C"; asking each branch "which letters have you
  said": continuation → "A, B", new branch → "A, C".

## Persistence (2026-11-24)

- serde + toml (no serialization lib existed before). `src/persist.rs`.
- Files in the platform data dir (macOS: `~/Library/Application
Support/overhead/`; override `$OVERHEAD_DATA_DIR`), never in the repo:
  `settings.toml` (saved on every change) and
  `boards/<repo-name>-<fnv64 of path>.toml` (FNV, not `DefaultHasher`, so the
  name is stable across Rust versions).
- Board saves are debounced (≤1/s, serialize on the main thread, write on a
  background thread, atomic temp+rename) and flushed on quit. `--demo` is
  never saved.
- Each branch stores its ACP session id (`agent_session`). On launch the
  backend gets `Attach` per branch; the first prompt resumes it via
  `session/resume` and re-applies our permission mode. Forks can start from a
  dormant (not yet resumed) parent.
- On load: running/blocked branches become "waiting" (agent processes died
  with the app); pending permission requests are dropped (not persisted).
  Worktrees are re-matched by path because `git worktree list` ids are
  positional. A board file that fails to parse is moved aside to
  `*.toml.bad-<unix time>`, never overwritten.
- Verified live: start session → quit → relaunch → board restored → reply
  resumed the same Claude session (it remembered the earlier turn).

## ACP backend in the app (2026-11-24)

- `src/acp.rs`: one adapter process, connection on its own thread
  (`futures::executor::block_on`), commands in / updates out over channels.
  Each canvas branch is its own ACP session; forks are `session/fork`.
- Every new or forked session gets our permission mode and model
  (`session/set_mode`, `model` config option) from Settings → Agents.
  Default is "Ask first" — never inherit the user's global `defaultMode`.
- Verified live against a throwaway repo: start, streamed text, tool calls
  (◌ → ✓/✗), approve (⌘Y) and reject (⌘⇧Y) permission requests (reject left
  the repo untouched), fork with prompt (context carried over), auto titles,
  Sonnet selection.
- The user's `rtk` hook rewrites shell commands, so permission titles show
  `rtk …` — that's the hook, not us.
- `usage_update.cost` is a running total per agent _process_: it grows each
  turn and restarts at zero when a session is resumed. Board accumulates the
  increases (and treats a drop as a restart) into a per-branch total.
- Layout reserves `BORDER_ALLOWANCE` per side and node borders scale with
  zoom; otherwise 2px selected/waiting borders clipped full-width lines.

## Claude ACP adapter — probe findings (2026-11-24)

From `cargo run -p overhead_app --example acp_probe -- <adapter>` against
`claude-agent-acp` v0.110.0 + `claude` 2.1.325, ACP protocol v1:

- Works end to end: `initialize`, `session/new` (cwd per session),
  `session/prompt`, streamed `agent_message_chunk` (with `message_id`),
  `tool_call` / `tool_call_update` with ids and status lifecycle,
  `usage_update` (context used/size, **cost in USD**, rate-limit info),
  `session_info_update` (auto titles), `available_commands_update`.
- `session/fork` of a whole session works; the fork keeps full history.
- **Fork cursors (fork mid-conversation) are only announced on the adapter's
  protocol v2 path**; v1 never sends `cursor_update`. v2 is "Preview" in the
  Rust crate (`unstable_protocol_v2`). A v1 alternative is the adapter's
  JetBrains-specific `_meta.jetbrains.air.fork.messageId` fork point — vendor
  specific, avoid unless needed.
- **Permission mode comes from the user's Claude settings.** With
  `defaultMode: "auto"` in `~/.claude/settings.json` no permission request was
  sent and the agent ran `printf 'hi' > hello.txt` directly. The app must set
  the mode explicitly per session (`session/set_mode`: `default` = Manual,
  `acceptEdits`, `plan`, `auto`, …) rather than inherit it.
- Model is a session config option (`model`: default/opus/sonnet/fable).
- Base context was ~20k tokens (user plugins/skills/CLAUDE.md load), so even
  trivial turns on Opus cost ~$0.02–0.20. The 3-turn probe cost ~$0.31. Use
  `sonnet` for probes.
- Set `CLAUDE_CODE_EXECUTABLE` to use the installed `claude` instead of the
  copy bundled with the adapter.

## Linux CI and the xattr patch (2026-11-24)

- PR validation installs gpui's Linux system libraries (Wayland, xcb,
  xkbcommon, fontconfig/freetype, Vulkan headers) and runs fmt, clippy
  `-D warnings` and tests for default and `--all-features`.
- `Cargo.lock` is now committed (this repo ships an app); CI builds exactly
  what we build.
- `patches/xattr-0.2.3` + `[patch.crates-io]`: gpui → gpui_http_client →
  zed-async-tar pins xattr 0.2.x, which uses `libc::ENOATTR`, removed on
  Linux in current libc (≥0.2.190 is forced by mio/nix in the same tree).
  The patch maps it to `ENODATA` on Linux/Android. Delete the patch when
  gpui updates.
- Check Linux-only compile issues locally without a Linux box:
  `rustup target add x86_64-unknown-linux-gnu` then
  `cargo check -p <crate> --target x86_64-unknown-linux-gnu` (works for
  crates without system-library build scripts).

## Decisions

- **Agents via ACP, no Node.** The app is an ACP client; agents are
  configurable commands. Claude: prebuilt standalone adapter now, own Rust
  adapter later (see follow-ups). Codex has `codex-acp` if wanted.
- **Exact text wrapping.** Canvas text is wrapped by gpui's `LineWrapper` at
  world size and drawn as pre-broken lines. The UI font must not use optical
  sizing (SF Pro does and overflowed when zoomed out), hence Helvetica Neue.
- **Command pattern.** Every operation is a gpui action with one handler;
  menus, keybindings, the ⌘K palette, settings overlay and composer only
  dispatch. Settings are defined once in `settings::definitions()`.
- **Performance.** gpui redraws the whole window on any notify, so the canvas
  is a cached view and only re-runs layout when the board/settings change. The
  "needs input" ring pulses for 5s then rests (an always-on pulse cost ~15%
  CPU in release).
- **Metal shaders compiled at runtime** (`runtime-shaders` feature, default)
  because the Xcode Metal Toolchain isn't installed here.

## No tint on the selected session's title row (2026-11-26)

- Selecting a branch also filled its session's whole title row with a 6%
  selection-coloured box (from the Long Exposure redesign, to tie the
  selection to its session). The user didn't like it. Removed: the
  selected branch's outline and the bottom bar's "session › branch"
  breadcrumb already say where the selection is.

## Sparks that run the whole line (2026-11-26)

- The spark down a connection restarted on every chunk of output, so on
  a streaming branch it never got past the top third of the line. It
  flickered there as a three-ring bullseye at 30 fps. The user said it
  "looks like shit".
- Now:
  - A spark in flight keeps going. The next one leaves 0.35 s after it
    lands, so a streaming branch sends a steady trickle down the line.
  - The last-change time ("just now") is tracked separately
    (`OutputMark`).
  - Each spark eases in and out over 0.9 s and fades in and out at the
    ends.
  - It's drawn as a small head with a soft shadow glow and a tapered
    tail sampled along its path.
  - It follows the straight connectors drawn when zoomed out (#80).
  - Sparks redraw at 60 fps when 12 or fewer are in flight, and stay at
    30 beyond that (the stress-test CPU reason).
- Not re-measured on the stress board: with many sparks the 30 fps path
  is the same as before, but each spark now paints 15 quads plus a
  shadow instead of 3 quads.

## First branch named for its worktree (2026-11-26)

- A session's first branch was labelled "main line". It now shows its
  worktree's branch after the Git logo (orange): "[git] auth/tokens".
  This is set in `layout_session_fresh` (`NodeFrame::worktree`).
- A session with no worktree keeps "main line".
- The user asked for the real logo, as vector art, not a text glyph.
  It's `crates/overhead_app/assets/icons/git.svg` (Git logo by Jason
  Long, CC BY 3.0), served by `assets::Assets`, the app's first
  `AssetSource`. gpui's `svg()` draws it in one colour, Git orange.
- Truncation: on cards, the existing "…". Zoomed out, the name is
  shortened by estimate (`shorten`), because gpui only adds "…" to text
  of a fixed width and the logo-plus-name row is centred.

## Landed (2026-11-26)

- #73–#84 merged to main, squashed one by one. The combined tree was
  verified first: tests on both feature sets, clippy, perf smoke, and a
  launch. CI on main then failed only on rustfmt (the `with_assets` line
  in main.rs); fixed in a follow-up.
- CI on main then failed perf smoke: startup load took 498 ms on the Linux
  runner against a 400 ms limit (97 ms on a Mac; #80's CI never finished, so
  the limit was only ever checked locally). Limits raised to sit well above
  CI's numbers: startup 1,500 ms, full layout 400 ms, relayout avg 30 / worst
  60 ms. They still catch the regressions they were written for (loading on
  one thread was ~5x slower).

## Outside-eye review (2026-11-26)

Demo walk-through written up the way an r/dev commenter would see it. Every
point gets its own PR (fix, or a setting where it's a matter of taste):
1. Grouped by worktree, a branch's name shows three times (worktree header,
   then the git-logo label on each session's first card).
2. The git logo is red-orange next to red "failed" text; reads as an error.
3. Zoom-to-fit leaves the last swarm under the composer, with big empty gaps
   between swarms.
4. ⌘J lands at 90% with the swarm header clipped off the left.
5. ⌘K with a branch selected opens on "Open settings / Zoom in", not on the
   branch's own actions (reply, allow, fork).
6. Code in narrow cards wraps mid-expression (`).await?;` on its own line).
7. "demo" and "Group: swarm › worktree" in the status bar don't explain
   themselves.
8. The README leads with "infinite canvas"; loops (Best-of-N in worktrees,
   judge picks) are what tmux can't do and should lead.
9. "macOS only": say what Linux support actually is.
10. The starfield background is a lot for some; offer a plain one.
## Worktree named once (review point 1, 2026-11-26)

Grouped by worktree, the group header already says "auth/tokens"; the first
card no longer repeats it with the Git logo (it shows only its status). Other
groupings still name the first branch for its worktree, and so does zoomed
out when the worktree's header band is too short to show its name.
## Git logo in a neutral colour (review point 2, 2026-11-26)

The logo is tinted the muted text colour, not Git's orange: on a canvas
where colour means state, orange-red beside a red "failed" read as an error.
## Fit keeps fitting (review point 3, 2026-11-26)

The launch fit framed the board before it finished growing (demo: 1,555
world px tall at the first frame, 1,789 a moment later), so the last swarm
sat under the composer. The canvas now remembers the camera target a fit set
and the bounds it framed; while nothing has moved the camera, a board that
grows or a resized window fits again. The empty bands between swarms at
zoom-to-fit are the full cards' room (kept so zooming in doesn't reshuffle
the board); not changed.
## Jumps land readable (review point 4, 2026-11-26)

⌘J (and every focus jump) lands at 100% or closer, not 90%. Group headers
and session titles that run off the left edge stick to it, like sticky
section headers ("auth-rewrite", not "uth-rewrite"), stopping short of their
own right edge.
## ⌘K leads with the selected branch (review point 5, 2026-11-26)

With a branch selected, ⌘K opens on its actions (an "Answer …" page first
when it's waiting, then reply, fork, explore, interrupt, choose), then the
usual list. Their detail is the branch's own name, not the session › branch
path repeated on every row. Palette details are left-aligned: gpui cut
right-aligned text mid-letter at the left instead of ending it with "…".
## Code wraps between tokens (review point 6, 2026-11-26)

Monospace text (tool output, diffs, code blocks) no longer goes through
gpui's prose wrapper, which cut `self.refresh.shared().await?;` before its
`)`. `text::wrap_code` breaks at a space, else before a `.` or after `,`/`(`,
mid-token only as a last resort, and indents continuation lines (past a diff
marker, plus two). Markdown finds a wrapped code line without that indent
and puts it back as a leading run.
## Status bar says what it means (review point 7, 2026-11-26)

"demo" is now "Demo · not saved", with a tooltip (scripted, no real agents,
open a repository to work for real); a real agent reads "Agent: <name>"
(tooltip: Settings → Agents). "Group: …" became "Grouped by …", a pill that
cycles the grouping like ⌘K → Next grouping.
## README leads with loops (review point 8, 2026-11-26)

The README opens on what tmux can't do: loops (Best-of-N in worktrees with a
judge, Implement ↔ Review, Ralph) and ⌘J's queue of agents waiting on you;
the canvas is last in the feature list. Seen while capturing it: the plan
inspector's subtitle repeated the template ("Repeat until done · Repeat until
done · not started"); fixed, it shows `loop_status` alone (which leads with
the template).
## Platforms, stated (review point 9, 2026-11-26)

README has a Platforms table instead of "macOS only so far": macOS is daily
use; Linux builds, lints and passes every test (perf smoke too) in CI on
Ubuntu but hasn't been run on a Linux desktop, has silent notifications and
no installer; Windows isn't built. Lists the apt packages CI installs.
## Plain background, as a setting (review point 10, 2026-11-26)

New Canvas setting "Swarm glow" (`swarm_glow`, default on): the coloured
glow behind each swarm. With it and "Background stars" off, the canvas is a
plain dark background. Both descriptions say so, so either one found in ⌘K
leads to the other.

## Perf smoke fairness check, relative (2026-11-26)

CI on main (#87–#97) failed `perf_smoke_relayout_while_streaming`: "a
streaming session starved: 34 frames" against a fixed ≤ 30. Nothing
regressed (10 frames before and after locally); the whole runner was slow
that run (full layout 164 ms vs 96, startup 858 vs 498). The relayout budget
is wall-clock, so frames-behind scales with machine speed. Now: stream 80
frames (was 40) and require stalest ≤ catch-up frames + 8, both measured in
the same run.

Then, per the user: CI perf numbers aren't to be taken seriously (shared
runners are unstable). CI runs perf smoke with `OVERHEAD_PERF_SLACK=10`
(every limit ×10, fairness margin too) and `continue-on-error: true`, as
"Perf smoke (release, informational)": it prints the numbers and only a
catastrophe shows, never failing the build. Judge performance on a quiet Mac
at slack 1.
## Compact when zoomed out (2026-11-26)

The bands between swarms at zoom-to-fit were full cards' room (branches up
to 420 world px) that a star doesn't use. New setting "Compact when zoomed
out" (`compact_far`, default on): once the camera is headed below LOD_ZOOM,
layout caps each branch and terminal grid at `COMPACT_HEIGHT` (200), so the
board packs tighter (demo: 1,789 → 1,378 tall).
- The mode follows the camera's target zoom and flips where a zoom is set
  (scroll-zoom, ⌘=/⌘-, ⌘1, focus jumps) plus a per-frame fallback. Each mode
  keeps its own `SessionCache`, swapped on a flip.
- A flip doesn't move the camera: the new layout is offset (`scene_offset`,
  applied to every layout) so the branch under the pointer (scroll-zoom),
  the focused session (jumps) or the one nearest the view's centre stays
  where it is; the rest animates around it.
- Zoom-to-fit fits the full layout; if that lands below LOD_ZOOM it fits the
  compact one instead, capped at 0.98 × LOD_ZOOM, so fit and layout agree
  and can't oscillate. Tried first: centring stars in the full cards' room;
  trees went uneven and the gaps barely shrank.

## Landed #98–#100 (2026-11-27)

- Merged in order #100 (CI perf informational), #98 (plan subtitle), #99
  (compact far layout). Main verified locally: fmt, clippy both feature sets,
  222 / 223 tests (default / acp-v2). CI dispatched on main (run 46035916101);
  its perf step can no longer fail the build.
## Flashier README (2026-11-27)

- README now opens with a centred hero (tagline "Mission control for coding
  agents.", badges, a 71% canvas shot) and a "See it" grid: zoom GIF, ⌘J GIF,
  planning mode, ⌘K palette. Media lives in `docs/media/` (~8 MB, GIFs at
  960 px / 15 fps). Reference sections below are unchanged.
- Captured from `--demo` with a scratch `HOME`/`ZDOTDIR` so the demo
  terminals show a neutral prompt, never the real user/host/branch. Clips are
  recorded per window with ScreenCaptureKit (no other windows, no cursor).
  Re-shoot after visible UI changes.

## README: no Node talk (2026-11-27)

- Removed the "no Node" badge, tagline and Quick start line: the user's
  dislike of Node was guidance for choosing the ACP adapter, not a selling
  point. Don't put it in user-facing copy.
- Also dropped the "No Node" rules from the agent skills (architecture,
  writing-code, acp-agents, workflow); acp-agents still says which adapter
  binary we fetch and why.

## Skills review (2026-11-27)

- **New skill `overhead-loops`:** the loop model, templates, steps, guards,
  judges (agent / `submit_verdict` / Jev), how the pure engine is driven,
  planning mode's field tables, and the test fixtures. Loops had no guide.
- **architecture:** module map covers every module (board tools, bridge,
  meta, jev, notify, markdown, find, fps, perf…); data flow for loop
  effects, board-tool calls and the metadata model; a "Canvas zoom bands"
  section (LOD 0.45 / FAR 0.22, compact layout, budgeted relayout).
- **acp-agents:** permission default is Auto (it said "Ask first"); board
  tools, the outside-agent bridge, and the metadata model.
- **writing-code:** board-tool and loop recipes; compact layout and
  `wrap_code` rules; `.truncate()` and `svg()` gotchas.
- **testing:** `layout` is test-only (the app uses `layout_budgeted`),
  stress boards, perf smoke and why CI's perf numbers don't count, more
  test areas.
- **run-and-verify:** every `OVERHEAD_*` env var; a "Screenshots and
  recordings" recipe (window-id capture, the new
  `scripts/media/winrec.swift` ScreenCaptureKit recorder, a neutral shell
  prompt so no personal details leak, GIF conversion).
- **workflow:** git and merge rules as practised: merge on the user's word,
  verify locally then dispatch CI on main, REST for PRs, screenshots on
  `pr-screenshots`, no force-push.
- README: permission default corrected to Auto; skills table lists
  `overhead-loops`. `loops.rs`'s module doc no longer says "phase 1, Ralph
  only".

## Proposed: fully custom loop shapes (2026-11-27, plan; not started)

Plan page: https://claude.ai/artifact/RBcAMCKpTgbv3nMZKiH3Fp (private).

- Limits today (`loops.rs`): one current step (`LoopRun.step`); only
  pass/fail edges; an iteration ends on any edge to an earlier *list index*
  (`follow`), so step order is semantic and inner retries can't have their
  own cap; one shared result slot (`candidates`/`head`/`feedback`, prompts
  see only `{{goal}} {{iteration}} {{previous}}`); three step kinds, plan-wide
  model/mode; `AddStep { after }` + one-row diagram; `configure_loop` knows
  only the three templates.
- Target: `LoopGraph` of nodes with named outcomes, edges `{ from, outcome,
  to, max, then }`, rounds = entering the entry node, per-node results usable
  as `{{slug.reply}}`, tokens for parallel Split/Join, Human and Merge nodes,
  per-node overrides; templates become saved graphs.
- Phases: 0 graph core (same behavior, migration, layered diagram) ·
  1 named outcomes + capped retries · 2 step results in prompts · 3 Human /
  Merge nodes, per-step settings · 4 parallel branches · 5 save/share
  templates, `configure_loop` takes a graph · 6 drag-to-connect editor +
  dry run.
- Open decisions (recommendations in the plan): parallel branches in scope
  (yes, phase 4); iteration = entering the entry node; authoring = inspector,
  then TOML, then drag editor, no DSL; saved loops in data dir with an
  opt-in repo `.overhead/loops/`; templates become read-only saved graphs.
## Custom loops, phase 0: graph core (2026-11-27)

- Decisions taken as recommended (see "Proposed: fully custom loop shapes"):
  parallel branches in scope as phase 4; a round = entering the entry step;
  inspector → TOML → drag editor, no DSL; saved loops in the data dir with
  an opt-in repo folder; templates become read-only saved graphs.
- Steps now have `exits: Vec<Exit { outcome, to }>` (`Outcome::Pass/Fail`)
  instead of `on_pass`/`on_fail`; old saves migrate in `normalize`.
  `StepChange::OnPass/OnFail` → `StepChange::Exit(outcome, next)`.
- **Rounds come from the entry** (first step), not list order: `follow` ends
  a round only on Finish or an exit back to the entry. Templates behave the
  same (they only loop back to their first step); a custom Check → Fix →
  Check retry now stays in one round.
- Run cursor moved into `LoopRun.tokens: Vec<Token>` (step, active,
  candidates, checks, awaiting_approval, verdict); one token until parallel
  branches. Accessors (`run.step()`, `run.active()`…); old saves migrate in
  `settle_after_load` (serde `flatten` legacy field, never re-serialized).
- `problems()` checks the whole graph (unwired outcomes, missing steps, a
  judge that's the entry or has no agent upstream, pass path to Done).
- **In-round cycles are bounded** (from a subagent review): a cycle that
  never returns to the entry (Check ↔ Fix) used to slip past the round
  guards. Now entering a step within a round checks the budget (and
  `spent()` counts this round's finished sessions) and caps each step at
  `max_iterations` entries per round (`run.visits`, cleared per round), so
  custom plans saved before this keep a bound like their old rounds had.
  Graph walks follow only outcomes a step can have (`Step::takeable`), not a
  non-deciding agent's leftover fail exit. Dropped the "never reached" and
  "can repeat without a new round" problems (the first would block plans
  that ran before; the second is moot with the cap). Over-the-top loop-backs
  only when both ends are in the top row.
- Diagram: columns by depth, stacked rows; loop-backs found by DFS, routed
  under the rows or over the top when a step sits under an end; edge labels
  at the edge's midpoint; unlabeled loop-backs draw no pill.
- Demo: perf-sweep has a custom branching loop (Measure → Check → Review,
  or Optimize → Check).
- Verified: 234 / 235 tests (new: legacy plan/run migration incl. every
  field, in-round retry, visit cap, in-round budget, leftover fail exits,
  graph problems, DFS loop-backs, plan columns/rows, no-overlap layout, demo
  plan valid), perf smoke, planning mode screenshots of both demo swarms
  (the default plan draws as before).

## Custom loops, phase 1: named outcomes and capped retries (2026-11-27)

- Landed #106 (plan) and #107 (phase 0); main verified (234 / 235).
- `Outcome::Named(String)` (serde as a plain string, so old saves load
  unchanged). Judges get `options`; the judge prompt is appended a line
  naming them (works with edited prompts), `submit_verdict`'s verdict enum
  includes them, `VERDICT: <name>` text works too. Unknown names = fail.
  Jev judges can't give them (a plan problem says so).
- `Exit { max, then }`: **counted per round**, not per run as the plan page
  said: an inner retry ("fix up to 3×") should get fresh tries each round,
  and rounds already have `max_iterations`. So a cap on an exit back to the
  entry is meaningless and reported as a problem. Uncapped `then` = stop
  (error "“X” still fails after N retries"; Completed if it was a pass).
- Inspector: "Other outcomes" (text) and "Where it goes": a row per outcome
  with Go to / Up to / Then / Insert (+ Agent/Judge/Check on that path,
  `LoopChange::InsertStep`).
- Diagram: one edge per destination (shared outcomes joined with " / "),
  "≤3" on capped edges, "…, then stop" instead of an edge to Done, a
  separate "X again" edge for an explicit fallback.
- Demo perf-sweep: Check fails → Optimize ≤3, then stop; Review is
  three-way: approved / changes requested (→ Measure) / "flaky numbers"
  (→ Check ≤1, then → Measure). The mock judge gives its first named
  outcome in round 1, so the demo run is: flaky → recheck → flaky again →
  round 2 → approved (test `mock_backend_completes_the_demo_custom_loop`).
- Check steps name exit codes too (`codes`: "2 = flaky, 3 = needs
  setup"; 0 and pass/fail names are refused; codes may share a name).
  `run_check` now returns the exit code (`None` when killed, timed out or
  not run, which stays a plain fail). Inspector field "Exit codes with
  outcomes"; the diagram's check card lists them.
- Human / Merge steps are phase 3.
- Verified: 246 / 247 tests, clippy both feature sets, perf smoke 6/6,
  release demo planning mode (diagram + Review inspector) captured with
  the neutral prompt.
- **Live run on Ollama** (gemma4, AcceptEdits, scratch repo + data dir,
  board seeded with a custom plan): Write → Check exited 2 ("too short")
  → Extend (≤3) → Check passed → Review answered `VERDICT: needs a title`
  → Title → Review `VERDICT: pass` → Completed in round 1, ~20 min. Every
  new path took the expected exit. The reviewer's `head` became `rtk read`
  (the user's hook), which AcceptEdits asks about: approved twice by hand.
  gemma answered with VERDICT lines, not the `submit_verdict` tool, so the
  tool's named outcomes are covered by tests only. Seeding a plan by
  hand-writing the board TOML works; a "load plan from TOML" (phase 5)
  would make this easier.
- **Why the judge skipped `submit_verdict`:** its transcript shows the tool
  was offered but deferred behind Claude Code's ToolSearch (name only, next
  to 14 board tools). Fix: the tool lists `_meta: {"anthropic/alwaysLoad":
  true}` (a per-tool opt-out found in Claude Code 2.1.325), and the default
  judge prompt says to call it, with VERDICT lines only as the fallback.
  A stub MCP server on Ollama, same judge prompt, 3 runs each: deferred →
  1 valid call of 3 (the others reused another tool's arguments); always
  loaded → 3 of 3. Not enforced: agents without MCP over ACP still need
  the lines, and they parse fine. Possible follow-up: judges don't need
  the board tools at all.

## Custom loops, phase 2: step results in prompts (2026-11-27)

- Each step's latest result is kept on the run (`LoopRun.results`:
  outcome, reply, feedback, output, branch), recorded in `follow`, so every
  path (agent, judge, Jev, check, "nothing passed the check") records one.
  Kept across rounds: a step that runs later in the round reads as last
  round's (empty in round 1); `{{previous}}` is unchanged.
- Prompts use `{{name.field}}`. Names come from titles (`step_name`:
  lowercase, `_` for anything else), derived rather than stored so there's
  nothing extra to edit; renaming a step rewrites references to it.
  (`slug()` already existed for branch names, so the new one is
  `step_name`.) Results are filled before `{{goal}}` & co., and the scan
  never re-reads inserted text.
- `problems()`: unknown step, unknown field, two steps with the same name,
  a step that never runs. Unknown references are left as written.
- Inspector: "Results it can use" lists each step's variables (only the
  fields its kind fills), "(last round's)" when it can't have run earlier in
  the same round. The composer's prompt hint lists step names too.
- The plan's "a judge chooses which steps count as evidence" is done with
  the same references in the judge's prompt; no separate control.
- Demo: Optimize's prompt reads `{{check.output}}` and `{{review.feedback}}`.
- Verified: 250 / 251 tests (spec → implement → review passes the spec to
  both later steps and the review's feedback back to Implement; a check's
  output reaches Fix; references, renames, problems, save/load), clippy
  both feature sets, release demo inspector captured.
- **Live run on Ollama** (gemma4:e4b-mxfp8 on the MLX runner, AcceptEdits,
  scratch repo + data dir, seeded Spec → Implement → Review, max 2
  iterations, ~3 min): Spec's reply was filled into Implement's and
  Review's prompts, Implement's reply into Review's, and the review's
  feedback ("add a final line Done.") into Implement's retry, empty on the
  first pass. Both reviews called `submit_verdict` (alwaysLoad working).
  gemma copied the period ("Done."), so the second review failed too and
  the run stopped with "hit max iterations": Implement's third entry hit
  the per-step-per-round guard (`max_iterations` = 2) before the fail
  exit's cap of 2 could send it to Done. Local runs also showed a nominal
  cost ($0.42 here) from Claude Code's list prices.
- Fixed both: `problems()` flags an exit cap ≥ `max_iterations` ("“Review”
  can run only 2 times a round under Max iterations, so its limit of 2
  when it fails is never reached: lower the limit or raise Max iterations
  to 3"; reaching `then` takes cap + 1 visits). With costs that are
  estimates (`backend::costs_are_estimates`, now also
  `AgentDefaults.costs_are_estimates` so the engine stays pure) the budget
  guard never stops a run and the swarm header leaves out "$x / $y", like
  the cards already did. Checked in the app on the finished scratch run.


## Custom loops, phase 3: Human and Merge steps, per-step settings (2026-11-27)

- **Human step** (`StepWork::Human { prompt, options }`, palette/inspector
  "+ Ask me"): the run stops and asks you on the latest work's card (the
  judge's winner, else the last worker), reusing the agents' question card
  (`QuestionForm`): "Approve" / "Send back" / each named option, with where
  it goes, plus optional feedback typed in the composer first. Because it's
  an ordinary `needs answer` card, ⌘J, the pulse, the dock badge and
  notifications work unchanged. Answers route to `loops::human_done` via
  `asked_by_loop` instead of the agent; Skip = send back, Cancel = stop.
  Feedback becomes `{{name.feedback}}` and `{{previous}}`. Question text
  takes `{{…}}` like prompts. Needs an agent step before it.
- **Merge step** (`StepWork::Merge`): merges the judge's winner (or the
  head's worktree branch) into the run's checkout with the existing
  `repo::merge_branch` (dirty checkout refused, conflicts aborted) through
  `LoopEffect::Merge` / `merge_done`. Nothing to merge passes; a failure
  fails (default exit: stop). Sets `run.merged`, so the finish-time
  auto-merge doesn't merge twice.
- **Per-step settings**: `Step.model` / `.mode` for agent and judge steps
  (inspector "Model", "Permissions"; "Loop setting" by default, also used
  by `reconfigure`), `Step.timeout` for checks (0 = none). Agent-step
  timeouts aren't in: the loop's time limit still covers them.
- Restart while asking or merging: `run.resume_step`, and Resume enters
  that step again (asks again) rather than redoing the round.
- Diagram: kinds "You" and "Merge"; a column gap now fits the labels
  crossing it ("merged / didn't merge: stop" covered Done), and a loop-back
  with a stacked step between its ends arcs over the top instead of
  through it.
- Demo: perf-sweep's approved review now goes Ship it? (Human) → Merge,
  and its Review step uses Opus.
- Verified: 259 / 260 tests (Human: ask, send back with feedback read by
  the next prompt, named option, Skip, Cancel, Stop, restart + Resume,
  needs work before it; Merge: winner merged, failure, stale report,
  nothing to merge; per-step model/mode/timeout incl. reconfigure and
  save), clippy both feature sets, release demo diagram + inspector.
- **Live run on Ollama** (gemma4:e4b-mxfp8, MLX; scratch repo): 2
  candidates in worktrees → judge (`submit_verdict`, winner 1) → Ship it?
  card on candidate 1 ("The review said: fine / Merge
  overhead/greet-1-1?") → clicked Approve → Merge made a real `--no-ff`
  merge commit on main → Completed, card cleared, worktrees cleaned. The
  candidates' `git commit` needed approval in Accept edits (approved with
  ⌘Y). The step's model override was set (opus) but every alias maps to
  the local model there, so that part is covered by tests only.
- Landed as #110. One `cargo fmt` reflow in `layout.rs` (the label-gap
  loop) was missed before pushing; fixed right after. Run `cargo fmt`
  after the last edit, not before it.

## Custom loops, phase 4: parallel branches (2026-11-27)

- **Tokens for real**: a run holds one token per line of work. Engine
  functions take a token id; check / merge / Jev reports carry it; each
  token has its own step, sessions, candidates, checks, question, and (in
  a branch) worktree `placement`, `branch` and `head`. Run-wide readers
  (`active()`, `checks()`, `asking()`, …) span all tokens.
- **Split / Join** (inspector "+ Parallel branches" inserts both, two
  branches straight to the Join): entering a Split makes a worktree per
  branch from where the work is and a token per branch. Branch agents are
  told to commit; their cards read "↺ 1.code". A branch reaching the Join
  waits; the Join's "Goes on when" is every branch passes (default), any
  passes, or the first to pass (the others are interrupted). On a pass it
  merges the counted branches, in order, into a fresh join worktree and
  the run goes on there (its branch becomes `head_branch`, so a Merge step
  merges it into the checkout). On a fail it takes its fail exit. A branch
  leaving for Done or the entry ends the round for every branch.
- **Plan checks** (`parallel_problems`): each Split's branches meet at one
  Join, run steps of their own, don't split / merge / fan out inside, and
  only branches lead into a Join.
- **Guards**: "Agents at once" (`max_agents`) queues a branch until
  there's room; time limit, budget and Stop reach every branch. A restart
  mid-branches retries the round.
- **Fuzz test**: 3000 random plans (with random Splits, exits, caps,
  outcomes, check / merge / human answers); every plan the checks accept
  must end within its guards without ever waiting on nothing. Runs ~300+
  valid plans, 50+ with branches, in well under a second.
- Diagram: the planning view marks the steps a run is on ("running ·
  Agent"); a failure that stops the run is a line on its card ("Fails:
  stops the run") instead of an edge to Done across every later step.
- Cleanup also removes a Join's worktree and keeps its branch as the
  result.
- Verified: 269 / 270 tests, clippy both feature sets.
- **Live run on Ollama** (gemma4:e4b-mxfp8, MLX): Split ‖ (Implement
  greet.py, Write tests) → Join → Check `python3 test_greet.py` → Merge.
  Both branches ran at once in their own worktrees ("2 branches
  running"), the Join merged both into greet-1-1-join, the check passed
  there, and Merge merged it into main (both files present). ~1 minute.
  Shell approvals for printf / git add / git commit / python3 were
  pre-allowed in the scratch HOME's Claude settings so nothing stalled.
  The join worktree was left behind by cleanup; fixed (see above).
- Not done: Best-of-N inside a branch, nested splits, Merge inside a
  branch (all flagged by the plan checks); branches don't survive a
  restart (the round retries).

## Custom loops, phase 4b: branches without the limits (2026-11-28)

- Asked to handle the cases phase 4 left out (same PR, #112):
  - **Best-of-N inside a branch**: candidates branch from the branch's
    worktree (`slug-1-1-code-1`, cards "↺ 1.code.1"); a judge's winner
    becomes the branch's work, so its Join merges the winner; with no
    judge the first candidate that didn't fail a check goes on.
  - **Splits inside a branch**: the branch is set aside (`Token.outer`)
    while its inner branches run; the inner Join merges them into a
    worktree from that branch and the branch goes on from there to the
    outer Join. A sibling that split again counts at the outer Join once
    its own branches joined.
  - **Merge inside a branch**: merges the branch into the checkout; two
    branches merging at once take turns.
  - **Restarts**: branches keep their worktrees; Resume restarts only the
    steps that were cut off (in their own worktrees); branches waiting at
    their Join stay put. Worktree ids saved by a run are remapped on load.
    Sessions a restart cut off no longer show "needs input".
- Plan checks now: a Join of its own per Split, branches don't share steps
  or lead back to their Split, only a Split's own branches lead into its
  Join. Steps added inside a branch get fail edges inside it.
- Worktree names that are taken get `-2`, `-3` (a retried fan-out used to
  collide with its old worktrees). Cleanup covers every worktree the run
  made (`run.made`); branches are deleted only when a judge picked a
  winner, as before.
- Diagram: a step takes the row of the topmost step leading into it, so a
  nested Join stays on its branch's row instead of sitting in the way of
  the main row's edges. Fan-out cards inside a branch say "Each from its
  branch's work".
- Fuzz test: 6000 random plans, now with nested splits, merges and judges
  in branches, two-agent steps, and random restarts (save, load, Resume)
  mid-run: ~890 valid plans, ~180 with branches, ~30 nested, ~90
  restarts; every run ends within its guards.
- Verified: 275 / 276 tests, clippy both feature sets, fmt. Live on Ollama
  (gemma4:e4b-mxfp8): Split ‖ (code: Implement ×2 → Pick judge; tests:
  Inner split ‖ (unit, docs) → Inner join) → Join → Check → Merge, with
  the app killed and relaunched mid-branches. Resume restarted the four
  cut-off steps (new candidate worktrees `code-1-2` / `code-2-2`; unit and
  docs in their old ones), the judge picked candidate 2, the inner Join
  merged unit + docs, the outer Join merged both, the check passed and
  Merge put greet.py, test_greet.py and GREET.md on main. ~3 minutes.
- **Landed** #112 (2026-11-28) as 1940e13; main verified (fmt, 275/276 tests, clippy both feature sets), CI dispatched.

## Jev judging with Kev on Ollama (2026-11-28)

- Ollama 0.35+ serves Jev's System One format at `/v1/systemone`; Kev
  (Apache-2.0 decision models, `ollama pull kev`, default `kev:latest` =
  9B nvfp4 on the MLX runner) answers our `noul` / `choice` questions in
  Jev's response shape. Local Ollama here is 0.40.17.
- New setting **Agents → Jev judge** (`jev_provider`, `JevProvider`):
  TypeSafe (Jev; key required), Ollama (Kev; `<OLLAMA_HOST>/v1/systemone`,
  no key), Custom (`jev_endpoint`; key sent if set). `jev_endpoint` /
  `jev_model` now default to empty = the provider's default; old settings
  files that saved TypeSafe's values count as unset for the others.
  `JevConfig::missing()` explains what's missing (key only for TypeSafe);
  Ollama errors hint `ollama pull <model>` / "needs Ollama 0.35". Jev
  status labels use the same provider.
- Live: Best-of-N (2 candidates, one writes "Hello", one "Goodbye") judged
  by Kev on Ollama with no key in the environment: winner candidate 1
  (confidence 0.97), p(achieved) 0.82, passed; the winner's branch holds
  the right greet.py. 276 / 277 tests, clippy both feature sets.
- Not done: thresholds per model (pass_at stays 0.5), and evidence size vs
  Kev's context (MAX_STATE_CHARS 100k untested against Kev with big diffs).

## Custom loops, phase 5: saved loops and agent-built graphs (2026-11-28)

- Landed #113 (Kev on Ollama); main verified.
- `loop_library.rs`: saved loops as TOML in `<data>/loops/` (yours) and the
  repo's `.overhead/loops/` (shared), listed beside the built-ins. Check
  approvals never travel with a loop. A bare plan TOML loads too.
- ⌘K: "New swarm from a saved loop…", and per swarm "Save loop as…",
  "Save loop to this repo…", "Use a saved loop…" (idle loops only), "Copy
  loop as TOML", "Paste loop from clipboard". `LoopChange::Plan` replaces a
  plan, keeping the swarm's approvals.
- Agents: `list_loop_templates` (lists loops; `name` / `swarm` → its graph
  as JSON) and `configure_loop` `template` (any loop) / `steps` (a whole
  graph in a small JSON format: string ids, kind, exits to ids or "done",
  `{to, max, then}`). The reply lists problems that would stop it
  starting. `approve_check` takes a `command`, since custom graphs have
  check steps of their own (it used to approve only the old `check`
  field); approving one no longer runs a different command the loop
  happens to wait on. The board summary shows custom loops' steps.
- Diagram: a long edge along a row keeps that row clear (a step in its way
  moves down), and steps that only loop back sit lowest in their column,
  so their loop-back crosses nothing. Found on the agent-built graph.
- Done-when, live (release build, scratch data dir shared by two repos):
  saved the nested loop on board A ("Nested ship" → data/loops), started a
  swarm from it on board B (all 10 steps, goal asked). An agent on Ollama
  (gemma4:e4b-mxfp8) with board tools built the plan doc's example graph
  on board B from a JSON file: create_swarm → configure_loop steps →
  list_loop_templates; the plan has the split, join, capped check→fix
  retry falling back to the Human step, the review's named outcome, and
  Merge; no problems.
- 282 / 283 tests, clippy both feature sets.
- Then (same PR), the three gaps:
  - `save_loop` board tool: agents save a swarm's loop to yours or the
    repo's (name, description). A new loop in yours saves directly; the
    repo, or replacing a saved loop, asks first (`BoardAction::SaveLoop`).
    Live: gemma asked, ⌘Y approved, `.overhead/loops/agent-saved.toml`
    written and listed by `list_loop_templates` as a repo loop.
  - File dialogs: "Export loop to a file…" (`prompt_for_new_path`, starts
    in the repo, named after the swarm) and "Import loop from a file…"
    (`prompt_for_paths`; idle loops only), in ⌘K and the inspector. Live:
    exported shipper.toml, imported nested-ship.toml into another swarm.
  - Inspector, under Template: "Your saved loops (replace these steps)"
    (yours and the repo's, idle loops only) and "This loop: Save as… /
    Save to repo… / Import file… / Export file…". The list is cached on the
    workspace (`saved_loops`), re-read when planning opens and after a save.

## Custom loops, phase 6: editing on the diagram, undo, dry runs (2026-11-28)

- Landed #114 (saved loops); main verified.
- Ports: every plan step card has a row of outcome ports ("pass → Review",
  "fail → nowhere" in red). Drag a port onto a step (or Done) to wire it
  (gpui `on_drag` / `on_drop` with `canvas::PortDrag`; a press on a plan
  card doesn't pan). × on a port unwires it (`StepChange::Unwire`).
- The selected card gets × (delete) in its header and an "Add after:
  Agent · Judge · Check · Ask me · Merge · Parallel branches" toolbar under
  it; Delete / Backspace removes the selected step (`DeletePlanStep`).
- Badges: "1 problem" on cards whose problems name them
  (`LoopPlan::step_problems`: the step quoted first in the message).
- Undo: plan edits (every `UpdateLoop` / saved-loop swap / paste / import,
  not goals or approvals) go on a per-swarm stack (`plan_history`, 100
  deep); ⌘Z in planning mode undoes, ⇧⌘Z redoes (outside planning ⌘Z still
  restores a deleted session). Not while the loop runs.
- Dry run (`dry_run.rs`): "▶ Dry run" in the inspector runs the real
  engine on a private one-swarm board (fake worktrees, judges by hand, all
  checks pre-approved, time frozen). The inspector lists where each line
  of work waits with a button per outcome (agent: finishes / says it's
  done / not done; judge: pass / fail / named; check: passes / fails /
  named codes; you: approve / send back / options; merge: merged /
  conflict); Joins, branches, caps and guards behave as for real. The
  diagram highlights its steps ("dry run · Agent", running-colored border).
  A plan edit restarts it; leaving planning ends it.
- Verified live (release build): dragged Review's fail port to Done (plan
  became Custom), ⌘Z restored it; × unwired Implement's pass (red port,
  badges on Implement and Review), dragged it back; Delete removed a step,
  ⌘Z restored it; dry run stepped Implement → Review; "Parallel branches"
  from the card toolbar added Split + Join. 285 / 286 tests (dry-run tests
  drive branches, a capped retry into a Human step, named outcomes; a test
  for ports / badges), clippy both feature sets.
- Rough edges: while a step is unreachable (mid-edit) the diagram can
  route edges across cards; the dry run can't simulate a Jev judge's
  probabilities (it asks pass / fail).


### Phase 6 rough edges, addressed (2026-11-28)

- Cut-off steps (mid-edit) in the diagram: `plan_positions` now keeps
  every forward edge pointing right (cut-off steps nothing leads into
  start at column 2, chains relax from there, then each moves right to just
  before the step it leads into), and places them in rows under the
  reached plan. `LoopPlan::back_edges` counts any exit into the entry as a
  loop-back (it starts a new round): without that, unwiring the entry's
  pass turned every loop-back into a forward edge and threw the entry to
  the far right. Tests: a hand graph, and every built-in plus the
  parallel example with each port unwired in turn (edges point right, no
  shared cells, entry alone at column 1, row 0); both fail on the old code.
  Live: unwiring Implement's pass in the parallel plan keeps Implement
  first, with Split / Join / Review under it.
- Jev dry runs: the copy keeps `judge_with = Jev`; a line of work at a Jev
  judge (`loops::jev_waiting`) offers "Jev: achieved (p ≥ T)" / "Jev: not
  yet (p < T)" with the plan's threshold, and the pick goes through
  `jev_done` with a verdict just either side of it (feedback states the p).
  No request is sent. Not offered: "Jev unreachable" (stops the run).
- 288 / 289 tests; clippy clean on both feature sets.

### Plan edges never touch a card (2026-11-28)

- The arc-grazes-a-corner leftover was not acceptable: layout now decides
  each plan edge's shape (`layout::plan_edge_shape`, `EdgeShape::{Curve,
  Route}`, `PlanFrame.grid: PlanGrid`). The usual curve stays unless it (or
  a forward label) comes within `PLAN_EDGE_CLEARANCE` (10) of a card it
  doesn't join; then `PlanEdge.routed` and it runs through the gaps
  between columns and corridors between rows (cards only sit in cells, so
  those are always clear), drawn with rounded corners. Routed loop-backs
  drop straight to a lane under the rows when nothing's below, else leave
  / enter through the card's left side via the gap. A routed forward
  edge's label sits on its corridor run.
- The canvas draws the same shapes from the animated rects (the grid is
  the final one; mid-slide it's approximate, at rest it's exactly what's
  tested).
- Test `plan_edges_and_labels_never_touch_a_card`: every sample plan (the
  built-ins, the parallel example, the Implement → Split → Join → Review
  plan from the live check), intact and with each port unwired, laid out
  in full: no edge within 4 of a card it doesn't join, no forward label on
  a card. Without routing it fails (e.g. the example with Decide unwired:
  Fix → Check ran through Decide).
- Live: Implement's pass unwired → Review → Implement routes along the lane;
  rewired, the plan draws exactly as before. 289 / 290 tests, clippy clean.
- 2026-11-28: landed #115 (loops phase 6 + rough-edge fixes) as 17f8f77; main verified (fmt, 289/290 tests, clippy both), validation dispatched.

## Review fixes from the r/dev-style review (2026-11-28)

### 1. Zoomed-out view (fix/lod-overview)

- Captions: `strip_links` reads a link still streaming in ("See [RFC
  6749](https://data…") as its text (was raw markdown, wrapped mid-URL).
- Lines to child stars leave from under the parent's caption, or from its
  side when the children sit too close below (`star_caption_box`,
  `star_line_start`); they used to run through "done" and the preview.
- Session titles centre over the card (over the stars, which are laid out
  down the middle), cut by `shorten` with a little overflow room; a
  terminal's "bench" no longer floats ~200px from its star.
- Lineage (helper) arcs run straight star to star when zoomed out: the
  upward bow cut through the now-centred titles and chips.
- Checked by screenshot at 44% (demo). No unit test for the canvas parts
  (they need a window); the caption fix has one.

### 2. ⌘J lands on the card (fix/jump-shows-card)

- A jump from the zoomed-out view framed the branch's rect before the
  switch to full cards had finished (off-screen sessions catch up over
  later frames and re-pack the board), so the camera settled between
  cards with the target's header off screen. `Canvas.focus_hold` follows
  a moved target for up to `FOCUS_HOLD` (1.5s) while the camera is still
  headed where the jump sent it; any other camera move drops it.
- Checked by screenshot: ⌘J from 44% lands Proposal C whole, ⌘J again
  lands Profile cold start.

### 3. One word for "needs you" (fix/needs-input-wording)

- `Status::Waiting.label()` is "needs input" (was "waiting"), matching the
  canvas and top bar; `ReasoningNode::status_label` says "in background"
  while tasks it started still run (the canvas's "⧗ N in background").
  Palette: "N need input"; loop status: "needs input", "check needs
  approval". Saved boards store the enum name, not the label.

### 4. Which repo is this? (fix/show-repo-name)

- The top bar shows the repository's folder name (full path on hover)
  instead of "overhead", and the window title is "<repo> — overhead" (the
  Window menu, ⌘`, Mission Control). The demo still says "overhead".

### 5. "No swarm" read like an error (fix/no-swarm-label)

- Sessions outside any swarm group under "Unsorted" (`grouping::UNSORTED`;
  top bar's per-swarm count "unsorted"). A placement outside a swarm is
  just its worktree ("New agent in main"); the move-to-swarm palette list
  offers "None". Agent-facing board-tool text keeps "no swarm".

### 6. Planning clutter (fix/planning-clutter)

- Limits on rounds show once, on the Goal card ("Rounds: ≤ 5 · $5 · 60 min
  · stops if stuck ×2"); each edge back to the entry says "… ↺ new round"
  (it used to repeat the whole limits string).
- Template row: plain names; the field description says "Picking one
  replaces the steps you have." (was "(replaces your steps)" on each).
- An empty swarm's hint no longer repeats ▶ Start beside the rail's own
  ("No sessions yet. ▶ Start runs the loop's first round here."); "Set
  goal…" stays as a button when there's no goal.
- The planning inspector's header has ▶ Start (when the loop can start):
  the rail's button is ~6px tall while the canvas is zoomed out to fit the
  plan, and flooring its size would push it into the plan cards.
- Follow-up (found by the strict critique): with ▶ Start added, the
  inspector header overflowed its 360px ("Done" hit the window edge). The
  title row now holds the title (truncating) and Done; ▶ Start / ▶ Dry run
  sit on a row of their own.

### 7. The palette opens on what needs you (fix/palette-urgent-first)

- `palette_items` moves "Next branch needing input" and "Needs input…" to
  the top, after the selected branch's own actions (which already came
  first). The edit only adds lines around the block so it merges cleanly
  with #118's wording change to the same block.
## Strict critique, round 2 (2026-11-28)

Critique (native, design review only) scored 25/40; the user chose: wording
first, both planning behaviour changes, all five issues plus minors, and
"no rough edges or half-done subparts". One PR each.

### A. Plain wording (fix/plain-wording, stacked on #121)

- Done card "The agent says it's done" (the marker lives in its own "Done
  marker" field); the step's choice "When it says it's done". "Ralph"
  gone from what users see. Agent setting: one line plus a "More ▸"
  disclosure (lookup order, ACP); the overlay's `More` / `more_block` /
  `SettingDef.details` are generic for the settings pass that follows.
  Agent path shown with `~` (`repo::tilde`; `display_path` also shortens).
- Prompts show variables by name (`loops::prompt_display`: $goal $round
  $limit $feedback $marker $candidates $winner; `$` because gpui's line
  wrapper treats it as a word character, so a name never breaks across
  lines, while brackets like ‹› and even non-breaking spaces break) in the inspector
  previews; editing still shows `{{…}}` ("placeholders:" in the hint).
- Limits: `Guards::lines` ("Up to 5 rounds · $5 · 60 min", "Stops on 2
  identical replies") on the Goal card; "round" replaces "iteration" in
  every user-facing string and the default prompts (agent tool schemas
  keep `max_iterations`; the demo backend reads both phrasings).
- One name per outcome: `outcome_words` feeds edges, ports ("approved →
  Done", "then → Split" for an agent that always goes on), the step
  inspector's exit rows and the dry run's buttons. Ports can be long now:
  layout measures chips (`port_text`, `port_chip_w`), widens the card up
  to 440 and wraps the rest (`PlanStepFrame.port_rows`); the canvas draws
  those rows (nothing clipped any more).
- `excerpt` cuts at a word; agent cards quote 80 chars (two lines).

### D. Less text (fix/distill-text, stacked on #123)

- Every setting is one line; how it works, settings.toml keys and caveats
  sit behind "More ▸" (`SettingDef.details`, from #123's disclosure).
- The Terminals page showed a "will live here" placeholder that hid its
  real setting (Font size, reachable only from the palette); it shows the
  setting now, and `placeholder` is gone.
- Planning inspector: `FieldGroup::{Does, Runs}` on loop and step fields.
  What the loop (step) does shows; how it runs (model, permissions,
  approvals, limits; a step's model, permissions, carry, timeout) folds
  under "How it runs ▸" with a one-line summary
  (`Workspace.how_it_runs`, `ToggleHowItRuns`). Choice fields with no
  options (Check approval with no check command) are left out.
- Plainer field descriptions: Check command, Judge with, Parallel
  candidates.
- One word for "whatever Settings says": the Model / Permissions chips,
  the step cards and the "How it runs" summary all say "Default" /
  "default model · default permissions" (they said "App setting" on the
  chips and "app model · app permissions" on cards); each field's
  description says "Default follows Settings."

### B. Layout: off-screen tab, trunk name (fix/layout-pill-trunk)

- The off-screen "needs you" marker was a pill with the title (up to
  320px) laid over the cards at the edge. Now a 22px tab flush to the edge
  ("↓ ●", or "↓ 3"); the title is its tooltip ("Profile cold start needs
  you · click to go there"); the top bar still names the count and ⌘J.
- The first branch's header was blank when grouped by worktree (its name
  is the worktree's, which the group header shows): it says "Trunk".
- The Goal card's limits wrapping is fixed in #123 (two short lines).

### C. Planning behaviour (fix/planning-behaviour)

- While a plan is open the bottom bar edits it (`Composer.following`,
  `follow_plan`, driven by the composer's existing canvas observer): the
  selected step's main text (`loops::main_text_field`: prompt / command /
  branches / title), else the Goal; a "Plan" chip replaces Reply / Fork,
  the hint says "↵ apply" / "⌘L to edit", and ⌘L / Reply map to it. A
  reply being written is parked and comes back when the plan closes; text
  typed but not applied is never replaced (the bar stays on its field).
  After applying, the bar stays on that field.
- Replacing a loop whose steps were edited by hand (template Custom) asks
  first, with a native alert ("Replace your steps?" · Replace / Cancel):
  template buttons, a saved loop, paste and import all go through
  `Workspace::confirm_replace`. ⌘Z in the plan still brings them back.
- Verified: park → Goal → step prompt → ⌘⇧L restores "half a reply";
  alert shows, Esc cancels, Return replaces, ⌘Z undoes ("Undone").
- Test-harness note: synthetic clicks at the window's top-right (the
  inspector's Done) land on macOS Notification Center's banner area when
  banners are up; use ⌘⇧L there.

### E. Accessibility floor (fix/accessibility)

- Contrast, measured (WCAG relative luminance): theme text colours pass AA
  on every surface (faint 5.66:1 at worst). Two places didn't: the swarm
  glow's doubled core took faint captions and the failed red to 2.8–4.1:1
  (glow now at its colour's own alpha: worst 4.85:1), and auto-applied
  labels at 0.6 opacity fell to 3.58:1 (0.75: worst 4.99:1).
- State never by colour alone: far out (< FAR_ZOOM, no captions) stars
  that need you get a ring and "needs input", failed ones "failed";
  done / running / idle already differ in brightness and glow.
- Arrow keys move between branches and terminals (`SelectNeighbor`,
  `canvas::neighbor`: a candidate must lie wholly past the current one's
  edge that way; straying sideways costs double), panning if off screen,
  zoom kept. Bound under "Workspace && !Terminal && !SettingsOverlay" so
  terminals and inputs keep their arrows. Listed on the Keybindings page.
- README: screen readers can't read gpui apps yet; what overhead does
  instead. The bar's hint says "⌘L to type" when a terminal is selected.

### F. Minor polish (fix/minor-polish)

- Top-bar controls (needs input, grouping, zoom, commands) get a hairline
  border at rest, so "Grouped by …" reads as a control, not a label.
- A Jev dry-run step notes why it offers two picks and where the line is
  ("…passes at 0.80 or more"); test covers it.
- Settings: the page fades out at the bottom while there's more below
  (`SettingsOverlay.scroll` / `more_below`: after every frame it looks
  again and redraws only if the answer changed, so a page opening, a
  "More" unfolding or a scroll all update it and it settles when idle), and each page opens at its top (the last
  page's scroll used to carry over).
- Zoomed-out overlaps at 22–30%: the compact layout gives every branch
  and terminal exactly `COMPACT_HEIGHT` (short ones used to get less, so
  a star's name and state ran into the row below), and a taller title
  band (`COMPACT_CARD_HEADER` 92, via `LayoutConfig::card_header()`, which
  the canvas now reads instead of the default) so session titles stop
  rising into the swarm's title ("No swarm" over "scratch"). Compact
  boards with short branches are a little taller; the test now states
  "every row a star's room".
- Landing order notes: #127 (accessibility) overlaps #125 (planning
  behaviour) in two places. The composer hint needs both: `match (focused,
  on_plan)` with a `(false, false) if terminal_selected => "⌘L to type"`
  arm. Both `on_action`s (ToggleHowItRuns, SelectNeighbor) stay. Resolved
  and checked together on a scratch merge of all thirteen branches.

## Problems you can see (fix/visible-errors, 2026-11-28)

The strict critique scored Error Recovery 2/4: three failures went only to
stderr, which nobody running the app sees.

- `workspace::AppWarnings` (a gpui Global): main pushes problems found
  outside a window; each workspace takes them (on creation and when the
  global changes) and shows them in the top bar for 15 s (`WARN_FOR`;
  `flash_for` lets a flash last longer than the usual 5 s). It looks
  before taking, because taking changes the global, which notifies its
  observers again. Long lines cut short; the whole line is on hover.
- A board that can't be read: "Couldn't read the saved board, so this one
  starts empty; the old file is kept as <name>.toml.bad-<time>". Before,
  the board just looked empty, as if the work was gone.
- Session files that can't be read: "N saved sessions couldn't be read
  and were left out (kept as .bad files next to the board)". They're
  moved aside now (`persist::take_skipped` counts them). Before, the next
  save deleted them as stale files, so they were lost for good.
- Settings that can't be saved: "Couldn't save settings (…); the change
  lasts until you quit".
- Checked live against a scratch repo: a corrupt session file, a corrupt
  board, and `settings.toml` replaced with a directory. Test:
  `unreadable_sessions_are_left_out_and_counted`.

## Fresh strict critique (2026-11-28): 32/40, up from 25

Scored on a local merge of all open PRs (#116–#129).
- Changes from 25: Visibility 3→4, Match 2→3, Control 3→4,
  Consistency 2→3, Error prevention 3→4, Aesthetic 2→3, Error recovery
  2→3.
- Unchanged: Recognition 3, Flexibility 3, Help 2.

Left for a next round:
- No in-app help: nothing explains swarm, worktree or loop, and there's
  no shortcut sheet reachable from the canvas.
- Keybindings can't be changed ("Current defaults.").
- The planning inspector still stacks equal-weight sections (Goal,
  Prompt, Done marker, Check command), each with an "Edit…" button that
  duplicates the bottom bar.
- Settings is an in-window overlay of fixed size, not a macOS Settings
  window.
- Smaller:
  - the off-screen "↓ ●" tab can sit on a card's last visible line;
  - zoomed out, swarm headers are left-aligned while star titles are
    centred;
  - far out in planning, a swarm's label chip touches its tiny plan
    diagram.
- No screen-reader tree (gpui); the README says so.

Landing notes:
- #121 → #123 → #126 is a stack.
- #127 conflicts with #125 in two places (see section F).

## Configurable keybindings (feat/configurable-keys, 2026-11-28)

- `keymap.rs` is the one table of changeable shortcuts (id, label, default
  keys, key context, action). `main.rs` binds from it via `rebind_keys`
  (clear → bind → `set_menus` again so menu items show the new keys), at
  launch and whenever `Settings::keybindings` changes.
- Settings stores only changes: `[keybindings] zoom_in = ["cmd-k"]` (empty
  list = no shortcut). An entry equal to the defaults is dropped, so future
  default changes still reach people who never touched that shortcut.
- Settings → Keybindings: click a chip, press keys. Recording uses
  `cx.intercept_keystrokes` + `stop_propagation`, so pressing a key that's
  already bound records it instead of running it; esc cancels. "Remove it"
  unbinds, "Reset" per row, "Reset all".
- Rules: needs ⌘ or ⌃ (app-wide bindings beat typing, so plain/⇧/⌥ keys
  would break terminals and text fields). A key another shortcut in the
  same context had moves (that one keeps its other keys, or none) and the
  page says "⌘K moved from Command palette". Shortcuts in different
  contexts may share keys (⌘C: reply vs terminal copy).
- Fixed on purpose: text-editing keys (`input::bindings`), esc in
  Settings, ⌫/⌦ deleting a plan step.
- Every hint that named a key ("⌘L to reply", "Undo ⌘Z", "⌘J goes through
  them all", find's "⇧⌘G prev", approval/subagent hints, the top bar) now
  reads `keymap::keys(cx, …)` and drops the key when it's unbound. Agent-
  facing text says "the human's command palette" instead of "⌘K".
  `commands::keybound_commands` is gone (the table replaced it).
- Verified live (repo mode): ⌘K → Zoom in moved it off the palette (top bar
  showed ⇧⌘P), ⌘K then zoomed to 125%, settings.toml held the change and it
  survived a restart, the View menu showed ⌘K on Zoom In, and a plain "j"
  was refused with recording still open.
- Landing: conflicts expected with #123/#125/#126/#127/#128 in composer
  hints, `render_card`'s params (#128 adds `card_header`) and settings.rs.
  Keep both sides; any new "⌘X" text those PRs add should become
  `keymap::keys`.

## Landed #116–#130, README refreshed (2026-11-28)

- Landed #116–#122 clean, then the stack: #123 (retargeted to main; its own
  rewrite of #121's goal detail won in loops.rs), #126 (retargeted; all its
  hunks won: they rewrite #123's lines, and #119/#120 never touched them),
  #124, #125, #127 (combined composer hint + both `on_action`s, as in
  resolve.py), #128 (Settings fields: both), #129, #130. #130's merge moved
  #127's arrow-key bindings into `keymap::fixed()` (with `CANVAS_KEYS`),
  made the combined composer hint (apply / edit / type / reply) read the
  live reply key, and made two more hard-coded keys live (the edge tab's
  "⌘J goes through them all", the "Replace your steps?" prompt's ⌘Z).
- Main verified: CHECKS-OK, 305 / 306 tests; arrow keys, Keybindings page
  and hints checked in the release demo. CI dispatched on main
  (run 46219850771).
- README: re-shot hero, plan, palette, zoom GIF and ⌘J GIF from the demo
  (scratch HOME/ZDOTDIR, so the terminals show a neutral prompt) and added
  two shots: the board zoomed out to stars (overview.png, now used) and
  Settings → Keybindings. Copy updated for "Repeat until done", the
  planning diagram (wiring, bottom bar edits the selection, undo, dry run,
  saved loops), changeable shortcuts, `.bad` files, the new keys (⌘Z/⌘⇧Z,
  ⌘F/⌘G, arrows) and keymap.rs / loop_library.rs / find.rs in the layout.

## Linux CI: one spelling for ⌘ (fix/keymap-spelling, 2026-11-28)

- CI on main (run 46219850771) failed 3 keymap tests on Linux: gpui's
  `Keystroke::unparse` writes the platform key as "super" there, so a
  recorded ⌘K was saved as "super-k". `keymap::spell` now writes "cmd"
  everywhere (gpui parses "cmd", "super" and "win" alike), so a settings
  file means the same keys on every machine. Test
  `spelling_is_the_same_on_every_platform`.

## Design critique after #116–#132 (2026-11-28): 33/40

- Native method (no detector). Scores: visibility 4, match 3, control 4,
  consistency 3, error prevention 4, recognition 3, flexibility 4 (shortcuts
  now changeable), aesthetic 3, error recovery 3, help 2. Saved to
  `.impeccable/critique/2026-11-29T04-32-52Z__crates-overhead-app.md`.
- Priority issues: planning mode repeats itself (goal ×4, edges labelled by
  port chips and edge pills, Start ×2, Agent card accent with nothing
  selected); no in-app help/glossary (Trunk, swarm, worktree, $goal); the
  "↓ ●" edge tab covers card text; 25% view truncates names to
  indistinguishable ("auth/tok…" ×2); Settings "More ▸" noise and the
  fragmentary agent status box.
- Minor: root cards titled "Trunk"; step type tag repeats title; ⌘F
  re-aims the reply target; no "approve all waiting"; "Animate the demo" in
  General; find bar doesn't name the matched card.

## Critique fixes 1/6: planning says it once (fix/plan-says-it-once)

- Planning mode no longer repeats itself: the swarm header drops its goal
  subtitle, ✎ Plan and ▶ Start/Resume while its plan is open (the side
  panel has them; Pause/Stop/Approve stay); the side panel drops its Goal
  field (the Goal card shows it, the bottom bar edits it with nothing
  selected, and the hint now says so); unselected steps get a neutral
  border (the kind is the dot's color; Agent steps' accent border read as
  selected); the kind tag is left out when the title says it ("Agent");
  line pills only when they add to the port ("↺ new round", "≤3",
  "stop", "again"; `edge_label_adds`).
- Stack for the critique fixes: this branch, then help sheet, edge tab,
  far names, wording/minors, each based on the previous.

## Critique fixes 2/6: help sheet (feat/help-sheet)

- `help.rs`: ⌘/ (changeable: keymap "help"), the palette's "Help ·
  Shortcuts and terms" and a Help menu open "Shortcuts and terms": 8 terms
  (session, branch, needs input, swarm, worktree with its Git mark, loop,
  round, $goal/$round/$limit) beside every shortcut from the live keymap,
  with a link to Settings → Keybindings. Esc closes (fixed binding in the
  "HelpOverlay" context). Scrolls with the Settings-style bottom fade.
  gpui gotcha: a row flex inside a scroll box needs `items_start()`, or the
  columns stretch to the box and it never overflows (so never scrolls).
- Git (worktree) icons on the canvas have a tooltip; the Prompt field's
  description says what $goal/$round/$limit become.

## Critique fixes 3/6: edge tabs in the gaps, centred far headers (fix/edge-tab-clear)

- The off-screen "↓ ●" tabs slide along their edge to the nearest spot
  that covers no card or branch (`clear_spot`, 4px steps, 4px room; the
  on-screen rects come from this frame's hit rects). If the whole edge is
  covered they stay where they were.
- Zoomed out (level of detail), group names (and their labels) are centred
  over the group like the dots' names under them; labels sit in the same
  centred row instead of at an estimated offset.

## Critique fixes 4/6: far-out names readable (fix/far-names)

- Zoomed out, captions use the room beside them, not only their own
  narrow column: a branch's caption gets the gap to the nearest star on
  its band (`caption_width`; centred, so neighbours' never meet); a
  session's title gets what it needs when its row has room, else a title
  that needs you takes the gap (a calm neighbour keeps its dot, name on
  hover) and equals split it (`title_width`, `TitleSpot`). Labels after a
  title only when every neighbour's name and labels fit too.
- Branch paths shorten from the front at a "/" ("…/tokens").
- gpui/Rust gotcha: `f32::clamp` panics when min > max; a card wider than
  a cap must keep its own width (`.min(cap).max(own)`).

## Critique fixes 5/6: wording and minors (fix/wording-and-minors)

- A session's first branch has no heading text (just its dot and status),
  not "Trunk". Its name repeated the title line just above the card and
  its opening prompt repeated the boxed prompt just below; the user chose
  the empty heading.
- Settings: a closed "More ▸" shows only while the pointer is over its
  setting (gpui `group("setting")` + `group_hover`; transparent text keeps
  its room so nothing jumps); the agent box reads as one line ("From
  claude-agent-acp on your PATH · Claude Agent 0.110.0", "Demo agent
  (simulated) · running"); "Animate the demo" (`SettingDef::demo_only`) is
  shown, in Settings and the palette, only on the demo board
  (`CommandContext::demo`).
- Find: the bar says which card the match is in ("1 of 3 · Design token
  refresh"); the match is still selected, so the reply bar's new target is
  named right there.
- "Allow all waiting requests…" in the palette when 2+ approvals wait (a
  page that asks "Allow N requests?" first; questions are left alone);
  after the needs-input rows. `AllowAllRequests` → `allow_all_requests`.

## Design critique after #116–#137 (2026-11-28): 35/40

- Native method. Visibility 4, match 3, control 4, consistency 3, error
  prevention 4, recognition 4, flexibility 4, aesthetic 3, error recovery
  3, help 3. Saved under `.impeccable/critique/`.
- Priority: [P1] two placeholder syntaxes in planning ($goal/$round/$limit
  in the panel and help vs {{goal}}/{{iteration}}/{{max_iterations}} in the
  bar's editor and hint, {{agent.reply}} in results); [P2] the "Add after"
  toolbar sits on the loop-back arc; [P2] panel Edit… buttons and ×
  duplicate the bar/card, prompt shown three times; [P3] the empty
  first-card heading leaves a full-height strip with only a dot.

## Critique 35 fixes 1/3: one placeholder syntax (fix/one-placeholder-syntax)

- Prompts are shown and edited with `$` names everywhere (panel, the bar's
  editor and hint, "Results it can use", help): `$goal $round $limit
  $feedback $marker $candidates $winner`, results `$step.reply`. One table
  (`PROMPT_VARS`) maps them to the stored names, which don't change
  (`{{iteration}}` …), so saved loops, agents' loop JSON and the engine are
  untouched: `TextField::editable` shows a prompt the `$` way and
  `TextField::change` stores it back (`prompt_storage`). Only known names
  and `$name.field` references convert ("$HOME", "$5", "$1.50" stay);
  `{{…}}` typed directly still works. A word right after a variable is
  braced (`${winner}FEEDBACK`) so it reads back.

## Critique 35 fixes 2/3: "Add after" over the lines (fix/add-toolbar-clear)

- The selected step's "Add after" bar was in the card layer, under the
  plan's lines, so a loop-back arc ran through its words. It's now painted
  after the plan's lines (`plan_toolbars`); its solid background covers
  the arc where they cross.

## Critique 35 fixes 3/3: the panel stops repeating (fix/panel-no-edit-buttons)

- Plan and step text fields have no "Edit…" button: the preview itself is
  clickable (accent border on hover, tooltip "Edit in the bar below"; empty
  ones say "Not set · click to write it") and dispatches the same
  `ComposeLoopText`.
- The step panel's ✕ is "Close" (it deselects); the card's × deletes the
  step, and one glyph meaning both was the real problem.
- The panel's "Add after" row is gone (the canvas has the same bar under
  the selected card); "Delete step" stays, labelled.

## README after the 35/40 fixes (docs/readme-help-vars)

- README: `$goal`-style prompt variables, "Allow all waiting requests",
  the ⌘/ help sheet (feature bullet, keys table, layout), and a fourth
  "See it" row: the help sheet and find (both new shots); plan.png re-shot
  (panel without Edit… buttons, `$` variables). Same scratch-home demo
  capture as before.

## Far-out overlaps (fix/far-out-overlaps, 2026-11-28)

- When a group's header band is too thin for its name and only stars are
  drawn (below FAR_ZOOM, 22%), the name sits beside the group, to its left
  and whole, instead of over its first stars (it was the Follow-up "at 4%
  the outermost swarm name overlaps"). From 22% up it stays centred over
  the group with its labels: the first version moved it at 25–38% too,
  where centred had room, and lost the "q3" chip.
- Far-out status words ("needs input", "failed") go below their star, else
  above or right, whichever covers no other star (`far_word_spot`; never
  left, where the names now are). If every side is taken the word is left
  out: the needs-you ring still marks it and the top bar counts it.
  Terminals count as stars here (where `render_card` puts their dot).
- Two things that looked like layout bugs while tuning: the word's box must
  use the drawn line height (size × 1.4, not the letter size), and the
  margin must stay small (8pt above the box reached the star's own row, so
  every neighbour counted as "under" it).
- Verified at 5%, 7.8% and 12% in the demo.
## "Standalone …" instead of "Unsorted" (fix/no-unsorted-heading, 2026-11-28)

- The group of sessions outside any swarm is headed by what's in it:
  "Standalone agents", "Standalone terminals", or "Standalone sessions"
  when it has both (`grouping::standalone_title`, set in layout where the
  cluster's sessions are known). "Unsorted" looked bad (the user) and "No
  swarm" read like an error; the user suggested "Standalone agents", and a
  terminal-only group (the demo's "scratch") isn't agents, hence the three.
  Superseded tries on this branch: no heading at all (then no header band).
- Lists: the top bar's busy-swarm pills say "standalone"
  (`grouping::OUTSIDE_SWARMS`), a placement with neither swarm nor worktree
  is "Standalone".
## A session's title before its tags (fix/title-before-tags, 2026-11-28)

- A card's header drew its label chips at full width and let the title
  shrink, so with the card half off the left edge it read "D [needs
  review] [auth]". The chips are now left out unless the whole title fits
  beside them (`marks_width` estimates them); with room they show as before.

## Wire plan steps by keyboard (feat/wire-steps-by-keyboard, 2026-11-28)

- Planning was mouse-only: selecting a step meant clicking its card, and
  wiring an outcome meant dragging its port (two critiques in a row).
  Now, with a plan open, ⌘K offers "Select step…" (every step,
  `SelectPlanStep`, the selected one ticked); with a step selected it also
  leads with "Send “<outcome>” to…" for each of its outcomes (named as on
  the card: done / not done, approved / changes requested, …), detail
  "now: <where>", a page of every step, "End the run" and, when wired,
  "Nowhere (unwire it)" — the same `StepChange::Exit` / `Unwire` a drag or
  × sends, so ⌘Z undoes it. `CommandContext::plan_step` carries the open
  plan and its selected step; `plan_step_items` builds the rows.
- Verified live: ⌘K "select step" → Agent; ⌘K → Send “not done” to… →
  Nowhere turned the port red ("not done → nowhere", 1 problem).
- Arrow keys on an open plan move between its steps (editable ones: not
  Goal or Done), the first press picking the leftmost; the camera follows
  if the step is off screen (`select_plan_neighbor`, the same `neighbor`
  search branches use, now generic). Help and Keybindings say "Move between
  branches (plan steps, in a plan)". Verified live on Implement ↔ Review:
  → Implement, → Review, ← Implement.

## Restore files that couldn't be read (feat/restore-set-aside, 2026-11-28)

- Before: an unreadable session file was renamed `<id>.toml.bad-<time>`
  and the top bar said so once; nothing in the app could bring it back.
  An unreadable *board index* was worse: the board started empty and its
  first save removed every session file it didn't list — all sessions
  lost, though they were readable.
- Now an unreadable index recovers its sessions from their own files
  (`persist::recover_sessions`; standalone, since swarms/worktrees/loops
  lived in the index) and says how many. ⌘K → "Files that couldn't be
  read…" (shown only while any exist, from `persist::set_aside_files`)
  offers "Try reading them again" (`RetrySetAside` →
  `reread_set_aside` → `Board::restore_sessions`, which gives a taken id
  a fresh one, renumbers branch ids, drops missing swarm/worktree refs,
  settles; the board saves at once since the .bad files are gone) and
  "Show <file> in Finder" (`RevealFile`). The startup warning points to
  the palette page.
- Verified live on a real (throwaway) repo: corrupt 2.toml → warning,
  page lists it, fixed by hand → "Restored 1 session", 2.toml on disk
  again; corrupt board index → "recovered 3 sessions".
- Not done: the board index's own .bad file isn't re-read (its swarms
  would need merging into a live board); it's listed for Show in Finder.

## Settings in its own window (feat/settings-window, 2026-11-28)

- ⌘, / Settings… / the palette's Open settings open a real window
  ("Settings", 820×600, min 640×400) instead of an overlay over the board,
  so the board stays visible and reacts as you change things (grouping,
  glow, …). Already open: brought to the front and focused. Esc / ⌘W /
  the red button close it. Every change is still `UpdateSetting`, handled
  app-wide in main.rs, so nothing needed the Workspace; `ToggleSettings`
  moved there too (`settings::open_window`, handle kept in the
  `SettingsWindow` global). Closing the board's window quits even with
  Settings open (`is_settings_window`).
- gpui gotcha: clicking a row/button left nothing focused, so esc stopped
  working; the root refocuses on mouse down, and re-fronting refocuses.
- Verified live: ⌘, opens it beside the board; picking "Kind → Swarm"
  regrouped the board behind it; esc and ⌘W close, also after a click and
  after ⌘, re-fronts it. README keybindings shot redone as the window.

## Idle CPU at fit under 30% (perf/far-lines, 2026-11-29)

- After #149 an untouched 1,024-session board (10% streaming) at fit sat
  at 39% CPU; the line layer took ~46 ms/s. Not the connectors: with
  sparks off it fell to 5 ms/s. Each spark is ~15 quads (head + tail) and
  hundreds were in flight, on lines a few pixels long far out. Far out
  (z < FAR_ZOOM) no sparks now; the lit trail (#151) shows work there.
  Result: untouched CPU 39 → 26% (target ≤ 30% met), and frames come only
  with output (24 → 11 fps; each includes a relayout, so frame_avg reads
  higher, total work lower). Pan@fit unchanged (~96 fps, max ~15 ms).
- Tried and dropped: straight connectors built as triangles
  (`Path::push_triangle`) instead of the stroke tessellator: ~10% of the
  layer, not worth losing the stroke's anti-aliasing.

## Design critique (2026-11-29, main after #138–#155): 35/40
- Same score as the last run, new findings: keyboard planning invisible
  in planning mode (P2), recovery warning fades after 15 s with no lasting
  way back (P2), Settings → Canvas is 13 ungrouped rows with branch
  settings last (P2), the trail is unexplained (P3), ⌘1 lands between
  swarms (P3). Snapshot .impeccable/critique/2026-11-29T17-00-11Z.
- Fixed (fix/critique-discoverability): with a plan open the status bar
  says "← → steps · ⌘K to wire · ⌘L to edit" (keys from the live keymap);
  Settings → Canvas in four groups with subheadings (Branches first:
  Turns shown, Branch height; then Look, Zoom, Motion; `group_start`); a
  "Trail" term in the help sheet. Recovery left as is (user's call). The
  ⌘1 finding was wrong: `actual_size` already lands on the selected
  branch, else the one nearest the middle (the demo shot had none
  selected and cards wider than the window). The page has 12 settings,
  not 13.
## ⌘1 frames the branch's session (fix/actual-size-frames-session, 2026-11-29)
- Follow-up to the critique's (withdrawn) ⌘1 finding: ⌘1 still lands on
  the selected branch (else the nearest), then `actual_size_spot` nudges
  the view so the whole session fits across when it's narrower than the
  view, and its title shows at the top while the branch's header still
  does. Demo, nothing selected: "Migrate stored sessions" now whole, with
  its title and worktree header, where "Force re-login" was cut off.

## Bring your own agent (feat/bring-your-own-agent, 2026-11-29)
- After a mock r/dev review ("ships an 88 MB blob"), the user chose not to
  bundle the Claude ACP adapter at all. overhead runs any ACP agent:
  `$OVERHEAD_AGENT` → Settings → Agents → `claude-agent-acp` on PATH or in
  /opt/homebrew/bin, /usr/local/bin, ~/.local/bin (an app opened from the
  Dock has a short PATH). `dev_adapter` / `AgentSource::Bundled` removed;
  install.sh no longer copies it in and says how to get one.
- Tests: CI fetches the pinned adapter and sets `OVERHEAD_TEST_AGENT`;
  `a_real_agent_starts_and_introduces_itself` checks the real handshake
  (initialize only, no model or key) on both feature sets (verified locally:
  "Claude Agent 0.113.0", "… · ACP v2"). `scripts/with-ollama.sh` fetches it
  and sets `OVERHEAD_AGENT` when no agent is chosen.
- Note for existing installs: an Overhead.app installed before this still
  has the bundled copy; re-installing removes it, so put claude-agent-acp
  on PATH (or ~/.local/bin) or choose it in Settings first.
- Same PR, after installing the adapter with `pnpm add -g` (user's
  choice): a pnpm global command is a script that needs its interpreter,
  and an app opened from the Dock gets the short system PATH, so the agent
  died at launch and overhead sat on "agent starting…" forever (the ACP
  connection doesn't notice the exit). Fixes: (1) a start deadline
  (`START_DEADLINE`, 15 s) turns it into "The agent didn't start: <its last
  stderr line>" (`keep_stderr` via the crate's `with_debug`); test
  `an_agent_that_dies_at_launch_says_why`. The app doesn't fix up PATH
  itself (tried a login-shell PATH lookup; the user preferred setting the
  PATH GUI apps get: `launchctl config user path …`, then log out and in).

## Download the agent from Settings (feat/download-agent, 2026-12-04)
- Settings → Agents → "Download the Claude adapter (208 MB)": the latest
  release with a build for this platform (GitHub API, skipping drafts,
  prereleases and releases without builds), streamed to disk while hashed
  (sha2 0.10, already in the tree), checked against the digest GitHub
  publishes for the asset, unpacked with the system's unzip/tar into
  `<data dir>/agents/claude-agent-acp/<tag>/`, then selected (the agent
  restarts). Not pinned in the app (user's call: always latest); CI and
  tests still pin via `scripts/fetch-claude-acp.sh`.
- Updates: at launch (real repos) and when Settings opens, at most hourly,
  overhead asks for the latest release (`AgentUpdates`). If the agent in
  use is a downloaded one and older, the top bar says so once and Settings
  offers "Update the Claude adapter (v0.113.0 → v0.114.0)"; once the new one
  is the agent, older downloaded versions are removed (`prune`; also at
  launch). A refused switch (agents working) keeps everything. Agents the
  user chose themselves are never touched. `agent_download.rs`.
- Found while verifying: since Settings became its own window (#148) its
  Agents status line never updated (the board's redraws don't reach it);
  Settings now observes `AgentInfo`. Also "No agent yet" reads "choose one,
  or download the Claude adapter" on that page.
- Verified live (scratch data dirs, PATH=/usr/bin:/bin): fresh download →
  v0.114.0 running; a downloaded v0.113.0 in use → top-bar notice, Update →
  v0.114.0 running, v0.113.0 removed; present but unchosen → Use button.

## Critique after #193-#195 (2026-12-07): 32/40, up from 31

Native, design review only (demo at 35/23/15%, ⌘J at 100%, palette, ⌘/,
light). P2: light theme keeps a dark window title bar; the root header clips
the model name ("claude-op") with no ellipsis; 23% leaves an orphan "done"
beside a neighbour's name. P3: unlabeled "20%" context meter; 15% shows
"needs input" without the session name. Snapshot in `.impeccable/critique/`.
Awaiting the user's pick of what to fix.

### Critique fixes (fix/critique-after-195)

User chose all five, and "shorten, keep all" for the header.
- Light/dark now sets NSApp's appearance (`set_native_appearance` in
  main.rs), so the title bar matches; "Match system" passes nil first.
- Root header: `model_forms`/`short_model` + measured room
  (`marks_measured`, `context_width`); meter reads "20% context" when the
  model still fits, else "20%" (tooltip says context). Verified: the demo's
  main card shows "opus 5.5 · 20% · $1.01"; Review card "20% context".
- 23%: a dropped name takes its calm state word with it (`Placed::dropped`).
- 15%: needs-you/failed captions carry the branch name (FAR_NAME_MAX 160).
- check.sh: CHECKS-OK (381/383).

#196 merged (a0dc42b): check.sh on main CHECKS-OK (381/383); install.sh done.
pr_validation on main: success (run 47923558300).

### Polish pass (fix/polish-pass)

The five minor critique items:
- ⇧⌘Z redoes moves/pins/reswarms too (`Board::redo_arrangement`; undo
  keeps the arrangement it replaced; a new move clears redo). Plan edits
  still win in planning mode. Keymap label "Redo move or plan edit".
- Composer with nothing selected: placeholder "Pick a branch on the canvas
  to reply to it" (empty board: "Start a session to have something to
  reply to"). Submitting there still does nothing.
- Light swarm tints: blue, teal, slate, olive (violet + rose went mauve on
  the grey canvas). Dark tints unchanged.
- ✎ has a tooltip: "Note: <first line, whole words, ≤60> · click to open".
- ⌘/ and Settings share `theme::more_below`: taller fade + "More below ↓".
- Verified by eye in the demo (dark/light, ⌘/, ⌘J→⌥⌘↓→⌘Z→⇧⌘Z flashes
  "Redid the move", ✎ hover). check.sh CHECKS-OK (382/384).
- shot.sh in scratchpad now maps `alt` to ⌥.

#197 merged (04e8f6b): check.sh on main CHECKS-OK (382/384); install.sh done.

#198 merged (dd8dea5): check.sh on main CHECKS-OK (385/387); install.sh done.

## Critique after #196-#198 (2026-12-08): 33/40, up from 32

Native, design review only (demo at 100/28/23%, ⌘J dark+light, ⌘K, ⌘/,
plan mode at 100% and 21%, empty repo). Seams now cluster in plan mode.
P2: plan diagram doesn't simplify zoomed out (21% = thumbnail of 3px text;
swarm names flip to the left); plan mode frames low (~390px empty above).
P3: "started →" label struck by its own arc; hover "copy" chip covers entry
text. Minor: group plan file buttons, 1.5px light selection ring, long
replies run off the window. Snapshot in `.impeccable/critique/`.
Correction: names beside areas below 22% is the board's own far band
(FAR_ZOOM), not plan mode; and the copy chip mostly sits in the gap.
User: all four; zoomed out, step chips AND a work-status summary.
Built on `fix/plan-mode-polish`:
- [x] Plan zoomed out (`paint.lod`): `render_plan_far` draws step title
      chips in reading order (`plan_chips`; running steps blue-ringed; ↺
      when a back edge exists; "N steps" between the ends when they don't
      fit), then `loop_status` and `swarm_work_line` ("3 sessions · 1 needs
      you · $3.05"). Steps are still placed in Tracks. Test
      `a_swarms_work_reads_as_one_line`.
- [x] Plan/swarm focus uses `frame_top` (near the top, slides clear).
- [x] Lineage label: explicit line height, 4px above the arc's peak.
- [x] Hover copy/branch chip: 28px fade in the entry's ground on its left.
- check.sh CHECKS-OK (386/388).

#199 merged (10c2a80): check.sh on main CHECKS-OK (386/388); install.sh done; pr_validation run 47961183264 dispatched.

#200 merged: check.sh on main CHECKS-OK (389/391); install.sh done; pr_validation run 47966453937.

## Critique after #199-#200 (2026-12-08): 33/40 (same; no P2s left)

Native, design review only (demo ⌘J ×2, hover toolbar, 30/28/23%, ⌘F,
⌘K, plan, light first run). P3s: same model reads "opus 5.5" and
"claude-opus-5-5" on different cards; hover toolbar covers the title
("Profile cold sta"); demo terminal wrap leaves a lone ".". Minor: demo
bench terminal 20 rows for 8 lines; "⌘L to type" beside "↵ starts an
agent"; "↑ needs you" on a swarm area's edge.
User: all three; hover actions above the card. Built on `fix/critique-p3`:
- [x] `model_forms` starts at the short name ("opus 5.5"); full id on hover.
- [x] Header actions float above the card's top-right, outside its clip:
      `render_node` returns the card plus a zone (strip above + header) that
      is the hover group; the toolbar is `invisible()` (no clicks while
      hidden) and `group_hover(zone)` shows it. Verified: header hover shows
      it with the title whole; pointer on "pin" keeps it (tooltip); away
      hides it. Trade-off: above a worktree's first card it covers the end
      of the worktree row while shown.
- [x] Demo terminal line shortened under 80 columns (no lone ".").
- check.sh CHECKS-OK (389/391).

#201 merged: check.sh on main CHECKS-OK (389/391); install.sh done; pr_validation run 47968906795.

## Critique after #201 (2026-12-08): 33/40

Native, design review only (⌘F/⌘K empty states, 15%, click at 28%, light
hover toolbar). P2: selecting at 28% drops Proposal B's name: needs-you
labels place whole before others reserve (a hole in #200's rule). P3: find
"No matches" still shows next/prev hints; empty palette has no next step.
Awaiting the user's pick.

#202 merged: check.sh on main CHECKS-OK (391/393); install.sh done; pr_validation run 47977440253.

#203 merged: check.sh on main CHECKS-OK (391/393); install.sh done; pr_validation run 47980990300.

## Critique after #203 (2026-12-08): 32/40 (first look at a running loop)

Native, design review only (started auth-rewrite's loop; rounds 1-3 at
100%). P2: each round card repeats the full loop prompt (goal, "This is
round N…", <promise>DONE</promise>) so the result is the last line; round
titles cut mid-word ("Replace session cooki") and repeat the goal. P3:
pause/stop icon-only beside "✎ Plan". Minor: demo loop $0.00 spent; ⌘⌫
needs canvas focus.
User: all; prompt as one folded line. Built on `fix/loop-rounds`:
- [x] `Entry::loop_prompt` (persisted) set by `Board::mark_loop_prompt`
      wherever a loop starts a round (same branch, fork, new session,
      best-of-N candidates, judge). Layout turns it into a one-line
      `prompt_toggle` row ("▸ This round's prompt"); `ReasoningNode::
      prompt_open` (runtime) shows it under "▾ Hide this round's prompt".
      `ToggleLoopPrompt` action. Test `a_loops_prompt_is_marked_and_folds_on_demand`.
- [x] Full-size card titles and branch names cut at a word with "…" to the
      measured room (card less padding, dot, marks, pinned, status word;
      `status_text` now computed before the header). Round titles keep
      their "↺ N · goal" form: `loop_prefix` depends on it.
- [x] Loop row: "⏸ Pause" / "■ Stop".
- Noticed: a round's reply ends with the agent's own <promise>DONE</promise>.
- check.sh CHECKS-OK (392/394).

#204 merged: check.sh on main CHECKS-OK (392/394); install.sh done. pr_validation run 47985488296 failed on `acp::tests::an_agent_that_dies_at_launch_says_why` ("didn't answer": its 2s deadline beat the dead agent's exit on a slow runner; acp.rs untouched since #182); re-run 47988486634 passed. Follow-up: give that test a longer deadline.

## Website (feat/site, 2026-12-08)

User asked for a vite-like site: part flashy landing, part docs. Picked
Zola (Rust SSG), Download (GitHub Releases, being set up next) as the main
action, and a live canvas in the hero. Built `site/`:
- Landing (`templates/index.html`): hero with a scripted SVG board
  (`static/board.js`: overview → ⌘J → typed reply → running → done → fork
  grows; camera = viewBox; narrow screens frame one session's tree;
  `#board=<ms>` holds a beat), then the glance (state colours), six
  features, the loop flow, keys, and a close with build-from-source.
- Docs (`content/docs/`, 9 pages from README facts, checked against code:
  permission-mode wording from `AgentMode::what`, `$OVERHEAD_AGENT` first).
- Tera 2 (Zola 0.23): no `is starting_with`, no macro imports; sidebar is
  an include reading `nav_current`.
- Fonts self-hosted via impeccable font-fetch: Hanken Grotesk + Geist Mono
  (Geist sans was flagged overused). Light amber/faint deepened for the
  grey page (live detector caught 3.7–4.2:1).
- `.github/workflows/site.yaml`: builds on PRs touching site/, deploys to
  Pages from main. Needs Settings → Pages → Source: GitHub Actions.
- Checks: impeccable first-viewport passes at 1440×900 and 390×844; live
  detector clean on / and /docs/agents/. Finish review run in-thread (no
  subagent).
- User reviewed the site: "lgtm" (awaiting "merge"; then enable Pages → GitHub Actions).

#205 merged (ed0c3d8): check.sh on main CHECKS-OK; zola build OK; install.sh done; pr_validation run 48108025169. Site workflow: build OK, deploy 404 until Pages is enabled (Settings → Pages → Source: GitHub Actions).

## Releases (ci/releases, 2026-12-08)

User asked for GitHub releases via release-please or release-plz. Chose
release-plz: Rust-native (workspace + Cargo.lock), already in the repo, and
its `git_only` mode is made for registry-free projects (versions from git
tags; `publish = false` packages still tag and release).
- `release-plz.toml`: git_only; only overhead_app tags (`v{{ version }}`),
  releases ("overhead vX.Y.Z") and keeps `./CHANGELOG.md`; the placeholder
  `overhead` crate is `release = false`.
- `.github/workflows/release.yaml` (replaces the manual crates_release):
  on push to main, `release-pr` keeps a release PR open; `release` tags and
  creates the GitHub release; `macos` (macos-14, same run because
  GITHUB_TOKEN releases don't trigger workflows) builds Overhead.app with
  scripts/install.sh, zips it (`ditto --norsrc`), uploads zip + .sha256.
- First release: no v* tag exists, so git_only treats 0.1.0 as unreleased:
  the first push to main after this merges tags v0.1.0 right away. The
  CHANGELOG for 0.1.0 is committed here (generated by release-plz 0.5.0
  locally) so its notes are real.
- Ad-hoc signed, not notarized, Apple silicon only: docs + README tell
  people to Open Anyway or `xattr -dr com.apple.quarantine`. Follow-ups:
  Developer ID signing + notarization; an x86_64/universal build.
- Verified: actionlint clean; release-plz update dry-run in a scratch clone
  (0.1.0, changelog); the macOS packaging steps run locally (8.4 MB zip).
- Needs repo setting: Actions may create and approve PRs.

## Site domain (site/domain, 2026-12-08)

The site lives at https://overhead.spaghetti.systems: `base_url` set,
`static/CNAME` added (ignored by Actions deploys, harmless; the domain is
set in Settings → Pages), repo homepage set. Repo description updated to
the site's tagline. Still needed: the repo is private (Pages and public
release downloads need it public, or a paid plan for Pages), Pages enabled
with Source: GitHub Actions and the custom domain, and DNS: CNAME
overhead → bengreenier.github.io.
- Live site (DNS/TLS done by the user) loaded board.js over http: the main
  build still had base_url bengreenier.github.io/overhead, whose redirect
  to the custom domain goes via http. Fixed two ways: base_url is the
  domain, and css/js/fonts/favicon load root-relative (`/board.js`) so they
  follow the page's scheme whatever base_url says.
- Site copy in American English (user): color, colored, colors; class
  dot-grey → dot-gray. `aria-labelledby` stays (it's the attribute name).

## Releases live (2026-12-08)

#206 (merged by the user) cut **v0.1.0**: tag + "overhead v0.1.0" release
with the CHANGELOG notes. Its macOS job never started: "The configuration
'macos-14-arm64-us-xl' is not supported" (GitHub dropped macos-14), so the
release has no app attached. #207 merged (domain, root-relative assets,
American spelling). Fix on `ci/macos-runner`: `macos-15`, and a manual run
input `tag` that builds and attaches the app to an existing release. After
it merges: run Release with tag=v0.1.0.
