# Entry lookup investigation, 2026-12-29

Scope: one read-only investigation on grouchly for order
`o-hone-chat-1796498598881-r-s-m-p2`. No radio, bridge, node, or chain state
was changed.

The local node at 127.0.0.1:4242 returned 404 for an all-zero hash at
`/api/entry/<hash>` and returned `unknown` for the same hash at
`/api/entry/<hash>/status`. This negative control does not establish the
outcome for any accepted entry. `/api/latest` reported finalized epoch 513555.
The active service was `hone-natoshisakamoto`, running
`/mnt/nvme-storage/hone-bin/hone-node`. A request for
`/api/explorer/transactions?limit=2` timed out after five seconds.

Source inspected: grouchly's Hone checkout at
`b84282aa0b41c693dc38b32160a631dd29d458f8`. Its running binary has not been
matched to this revision. In `rust/hone-node/src/api.rs`, the entry route scans
`txglobal:` and matches a hash prefix. Despite the handler comment saying any
entry, `chain.rs` builds that index in `index_tx_history` only for the listed
balance-affecting entry variants; it returns without indexing other variants.
An unindexed entry will therefore return 404 under this implementation even
if committed. A submission response of `accepted: true` reports `pending`, not
final commitment. The separate status endpoint checks recorded outcomes,
persisted applied entries, and pending pool state, returning `unknown` if none
is found.

This is a plausible explanation, not a diagnosis of the reported hashes: no
actual accepted hash, entry type, status, nebra response, or running binary
revision was verified. Test a specific reported hash on both nodes with the
status endpoint and compare its type and finalized state with the deployed
source before concluding why it returned 404. Prefix lookup also does not
establish full-hash identity, so corroborate any returned record.
