#!/usr/bin/env bash
set -euo pipefail

if (($# != 0)); then
  echo "usage: $0" >&2
  echo "the harness accepts no data directory, node URL, wallet, or network arguments" >&2
  exit 64
fi

repo_dir="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
export HONE_ISOLATED=true
export HONE_CHAIN_ID=hone-finality-v1-fixture

cd "${repo_dir}/rust"
cargo +1.92.0 test -p hone-node \
  epoch_producer_v1::tests::divergence_harness_raw_output_and_per_digest_threshold \
  -- --exact --nocapture
