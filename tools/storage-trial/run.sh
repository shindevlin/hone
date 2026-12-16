#!/bin/sh
# Storage trial on a throwaway chain. Linux, needs bwrap and python3-cryptography.
#   run.sh <empty work dir> [windows]
# Builds the node from a copy of this tree with 2 s epochs and the storage gate on, then runs
# rig.py in a box with no network at all: it cannot reach a live node, and no live node can reach
# it. Nothing outside the work dir is written.
set -e
SRC=$(cd "$(dirname "$0")/../.." && pwd); W=$(realpath "$1"); N=${2:-30}
mkdir -p "$W/src" "$W/run"
cp -r "$SRC/rust" "$SRC/tests" "$W/src/"
for x in website hone-manifest.json; do [ -e "$SRC/$x" ] && cp -r "$SRC/$x" "$W/src/"; done
cd "$W/src/rust/hone-node"
sed -i 's/STORAGE_USEFUL_EPOCH: u64 = u64::MAX/STORAGE_USEFUL_EPOCH: u64 = 373_200/; s/pub const EPOCH_MS: u64 = 30_000/pub const EPOCH_MS: u64 = 2_000/' crates/hone-types/src/lib.rs
sed -i 's/^const EPOCH_MS: u64 = 30_000/const EPOCH_MS: u64 = 2_000/' src/clock.rs
sed -i 's|saturating_sub(gossip_genesis_ts) / 30_000|saturating_sub(gossip_genesis_ts) / 2_000|' src/main.rs
sed -i 's/CLOCK_BOOTSTRAP_GRACE_END_EPOCH: u64 = 250_000/CLOCK_BOOTSTRAP_GRACE_END_EPOCH: u64 = 999_999/' crates/hone-types/src/lib.rs
sed -i 's|read_to_string("/etc/machine-id")|read_to_string(std::env::var("TRIAL_MACHINE_ID").unwrap_or_default())|' src/hardware.rs
grep -q TRIAL_MACHINE_ID src/hardware.rs; grep -q 'STORAGE_USEFUL_EPOCH: u64 = 373_200' crates/hone-types/src/lib.rs
CARGO_TARGET_DIR=${CARGO_TARGET_DIR:-$W/target} cargo build -j8 --bin hone-node
BIN=${CARGO_TARGET_DIR:-$W/target}/debug/hone-node; cp "$BIN" "$W/hone-node"
cp "$SRC/tools/storage-trial/rig.py" "$W/rig.py"
bwrap --ro-bind / / --dev /dev --proc /proc --tmpfs /tmp --tmpfs "$HOME" --bind "$W" "$W" \
  --unshare-net --unshare-user --unshare-pid --die-with-parent \
  python3 "$W/rig.py" "$W/hone-node" "$W/run" "$N"
