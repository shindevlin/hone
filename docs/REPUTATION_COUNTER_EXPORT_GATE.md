# Reputation counter export gate

These tools capture diagnostic evidence from a **stopped, disposable** node database. They never
connect to another host or node and the exporter opens RocksDB read-only.

`epoch_node_seal:{epoch}:{node}` is locally observed state, not an agreed/finalized consensus
artifact. Consequently, matching exports are useful determinism evidence, but cannot by themselves
prove that late or differently propagated seals were agreed by the cohort. Differences are evidence
of divergent local observations; the comparator deliberately emits raw deltas and no verdict.

Build locally for testing only (a local build is not a deployable artifact):

```text
cargo +1.92.0 build -p hone-node --no-default-features \
  --bin export-reputation-counters --bin compare-reputation-counters
```

After shutting down and preserving a disposable gate worker's database, export one file per machine:

```text
export-reputation-counters STOPPED_DISPOSABLE_DB START_EPOCH END_EPOCH machine.json
```

The exporter refuses a missing database or an existing output path. RocksDB locking also prevents it
from opening a database held by a running process. Copy the two public-only JSON exports to an offline
comparison location, then run:

```text
compare-reputation-counters x86_64.json aarch64.json raw-delta.json
```

The canonical format orders attendance by node and seal-presence records by `(epoch, node)`. The
export contains no seal payload, signature, transaction body, credential, key material, or automatic
pass/fail field.
