#!/usr/bin/env bash
set -euo pipefail
SCRIPT=${1:-"$(dirname "$0")/run3clock.sh"}

grep -q 'set -euo pipefail' "$SCRIPT"
grep -q 'trap cleanup EXIT INT TERM' "$SCRIPT"
grep -q 'tc qdisc add dev "$nv" root netem' "$SCRIPT"
grep -q 'ip netns exec' "$SCRIPT"
grep -q 'raw_output_complete=true' "$SCRIPT"

# Safety contract: no broad process kill, no caller-selected qdisc interface,
# no live/default HONE data directory, and no verdict words in emitted output.
! grep -Eq 'pkill|killall|tc qdisc (add|replace|change) dev \$\{' "$SCRIPT"
! grep -Eq 'CONVERGED|FORKED|PASS|FAIL' "$SCRIPT"
! grep -Eq '\.hone(-|/|$)' "$SCRIPT"

bash -n "$SCRIPT"
echo "run3clock_static_checks=passed"
