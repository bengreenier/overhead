#!/bin/bash
# Stress/perf run (see docs/perf/): launch a release build on a synthetic
# board, then measure idle, pan at zoom-to-fit, zoom sweeps and pan at 100%.
#
#   scripts/perf/run.sh LABEL "swarms=16,worktrees=3,sessions=3,branches=3,turns=3[,live=0.1]"
#
# Needs: a release build (cargo build --release -p overhead_app), Accessibility
# and Screen Recording permission for the terminal. It drives the mouse at the
# middle of the window for ~20s. Output and logs go to target/perf/.
#
# Each phase is read from the app's `[perf]` lines by wall-clock time (`t=`,
# printed every second, frames or not), so phases never borrow each other's
# lines. CPU is sampled while the phase runs.
set -u
L=$1; SPEC=$2
REPO=$(cd "$(dirname "$0")/../.." && pwd)
OUT=$REPO/target/perf; mkdir -p "$OUT"
for h in drive winid; do
  [ -x "$OUT/$h" ] || swiftc -O "$REPO/scripts/perf/$h.swift" -o "$OUT/$h" || exit 1
done
LOG=$OUT/$L.log; DATA=$OUT/data-$L
rm -rf "$DATA"; mkdir -p "$DATA"
now(){ python3 -c 'import time;print(time.time())'; }
T0=$(now)
OVERHEAD_STRESS="$SPEC" OVERHEAD_PERF=1 OVERHEAD_DATA_DIR="$DATA" \
  "$REPO/target/release/overhead_app" --demo 2> "$LOG" &
P=$!
W=0
for _ in $(seq 1 300); do
  W=$("$OUT/winid" $P 2>/dev/null); [ -n "$W" ] && [ "$W" != "0" ] && break; sleep 0.1
done
T1=$(now)
front(){ osascript -e "tell application \"System Events\" to tell (first process whose unix id is $P) to set frontmost to true" >/dev/null 2>&1; }
front
sleep 6   # load, intro, zoom-to-fit settle
read -r CX CY < <(swift -e "
import CoreGraphics
let l = CGWindowListCopyWindowInfo([.optionAll], kCGNullWindowID) as! [[String: Any]]
for w in l where (w[kCGWindowNumber as String] as? Int) == $W {
  let b = w[kCGWindowBounds as String] as! [String: Any]
  print(Int((b[\"X\"] as! Double) + (b[\"Width\"] as! Double)/2), Int((b[\"Y\"] as! Double) + (b[\"Height\"] as! Double)/2))
}" 2>/dev/null)

# stats FROM TO CPUFILE: the [perf] lines whose second ended in (FROM, TO].
stats(){
  python3 - "$LOG" "$1" "$2" "$3" <<'PY'
import sys, re, statistics
log, t0, t1, cpuf = sys.argv[1], float(sys.argv[2]), float(sys.argv[3]), sys.argv[4]
rows = []
for line in open(log, errors="replace"):
    if not line.startswith("[perf]"):
        continue
    r = {k: float(v) for k, v in re.findall(r"(\w+)=([\d.]+)", line)}
    if t0 + 0.2 < r.get("t", 0) <= t1:
        rows.append(r)
cpu = [float(x) for x in open(cpuf).read().split() if x.replace(".", "", 1).isdigit()] if cpuf else []
if not rows:
    print("no samples"); sys.exit()
drawn = [r for r in rows if r["frames"] > 0]
frames = sum(r["frames"] for r in rows)
build = sum(r["build_avg_ms"] * r["frames"] for r in rows) / frames if frames else 0
lay = [r for r in rows if r["layouts"] > 0]
lay_avg = sum(r["layout_avg_ms"] * r["layouts"] for r in lay) / sum(r["layouts"] for r in lay) if lay else 0
per_s = lambda k: sum(r.get(k, 0) for r in rows) / len(rows)
print("fps=%.0f build_avg=%.2f build_max=%.1f gap_max=%.0f layouts/s=%.1f layout_avg=%.2f save_ms/s=%.2f meta_ms/s=%.2f paths_ms/s=%.2f poll_ms/s=%.1f poll_max=%.1f frame_avg=%.2f frame_max=%.1f anim_gap=%.0f cpu=%s" % (
    statistics.median([r["frames"] for r in rows]), build,
    max(r["build_max_ms"] for r in rows), max(r["gap_max_ms"] for r in drawn) if drawn else 0,
    sum(r["layouts"] for r in rows) / len(rows), lay_avg,
    per_s("save_ms"), per_s("meta_ms"), per_s("paths_ms"), per_s("poll_ms"),
    max(r.get("poll_max_ms", 0) for r in rows),
    (sum(r.get("frame_avg_ms", 0) * r["frames"] for r in rows) / frames) if frames else 0,
    max(r.get("frame_max_ms", 0) for r in rows),
    max(r.get("anim_gap_max_ms", 0) for r in rows),
    ("%.0f%%" % statistics.median(cpu)) if cpu else "-"))
PY
}
# cpu_during SECONDS FILE: one %CPU sample a second, in the background.
cpu_during(){ ( top -l "$1" -s 1 -pid $P -stats cpu 2>/dev/null | awk '/^[0-9.]+$/ {print}' > "$2" ) & }

phase(){ # mode -> stats line (mode "idle": nobody touching it; "fit2near":
  # the animated zoom from fit to 100% that ⌘1 starts)
  local t0 t1 f; f=$(mktemp -t perfcpu); t0=$(now)
  case "$1" in
    idle) cpu_during 5 "$f"; sleep 5 ;;
    fit2near) cpu_during 3 "$f"
      osascript -e "tell application \"System Events\" to tell (first process whose unix id is $P) to keystroke \"1\" using command down" >/dev/null 2>&1
      sleep 3 ;;
    *) cpu_during 5 "$f"; "$OUT/drive" "$CX" "$CY" "$1" 5 ;;
  esac
  # Only seconds that ended while the phase ran (not the quiet after it).
  t1=$(now); sleep 1.2
  stats "$t0" "$t1" "$f"; rm -f "$f"
}
RSS0=$(ps -o rss= -p $P | tr -d ' ')
IDLE=$(phase idle)
front; PAN=$(phase pan)
front; ZOOM=$(phase zoom)
front; JUMP=$(phase fit2near)
front; NEAR=$(phase pan)
RSS1=$(ps -o rss= -p $P | tr -d ' ')
screencapture -x -o -l "$W" "$OUT/$L.png" 2>/dev/null
kill $P 2>/dev/null; wait $P 2>/dev/null
python3 -c "print('$L | $SPEC | window_s=%.1f | rss_mb=%d→%d' % ($T1-$T0, $RSS0/1024, $RSS1/1024))"
echo "  idle:     $IDLE"
echo "  pan@fit:  $PAN"
echo "  zoom:     $ZOOM"
echo "  ⌘1 jump:  $JUMP"
echo "  pan@100%: $NEAR"
echo "  (per phase: median fps; frame build avg/max ms; worst gap between frames; relayouts/s and avg ms;"
echo "   UI-thread ms per second spent snapshotting saves, finding metadata work, building paths, draining"
echo "   agent output (and its longest single drain); median CPU)"
