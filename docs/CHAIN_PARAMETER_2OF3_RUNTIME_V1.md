# Chain parameter 2-of-3 runtime v1

Status: branch-only, default OFF, not activated or deployed.

`ChainParameterSetV2` carries a typed proposal and two or more embedded public
Ed25519 approvals. The signed bytes bind the chain ID, action, parameter key and
value, governance nonce, submission epoch, and the deterministic three-member
council root. Council identities and posting public keys are read from chain
state; no key material is generated or handled.

The gate is `chain_param:chain_parameter_v2_epoch`. An absent or zero value is
OFF and preserves legacy behavior and serialization. At and after an explicitly
configured activation epoch:

- legacy `ChainParameterSet` is rejected by transaction validation and direct
  state-machine application;
- two distinct approvals from the three-member registry are mandatory;
- approvals from outsiders, duplicate identities, mutated fields, premature
  submission, digests, and governance nonces are rejected;
- parameter value, accepted outcome, and consumed nonce are written in one
  RocksDB batch; and
- persisted digest and nonce markers reject replay after restart.

The HTTP submission route is `POST /api/chain/set-param-v2`. It cannot operate
while the gate is OFF. Gate activation and any migration remain Shin + gate
decisions and are intentionally outside this branch.

## Verification

- `cargo +1.92.0 check -p hone-node`: pass.
- `cargo +1.92.0 test -p hone-node chain_param_v2::tests --bin hone-node`:
  11 passed, 0 failed.

Local builds are diagnostic only and are not deployable artifacts.
