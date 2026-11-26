#!/bin/bash
# Stress/perf run (see docs/perf/): launch a release build on a synthetic
# board, then measure idle, pan at zoom-to-fit, zoom sweeps and pan at 100%.
#
#   scripts/perf/run.sh LABEL "swarms=16,worktrees=3,sessions=3,branches=3,turns=3[,live=0.1]"
#
# Needs: a release build (cargo build --release -p overhead_app), Accessibility
# and Screen Recording permission for the terminal. It drives the mouse at the
# middle of the window for ~15s. Output and logs go to target/perf/.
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
# Frontmost, like a user looking at it (sparks pause in the background).
osascript -e "tell application \"System Events\" to tell (first process whose unix id is $P) to set frontmost to true" >/dev/null 2>&1
sleep 6   # load, intro, zoom-to-fit settle
# Window centre in points (the driver posts there).
read -r CX CY < <(swift -e "
import CoreGraphics
let l = CGWindowListCopyWindowInfo([.optionAll], kCGNullWindowID) as! [[String: Any]]
for w in l where (w[kCGWindowNumber as String] as? Int) == $W {
  let b = w[kCGWindowBounds as String] as! [String: Any]
  print(Int((b[\"X\"] as! Double) + (b[\"Width\"] as! Double)/2), Int((b[\"Y\"] as! Double) + (b[\"Height\"] as! Double)/2))
}" 2>/dev/null)
mark(){ wc -l < "$LOG" | tr -d ' '; }
stats(){
  sed -n "$(( $1 + 1 )),$2p" "$LOG" | grep '^\[perf\]' | python3 -c "
import sys,re,statistics
r=[dict(re.findall(r'(\w+)=([\d.]+)',l)) for l in sys.stdin]
if not r: print('fps=0 build_avg=- build_max=- gap_max=-'); sys.exit()
f=[float(x['frames']) for x in r]; a=[float(x['build_avg_ms']) for x in r]
m=[float(x['build_max_ms']) for x in r]; g=[float(x['gap_max_ms']) for x in r]
print('fps=%.0f build_avg=%.2f build_max=%.1f gap_max=%.0f' % (statistics.median(f), statistics.mean(a), max(m), max(g)))
"; }
cpu(){ top -l 3 -s 1 -pid $P -stats cpu 2>/dev/null | tail -1 | tr -d ' '; }
phase(){ # mode -> stats line
  local m0; m0=$(mark); ( "$OUT/drive" "$CX" "$CY" "$1" 4 & ); local c; c=$(cpu); sleep 1.6
  echo "$(stats "$m0" "$(mark)") cpu=$c"
}
RSS0=$(ps -o rss= -p $P | tr -d ' ')
m0=$(mark); CPUI=$(cpu); IDLE="$(stats "$m0" "$(mark)") cpu=$CPUI"
PAN=$(phase pan)
ZOOM=$(phase zoom)
osascript -e "tell application \"System Events\" to tell (first process whose unix id is $P) to set frontmost to true" \
  -e 'delay 0.3' \
  -e "tell application \"System Events\" to tell (first process whose unix id is $P) to keystroke \"1\" using command down" >/dev/null 2>&1
sleep 1.5
NEAR=$(phase pan)
RSS1=$(ps -o rss= -p $P | tr -d ' ')
screencapture -x -o -l "$W" "$OUT/$L.png" 2>/dev/null
kill $P 2>/dev/null; wait $P 2>/dev/null
python3 -c "print('$L | $SPEC | window_s=%.1f | rss_mb=%d→%d' % ($T1-$T0, $RSS0/1024, $RSS1/1024))"
echo "  idle:     $IDLE"
echo "  pan@fit:  $PAN"
echo "  zoom:     $ZOOM"
echo "  pan@100%: $NEAR"
echo "  (first gap after a pause is the pause itself, not a hitch)"
