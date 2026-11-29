---
name: overhead-run-and-verify
description: How to build, run and actually verify overhead_app — demo vs real-repo mode, a throwaway git repo, isolated data dirs, driving the UI with keystrokes and screenshots on macOS, capturing animations, measuring CPU/render rates, and keeping real-agent costs low. Use when you need to see a change working, before reporting UI/agent work as done, or when diagnosing lag/perf.
---

# Running and verifying overhead_app

Unit tests don't cover rendering, input or real agents. Anything user-visible
must be seen working in the running app before you call it done — and say
what you verified and how.

## The app you work in vs. the build you test

You may be running inside overhead itself. The installed app
(`scripts/install.sh` → `Overhead.app`, process name **`Overhead`**) is the
one hosting you and your sibling agents; a dev build
(`target/debug/overhead_app`, process name `overhead_app`) is what you test.

- **Never address an overhead by process name.** Start the dev instance,
  keep its pid, and act on that pid only: `kill $PID`, and in AppleScript
  `first process whose unix id is $PID`. `pkill overhead_app` /
  `whose name is "overhead_app"` can hit another agent's test instance;
  anything naming `Overhead` can kill the app you're running in.
- Debug builds keep their data in `…/overhead-dev`, release in
  `…/overhead`, so a dev run never touches the host's boards or settings.
  Still prefer a scratch `OVERHEAD_DATA_DIR` per test run.
- One overhead per board: a second instance on the same repo + data dir
  opens it read-only (status bar: "Read-only: this board is open in another
  overhead (pid N)…") and never saves.

## Build and run

```sh
cargo build -p overhead_app [--features acp-v2]
./target/debug/overhead_app --demo & PID=$!         # scripted board, mock agent, never saved
OVERHEAD_DATA_DIR=$SCRATCH/data ./target/debug/overhead_app <repo-dir> & PID=$!   # real worktrees + ACP agent
./scripts/fetch-claude-acp.sh                       # pinned adapter for test runs (with-ollama.sh uses it if no agent is set)
kill $PID                                           # when done (board saved on ⌘Q only)
scripts/install.sh                                  # (the user) install/update the app you work in
```

Environment:

| Var | Effect |
|---|---|
| `OVERHEAD_DATA_DIR` | where settings/boards are saved (default: `…/overhead-dev` for debug builds, `…/overhead` for release; use a scratch dir when testing!) |
| `OVERHEAD_AGENT` | ACP agent binary (else the Settings choice, else `claude-agent-acp` on PATH or in the usual bin dirs; nothing bundled) |
| `CLAUDE_CODE_EXECUTABLE` | which `claude` the adapter runs (defaults to the one on PATH) |
| `OVERHEAD_DEMO_TURNS=N` | `--demo` adds an N-turn "Long-running branch" session |
| `OVERHEAD_STRESS="swarms=16,worktrees=3,sessions=3,branches=3,turns=3[,live=0.1]"` | `--demo` builds a synthetic board that size (`live`: fraction of branches streaming) |
| `OVERHEAD_PERF=1` | `[perf]` timing lines on stderr every second |
| `OVERHEAD_PERF_SLACK=N` | multiply perf smoke limits by N (CI uses 10) |
| `OVERHEAD_DEBUG_ACP=1` / `OVERHEAD_DEBUG_MCP=1` | log ACP traffic / inner MCP requests to stderr |
| `OVERHEAD_DEBUG_NOTIFY=1` | log notification decisions (`[notify]`) |
| `OVERHEAD_META_API_KEY` | key for the metadata model when it's Anthropic (else `ANTHROPIC_API_KEY`) |
| `OVERHEAD_OLLAMA_MODEL` / `OVERHEAD_OLLAMA_CONTEXT` | `scripts/with-ollama.sh`: local model and context size |

Release builds take minutes; use debug unless you're measuring performance.
Debug builds can lag behind very fast synthetic typing — that's not a bug if
release keeps up.

## Safe real-agent testing

- **Never point the app at a real repo for testing.** Make a throwaway one:
  ```sh
  mkdir -p $SCRATCH/demo-repo && cd $SCRATCH/demo-repo && git init -q -b main
  printf '# demo\n' > README.md && git add . && git -c user.name=t -c user.email=t@t commit -qm init
  git worktree add -q ../demo-repo-feature -b feature
  ```
- **Always** set a scratch `OVERHEAD_DATA_DIR` (release builds default to the
  user's real data dir; even a killed run writes the scratch repo's board
  there).
- **Use a local model for every test run** (no API cost): wrap the launch in
  `scripts/with-ollama.sh`, which points Claude Code at Ollama's
  Anthropic-compatible API and maps every model alias (sonnet/opus/haiku)
  to a 64k-context local variant:
  ```sh
  OVERHEAD_DATA_DIR=$SCRATCH/data scripts/with-ollama.sh \
    ./target/debug/overhead_app $SCRATCH/demo-repo & PID=$!
  # a direct CLI check: scripts/with-ollama.sh claude -p "…" --model sonnet
  ```
  Default model on Apple silicon (arm64 macOS only): `gemma4:e4b-mxfp8`,
  the 8B gemma4 at 8 bits on Ollama's MLX engine, 6–19 s per tool-using
  turn on an M3 Pro. Everywhere else: `gemma4:latest` (GGUF, llama.cpp,
  ~20 s). Both make tool calls reliably; the 4-bit `gemma4:e4b-mlx` doesn't
  (it skipped the tool in 6 of 9 runs), so don't use it. For harder prompts
  use `OVERHEAD_OLLAMA_MODEL=gemma4:12b-mlx` (MLX, reliable, ~55 s) or
  `qwen3.8` (slower). `ollama ps` shows the engine in its RUNNER column. The "$" shown on cards is Claude Code's estimate at
  Anthropic prices, not a real charge. Local models are weaker: keep
  prompts tiny and explicit ("Use your Bash tool to run: … Then reply with
  just: done"). Use the real API only when a test is about Claude's own
  behavior (and say so); then follow the cost discipline below.
  **Auto mode doesn't work on Ollama**: Claude Code's Auto permission mode
  needs Anthropic's server-side classifier, so every tool call is refused
  ("Auto mode is unavailable"). Auto is the app default, so seed the
  scratch data dir first: `printf 'agent_mode = "AcceptEdits"\n' >
  $SCRATCH/data/settings.toml`. gemma4 sometimes ignores a first prompt
  ("I'm ready to assist"); a short follow-up ("Call your X tool now…")
  gets it going.
- For tests about permission prompts, set the mode to "Ask first"
  (`agent_mode = "Manual"`; the app default is Auto) and approve only reads.
- **Cost discipline (real API only):** switch the model to Sonnet first
  (⌘K → "model" → Sonnet), use tiny deterministic prompts ("Reply with just:
  A"), and tell the user roughly what the run cost. Every turn carries ~20k
  tokens of base context.
- Design prompts that *prove* behavior (e.g. fork at a cursor, then ask each
  branch "list every letter you have said" → "A, B" vs "A, C").

## Driving the UI (macOS)

Needs Accessibility (keystrokes) and Screen Recording (screenshots) for the
terminal; ask the user to grant them if `osascript` or `screencapture` fail.

```sh
osascript <<AS
tell application "System Events"
  set frontmost of (first process whose unix id is $PID) to true   -- never by name
  keystroke "k" using command down      -- ⌘K
  delay 0.4
  keystroke "branch from"
  key code 36                           -- Enter (125 = down, 53 = Esc)
end tell
AS
screencapture -x $SCRATCH/shot.png                     # full screen (pixels)
screencapture -x -R 30,870,1450,100 $SCRATCH/part.png  # region in *points* (half the pixel coords on Retina)
```

- **Notifications:** hide the dev window by pid (`set visible of (first
  process whose unix id is $PID) to false`) so it's inactive, run
  with `OVERHEAD_DEBUG_NOTIFY=1`, wait for the `[notify]` line, then capture
  just the banner corner (`screencapture -x -R 1100,30,412,140`). Never take
  full-screen shots while the user is working: their windows show. Run the
  scratch bundle via `open -n --env K=V --stderr log -a …/Overhead.app
  --args <repo>` (find its pid with `pgrep -f` on the full scratch path); a
  debug binary copied into it needs `codesign --force --sign -`.
- **Long branches:** `OVERHEAD_DEMO_TURNS=200 … --demo` adds a 200-turn
  session ("Long-running branch"; ⌘K → Go to branch…). Turn on the FPS
  meter (⌘K → "fps meter") and pan with the CGEvent pan helper to compare
  frame rates. Launch the app in a subshell (`(… & echo $! > pid)`) if the
  same script later `wait`s on a helper: a bare `wait` also waits for the
  app and hangs the command.
- **Dropping files:** don't script Finder (it triggers an Automation
  permission prompt and the osascript hangs). Instead compile a tiny AppKit
  drag source (a floating window whose `mouseDragged` calls
  `beginDraggingSession` with `url as NSURL`, logging `endedAt … operation`)
  and drag from it onto the composer with a slow CGEvent drag (~40
  `leftMouseDragged` steps, a few repeats at the target before
  `leftMouseUp`). `operation=1` (copy) means overhead accepted the drop.
- **Capture without stealing focus:** the user may be using the machine
  mid-test. Find the dev window's id by pid with a small Swift script
  (`CGWindowListCopyWindowInfo([.optionAll], …)`, filter
  `kCGWindowOwnerPID == pid`, layer 0, height > 200, print
  `kCGWindowNumber`) and `screencapture -x -o -l <id>` — it captures the
  window even when it's covered, without raising it.

- In `--demo`, a new session whose prompt contains "ask me" makes the mock
  agent ask an AskUserQuestion-style form, then emit a hook notice on answer.
- **Clipboard:** tests that copy or paste overwrite the user's clipboard.
  Save it first (`pbpaste > $SCRATCH/clip.saved`) and restore it after
  (`pbcopy < $SCRATCH/clip.saved`), even when the test fails.
- **Clicking:** System Events' `click at` doesn't reach gpui. Compile a tiny
  CGEvent helper (`swiftc` a script that posts mouseMoved/leftMouseDown/
  leftMouseUp at a point) and click in *points* (screenshot pixels ÷ 2).
- **Scrolling:** same idea: a CGEvent `scrollWheelEvent2Source` helper
  (`units: .line`) at a point. Terminal tests: ⌘T opens one focused; type
  with `keystroke`, Ctrl-C with `using control down`, vim for app-cursor and
  the alternate screen, `exit 3` for the exit status, `tput cols` after a
  resize.
- Something else may grab focus (e.g. Mission Control); if a screenshot looks
  wrong, press Esc and refocus the app before retrying.
- Leave enough `delay` after each step; screenshots taken while keystrokes are
  still being delivered show stale state.
- To catch an animation mid-flight: set Settings → Animations → Slow, finish
  typing, send Enter in a separate `osascript`, then `screencapture`
  immediately and again ~150ms later.
- Read screenshots back and check specifics (labels, statuses, exact answers),
  not just "something rendered".
- `kill $PID` between runs (only the instance you started); quit it with ⌘Q
  (frontmost by pid first) when you want the board flushed to disk.

## Performance checks

- **Stress harness** (docs/perf/ has the reports): `cargo build --release -p
  overhead_app`, then `scripts/perf/run.sh LABEL "swarms=16,worktrees=3,
  sessions=3,branches=3,turns=3[,live=0.1]"`. It launches `--demo` with
  `OVERHEAD_STRESS` (a synthetic board of any size; `live` = fraction of
  branches streaming) and `OVERHEAD_PERF=1` (`[perf]` lines on stderr every
  second, frames or not: `t=` wall clock, frames, avg/max build ms, max gap,
  relayouts, and UI-thread ms spent on save snapshots `save_ms`, metadata
  scans `meta_ms` and connector paths `paths_ms`; perf runs snapshot the
  demo board as a save would). It drives 120 Hz pan/zoom with a CGEvent
  helper and prints each phase from the lines in its time window, with CPU
  sampled during the phase, and RSS. It takes over the mouse for ~25 s.
  Compare against the latest report before and after perf work. Before
  2026-11-26 the summary sliced the log by line count and could report
  another phase's numbers; trust only runs since. Read `frame_max` (whole
  frames, render through paint) and `anim_gap` (dropped frames while an
  animation wanted the next one) for hitches; `gap_max` also counts quiet
  stretches when nothing needed drawing. There's a `⌘1 jump` phase (the
  animated zoom from fit to 100%).
- **GPU**: `xcrun xctrace record --template 'Metal System Trace' --attach
  PID --time-limit 6s --output x.trace` while driving it, then `xctrace
  export --input x.trace --xpath '/trace-toc/run[@number="1"]/data/table[@schema="metal-gpu-intervals"]'`
  and sum depth-0 intervals for the app's process (ids/refs in the XML).
- **Perf smoke tests** (`perf_smoke.rs`): `cargo test --release -p
  overhead_app -- --ignored perf_smoke --nocapture`. Judge them on the Mac;
  on CI they're informational (see `overhead-testing`).

- Idle CPU: `top -l 3 -pid $PID -stats pid,cpu | tail -1`.
  Expect ~0–2% idle once animations/pulse settle. Debug builds are ~3–4×
  slower than release.
- Render rate: temporarily count renders with an `AtomicUsize` per view and a
  thread printing per-second counts (tag lines `// PROBE-TEMP`), confirm the
  canvas renders 0×/s when idle, then remove every `PROBE-TEMP` line.
- Anything that notifies on a timer must stop when there's nothing to animate.

## Screenshots and recordings (PRs, README)

Every PR with a visible change carries a screenshot; the README's hero and
GIFs in `docs/media/` come from the same recipe. Use the **release** build
and `--demo` (deterministic, nothing saved).

- **Capture the window, not the screen.** Get the window id by pid with
  `target/perf/winid $PID` (built from `scripts/perf/winid.swift`; the perf
  harness builds it), then `screencapture -x -o -l $WID out.png`. It works
  while the window is covered and never shows the user's other windows.
- **Record a clip** with `scripts/media/winrec.swift` (ScreenCaptureKit, one
  window, 30 fps, no cursor):
  ```sh
  swiftc -O scripts/media/winrec.swift -o target/perf/winrec   # once
  target/perf/winrec $WID 8 $SCRATCH/clip.mov &   # then drive the UI; `wait`
  ```
  It must run as a GUI-capable process (it initialises NSApplication) and
  needs the Screen Recording permission like `screencapture`.
- **Keep personal details out.** The demo's terminals run your login shell,
  so the prompt shows the real user, host and branch. Launch with a scratch
  home and a neutral prompt:
  ```sh
  mkdir -p $SCRATCH/home && echo "PROMPT='%F{cyan}%1~%f ❯ '" > $SCRATCH/home/.zshrc
  HOME=$SCRATCH/home ZDOTDIR=$SCRATCH/home SHELL=/bin/zsh OVERHEAD_DATA_DIR=$SCRATCH/data \
    ./target/release/overhead_app --demo & PID=$!
  ```
  Read every capture back before publishing it.
- **Convert:** stills `sips -Z 1440` (PRs) or `-Z 1600` (README). GIFs for
  GitHub (it won't play a committed mp4 inline):
  `ffmpeg -i clip.mov -vf "fps=15,scale=960:-1:flags=lanczos,split[a][b];[a]palettegen=max_colors=160:stats_mode=diff[p];[b][p]paletteuse=dither=bayer:bayer_scale=4:diff_mode=rectangle" out.gif`
  (~2–5 MB for 8 s). A contact sheet to check a clip:
  `ffmpeg -i clip.mov -vf "fps=1,scale=480:-1,tile=4x2" sheet.png`.
- **Publish PR images** on the orphan `pr-screenshots` branch (a separate
  worktree), linked with `blob/pr-screenshots/<name>.png?raw=true`. README
  media is committed under `docs/media/`.

## Agent protocol probing

`examples/acp_probe.rs` talks to an ACP agent and prints every update. Use it
(with Sonnet-sized prompts, in a temp dir) before building on assumptions
about agent behavior, and record findings in `NOTES.md`.
