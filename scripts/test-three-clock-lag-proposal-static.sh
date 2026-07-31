#!/usr/bin/env bash
set -euo pipefail

ROOT=${1:-"$(cd "$(dirname "$0")/.." && pwd)"}
DOC="$ROOT/docs/gates/THREE_CLOCK_CROSS_MACHINE_LAG_PROPOSAL.md"
ENV_EXAMPLE="$ROOT/scripts/three-clock-lag-gate.env.example"

test -f "$DOC"
test -f "$ENV_EXAMPLE"

grep -q 'raw-numbers/no-verdict' "$DOC"
grep -q 'disposable runner' "$DOC"
grep -q 'device_attend_sha256' "$DOC"
grep -q 'Shin plus the gate' "$DOC"
grep -q 'broad process killing is banned' "$DOC"
grep -q 'masked secret channel' "$DOC"

# The shareable contract contains references only, never key/seed/password values.
! grep -Eqi '(^|_)(private_key|posting_key|seed|wallet_password)=' "$ENV_EXAMPLE"
grep -q '^HONE_GATE_RUNNER_A_SECRET_REF=' "$ENV_EXAMPLE"

# Proposal and manifest must not name known live accounts or the live chain binary.
! grep -Eqi 'natoshisakamoto|shindevlin|\bjosh\b|1cd00598c' "$ENV_EXAMPLE"

# Preserve the reporting boundary: raw records, not automated conclusions.
! grep -Eq '"(verdict|result)"[[:space:]]*:' "$DOC"

bash -n "$0"
echo 'three_clock_lag_proposal_static_checks=passed'
