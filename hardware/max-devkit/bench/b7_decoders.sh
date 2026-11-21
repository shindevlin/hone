#!/usr/bin/env bash
# B7: SDR decoders time-sharing one RTL-SDR. Runs each decoder in turn for SLICE seconds,
# for ROUNDS rounds, and measures whole-system CPU busy during each slice.
#   bench/b7_decoders.sh [SLICE_S=120] [ROUNDS=5]
# Override a decoder's command with RTL433_CMD, READSB_CMD or AIS_CMD.
# Pass: CPU <= 25% averaged over the whole run. Output line counts are reported too.
. "$(dirname "$0")/lib.sh"
parse_common "$@"
SLICE=${ARGS[0]:-120}
ROUNDS=${ARGS[1]:-5}
OUT="$RESULTS_DIR/b7_out-$(date -u +%Y%m%dT%H%M%SZ)"
mkdir -p "$OUT/readsb"

RTL433_CMD=${RTL433_CMD:-"rtl_433 -F json"}
READSB_CMD=${READSB_CMD:-"readsb --device-type rtlsdr --quiet --write-json $OUT/readsb"}
AIS_CMD=${AIS_CMD:-"AIS-catcher"}

cpu_sample() { awk '/^cpu /{print $2+$3+$4+$7+$8, $2+$3+$4+$5+$6+$7+$8}' /proc/stat; }

declare -A busy_sum=() count=() lines=()
for ((r = 1; r <= ROUNDS; r++)); do
  for name in rtl_433 readsb ais; do
    case $name in
      rtl_433) cmd=$RTL433_CMD ;; readsb) cmd=$READSB_CMD ;; ais) cmd=$AIS_CMD ;;
    esac
    read -r b0 t0 < <(cpu_sample)
    # word splitting of $cmd is intended
    # shellcheck disable=SC2086
    timeout "$SLICE" $cmd >>"$OUT/$name.log" 2>&1 || true
    read -r b1 t1 < <(cpu_sample)
    pct=$(python3 -c "print(round(100 * ($b1 - $b0) / max(1, $t1 - $t0), 2))")
    busy_sum[$name]=$(python3 -c "print(${busy_sum[$name]:-0} + $pct)")
    count[$name]=$((${count[$name]:-0} + 1))
    echo "round $r $name: ${pct}% CPU"
    sleep 2 # let the dongle be released
  done
done
for name in rtl_433 readsb ais; do lines[$name]=$(wc -l <"$OUT/$name.log" 2>/dev/null || echo 0); done

fields=$(python3 - <<EOF
import json
avg = {n: round(s / c, 2) for n, s, c in [
    ("rtl_433", ${busy_sum[rtl_433]}, ${count[rtl_433]}),
    ("readsb", ${busy_sum[readsb]}, ${count[readsb]}),
    ("ais", ${busy_sum[ais]}, ${count[ais]})]}
out = {"rtl_433": ${lines[rtl_433]}, "readsb": ${lines[readsb]}, "ais": ${lines[ais]}}
overall = round(sum(avg.values()) / len(avg), 2)
print(json.dumps({
    "slice_s": $SLICE, "rounds": $ROUNDS, "cpu_pct_by_decoder": avg, "cpu_pct_overall": overall,
    "output_lines": out,
    "pass": overall <= 25,
    "pass_rule": "overall CPU <= 25% (output lines are informational: inland there may be no AIS traffic)",
}))
EOF
)
write_result b7_decoders "$fields"
