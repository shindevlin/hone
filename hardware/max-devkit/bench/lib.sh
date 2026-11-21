# shellcheck shell=bash
# Shared helpers for the bench scripts. Source it: . "$(dirname "$0")/lib.sh"
set -euo pipefail

BENCH_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
RESULTS_DIR="${RESULTS_DIR:-$BENCH_DIR/../results}"
mkdir -p "$RESULTS_DIR"

now() { date +%s.%N; }

# Pull --meter-log PATH out of the arguments into METER_LOG; the rest stays in ARGS.
METER_LOG=""
ARGS=()
parse_common() {
  while (($#)); do
    case "$1" in
      --meter-log) METER_LOG="$2"; shift 2 ;;
      *) ARGS+=("$1"); shift ;;
    esac
  done
}

# Average watts from the meter log between two epoch times, or "null" without a log.
avg_watts() { # start end
  if [[ -n "$METER_LOG" ]]; then python3 "$BENCH_DIR/power_avg.py" "$METER_LOG" "$1" "$2"; else echo null; fi
}

# write_result TEST_ID JSON_FIELDS  (JSON_FIELDS is a JSON object with the test's numbers)
write_result() {
  local id=$1 fields=$2 out
  out="$RESULTS_DIR/${id}-$(date -u +%Y%m%dT%H%M%SZ).json"
  jq -n --arg id "$id" \
        --arg commit "$(git -C "$BENCH_DIR" rev-parse --short HEAD 2>/dev/null || echo unknown)" \
        --arg kernel "$(uname -r)" \
        --arg board "$(tr -d '\0' </proc/device-tree/model 2>/dev/null || hostname)" \
        --arg at "$(date -u +%FT%TZ)" \
        --argjson fields "$fields" \
        '{test:$id, commit:$commit, kernel:$kernel, board:$board, at:$at} + $fields' >"$out"
  echo "result: $out"
  cat "$out"
}
