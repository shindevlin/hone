# EpochCommitmentV1 primitive report

Status: branch-only proposal; needs Shin + full gate; not shipped.

Base: `07ed9d391fd718475d6b2219e1196178c907ed58`

## Implemented scope

- Fixed binary `EpochCommitmentV1` encoding with big-endian fixed-width integers and a length-framed UTF-8 chain ID.
- Domain-separated commitment digest and signing message. No key loading or signing occurs in this change.
- Roots for accounts, balances, stakes and explicitly allowlisted consensus metadata.
- Recursive canonical JSON encoding for accounts, preventing JSON object insertion order from changing the account root.
- Bytewise-sorted, length-framed key/value Merkle leaves; ordered-entry leaves bind their index and byte length.
- Explicit balance/stake totals and recycle, cumulative recycle, treasury and testnet reserve fields.
- Fixed cross-machine test vectors and divergence/insertion-order tests.

There is no clock integration, vote handling, certificate persistence, activation parameter, state write, deployment or live-node access in this branch.

## Metadata review

V1 includes the explicitly enumerated consensus families in
`CONSENSUS_META_PREFIXES_V1` and exact keys in `CONSENSUS_META_KEYS_V1`.
The exhaustive source classification and remaining blockers are recorded in
`CF_META_CLASSIFICATION_AND_TREASURY_AUDIT_2026-08-01.md`.

The schema is fail-closed: a new metadata family is excluded until reviewed and added in a protocol version. This prevents CF_META from accidentally binding machine-local state.

Explicitly excluded local or secret-bearing examples include `monitor:`, `clock_uptime:`, `last_seal_ts`, `matrix:`, `tor:`, `i2p:`, `api_key:` and caches/peer observations. The test suite locks representative exclusions.

The audit classified every statically identifiable family, but dynamically
constructed keys still require a typed registry or CI enforcement. Several
mixed-trust transitions remain activation blockers.

## Gate obligations

1. Run the fixed vectors unchanged on x86_64 and aarch64 and compare raw bytes.
2. Build equivalent stores in different insertion orders and compare all roots and the complete encoding.
3. Mutate each account role, balance, stake, allowed metadata value, reserve and supply counter and prove the digest changes.
4. Confirm all excluded local keys can vary without changing the digest.
5. Complete the metadata-family classification before wiring the primitive into clock consensus.

The existing `finalize::compute_state_root` is not used.
