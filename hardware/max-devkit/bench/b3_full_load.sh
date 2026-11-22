#!/usr/bin/env bash
# B3: full-mode power and heat. Loads every CPU core (and the RTL-SDR if present),
# logging temperatures and CPU frequency every 5 s.
#   bench/b3_full_load.sh [--meter-log meter.csv] [SECONDS=3600]
# Pass: average <= 6 W, and no throttling (each core cluster stays at its top frequency).
. "$(dirname "$0")/lib.sh"
parse_common "$@"
DUR=${ARGS[0]:-3600}
LOG="$RESULTS_DIR/b3_thermal-$(date -u +%Y%m%dT%H%M%SZ).csv"

pids=()
stress-ng --cpu 0 --cpu-method matrixprod --timeout "${DUR}s" --quiet & pids+=($!)
if command -v rtl_433 >/dev/null && lsusb 2>/dev/null | grep -q 0bda:2838; then
  timeout "$DUR" rtl_433 -F json >/dev/null 2>&1 & pids+=($!)
fi

start=$(now)
pols=""
for p in /sys/devices/system/cpu/cpufreq/policy*; do pols="$pols,${p##*/}"; done
echo "t,max_temp_c$pols" >"$LOG"
end_at=$(python3 -c "print($start + $DUR)")
while python3 -c "import sys,time; sys.exit(0 if time.time() < $end_at else 1)"; do
  t=$(python3 -c "import time; print(round(time.time() - $start))")
  temp=$(cat /sys/class/thermal/thermal_zone*/temp 2>/dev/null | sort -n | tail -1)
  freqs=$(for p in /sys/devices/system/cpu/cpufreq/policy*; do cat "$p/scaling_cur_freq"; done | paste -sd,)
  echo "$t,$(python3 -c "print(${temp:-0}/1000)"),$freqs" >>"$LOG"
  sleep 5
done
end=$(now)
for p in "${pids[@]}"; do wait "$p" 2>/dev/null || true; done

w=$(avg_watts "$start" "$end")
# Pi firmware's own flags: under-voltage, frequency capped or throttled since boot.
thr=$(vcgencmd get_throttled 2>/dev/null | cut -d= -f2 || true)
fields=$(python3 - "$LOG" "$w" "${thr:-null}" <<'EOF'
import csv, glob, json, os, sys
log, w, thr = sys.argv[1], sys.argv[2], sys.argv[3]
fw_flags = None if thr == "null" else int(thr, 16)
fw_ok = fw_flags is None or (fw_flags & 0x70000) == 0
rows = list(csv.reader(open(log)))
head, data = rows[0], rows[1:]
pols = head[2:]
maxf = {p: int(open(f"/sys/devices/system/cpu/cpufreq/{p}/cpuinfo_max_freq").read()) for p in pols}
# Skip the first minute (ramp-up); throttled = any sample below 95% of that cluster's top frequency.
late = [r for r in data if int(r[0]) >= 60]
throttled = {p: sum(1 for r in late if int(r[2 + i]) < 0.95 * maxf[p]) for i, p in enumerate(pols)}
max_temp = max(float(r[1]) for r in data) if data else None
avg_w = None if w == "null" else float(w)
print(json.dumps({
    "seconds": int(data[-1][0]) if data else 0, "max_temp_c": max_temp,
    "throttled_samples": throttled, "avg_w": avg_w, "thermal_log": os.path.basename(log),
    "pi_throttled_flags": thr,
    "pass": (avg_w is not None and avg_w <= 6) and all(v == 0 for v in throttled.values()) and fw_ok,
    "pass_rule": "average <= 6 W, no throttled samples after the first minute, no under-voltage/cap/throttle flag",
}))
EOF
)
write_result b3_full_load "$fields"
