# T1 offline account-key history scanner

Status: proposal only. Needs Shin review; it has not been run against any live or copied chain.

## Purpose

`hone-account-key-history` reconstructs public account-key changes from a specifically supplied,
offline RocksDB copy. It opens RocksDB read-only, scans the `blocks` column family in big-endian
height order, decodes sealed `Block` records, and considers only `AccountCreate` and
`AccountUpdateKey` entries for explicitly named accounts.

It emits JSON Lines containing exactly: account, role, old/new public-key fingerprints (first eight
public hex characters or `EMPTY`), RocksDB block height, entry epoch, entry type, and the public
entry hash. It cannot emit signatures, signed-by fields, transaction bodies, complete public keys,
wallet paths, passwords, seeds, or private keys because those fields do not exist in its output type.

## Offline procedure for Shin

1. Stop writing to the source before making a copy, or use a valid RocksDB checkpoint. Never point
   this scanner at a running node database.
2. Place the copy on an offline analysis box. Do not place wallet or secret-store directories beside
   it or pass them to this tool.
3. From `rust/`, build or run the branch-only diagnostic locally:

       cargo +1.92.0 run -p hone-account-key-history -- \
         --chain /explicit/path/to/offline/rocksdb-copy \
         --account josh --account natoshi --account shindevlin

4. Preserve the JSON Lines as public audit evidence. Compare the last row per account/role with the
   approved public fingerprints. Do not use this tool to submit corrections.

There is intentionally no environment-variable lookup, inferred data directory, network access, or
default chain path.

## Interpretation

`block_height` is the big-endian RocksDB block key. `epoch` is the epoch carried by the ledger entry.
`public_entry_hash` is `LedgerEntry::hash()`, the chain's public entry identifier; this chain format
does not wrap the entry in a separate transaction object or store a distinct transaction hash in a
sealed block.

Malformed non-ledger JSON entries are ignored. A malformed sealed block or missing
`ledger_entries` array aborts the scan with its public height so partial evidence is not silently
presented as complete.
