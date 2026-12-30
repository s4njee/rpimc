#!/usr/bin/env bash
# Run the UI frame benchmark on the Pi and check it against plan.md's budget
# (section 7: >= 55 fps, p99 <= 34 ms navigating 1,500 movies at 4K output).
#
#   tools/bench.sh                      # 1,500 synthetic cards, 15 s, zig-zag
#   tools/bench.sh --cards 300 --mode v --seconds 10 --label scroll
#
# Starts rpimc on the Pi with the benchmark in the page's query string,
# waits for the result line in its log, stops it, and exits non-zero if the
# budget is missed. A running rpimc.service is stopped for the run and
# started again after. Results are appended to results/bench.jsonl.
set -euo pipefail
cd "$(dirname "$0")/.."

host=${PI:-neo.local}
cards=1500
seconds=15
mode=nav
label=bench
min_fps=${MIN_FPS:-55}
max_p99=${MAX_P99_MS:-34}
while (($#)); do
  case $1 in
    --cards) cards=$2; shift ;;
    --seconds) seconds=$2; shift ;;
    --mode) mode=$2; shift ;;
    --label) label=$2; shift ;;
    *) echo "usage: $0 [--cards N] [--seconds S] [--mode nav|h|v|idle] [--label L]" >&2; exit 2 ;;
  esac
  shift
done

if ssh "$host" 'pgrep -f "[b]in/rpimc" >/dev/null && ! systemctl is-active --quiet rpimc.service'; then
  echo "bench: rpimc is already running on $host outside the service; stop it first" >&2
  exit 1
fi
service_was_active=0
if ssh "$host" 'systemctl is-active --quiet rpimc.service'; then
  service_was_active=1
  ssh "$host" 'sudo systemctl stop rpimc.service'
fi
restore() {
  # The service can't take the display or the port until this copy is gone.
  ssh "$host" 'pkill -TERM -f "[b]in/rpimc --ui-query" || true
    for _ in $(seq 50); do pgrep -f "[b]in/rpimc --ui-query" >/dev/null || break; sleep 0.2; done'
  [[ $service_was_active == 1 ]] && ssh "$host" 'sudo systemctl start rpimc.service'
  return 0
}
trap restore EXIT

query="?bench&fake=$cards&seconds=$seconds&mode=$mode&label=$label"
deadline=$((seconds + 60))
echo "bench: $host, $cards cards, $seconds s, mode $mode"
result=$(ssh "$host" "cd rpimc && rm -f /tmp/rpimc-bench.log &&
  (setsid timeout -s TERM $deadline bin/rpimc --ui-query '$query' serve > /tmp/rpimc-bench.log 2>&1 < /dev/null &) &&
  timeout $deadline sh -c 'until grep -q \"bench:\" /tmp/rpimc-bench.log 2>/dev/null; do sleep 1; done' &&
  sed 's/\x1b\[[0-9;]*m//g' /tmp/rpimc-bench.log | grep -a 'bench:' | tail -1 | sed 's/.*bench: //'") || {
  echo "bench: no result within ${deadline}s; log on $host: /tmp/rpimc-bench.log" >&2
  exit 1
}

mkdir -p results
printf '%s\n' "$result" >> results/bench.jsonl
python3 - "$result" "$min_fps" "$max_p99" <<'EOF'
import json, sys
r = json.loads(sys.argv[1])
min_fps, max_p99 = float(sys.argv[2]), float(sys.argv[3])
print(f"  {r['viewport']}  {r['cards']} cards in the page  {r['frames']} frames")
print(f"  fps {r['fps']}  p50 {r['p50_ms']} ms  p95 {r['p95_ms']} ms  p99 {r['p99_ms']} ms  max {r['max_ms']} ms")
print(f"  {r['missed_1']} frames missed a refresh, {r['over_50ms']} over 50 ms")
failures = []
if r['fps'] < min_fps:
    failures.append(f"fps {r['fps']} < {min_fps}")
if r['p99_ms'] > max_p99:
    failures.append(f"p99 {r['p99_ms']} ms > {max_p99} ms")
print("FAIL: " + "; ".join(failures) if failures else "PASS")
sys.exit(1 if failures else 0)
EOF
