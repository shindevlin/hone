#!/usr/bin/env bash
# B1: suspend-to-RAM power and wake time.
#   sudo bench/b1_suspend.sh [--meter-log meter.csv] [CYCLES=5] [SLEEP_S=60]
# Pass: suspended <= 0.25 W (board), wake to userspace <= 1.5 s.
. "$(dirname "$0")/lib.sh"
parse_common "$@"
CYCLES=${ARGS[0]:-5}
SLEEP_S=${ARGS[1]:-60}
command -v rtcwake >/dev/null || { echo "rtcwake missing (util-linux)" >&2; exit 1; }

wakes=() watts=()
for ((i = 1; i <= CYCLES; i++)); do
  sync
  start=$(now)
  rtcwake -m mem -s "$SLEEP_S" >/dev/null
  back=$(now)
  wake=$(python3 -c "print(round($back - ($start + $SLEEP_S), 3))")
  w=$(avg_watts "$(python3 -c "print($start + 3)")" "$(python3 -c "print($start + $SLEEP_S - 2)")")
  echo "cycle $i: wake ${wake}s, suspended ${w} W"
  wakes+=("$wake") watts+=("$w")
  sleep 10
done

fields=$(python3 - "${wakes[*]}" "${watts[*]}" <<'EOF'
import json, sys
wakes = [float(x) for x in sys.argv[1].split()]
watts = [float(x) for x in sys.argv[2].split() if x != "null"]
avg_w = round(sum(watts) / len(watts), 4) if watts else None
worst_wake = max(wakes)
print(json.dumps({
    "wake_s": wakes, "worst_wake_s": worst_wake,
    "suspended_w": avg_w,
    "pass": (worst_wake <= 1.5) and (avg_w is not None and avg_w <= 0.25),
    "pass_rule": "suspended <= 0.25 W and every wake <= 1.5 s",
}))
EOF
)
write_result b1_suspend "$fields"
