# Deterministic Inference Conformance Contract V1

Status: branch-only proposal, default OFF. This defines commitments and comparison rules; it does not run or download a model and does not alter chain state.

## Contract surface

The contract root commits to the chain and version; runtime, model manifest, tokenizer, weights, and complete content-bundle SHA-256 hashes; backend and execution-profile identifiers; canonical input/output encodings; reference input/output commitments; and either an exact-output profile or a fixed-point maximum-absolute-delta profile.

Strict comparison requires byte-for-byte equality. Tolerance comparison accepts only a canonical length-prefixed vector of signed big-endian i64 fixed-point values and deterministically returns the first component outside the bound. A verifier cannot substitute uncommitted bytes: both reference and observation hashes are recomputed before comparison. Contract, input, backend, and execution-profile mismatches are distinct outcomes.

Activation is a separate future-epoch envelope binding chain, protocol version, contract root, authority-policy root, nonce, and expiry. `InferenceConformanceV1Gate::OFF` has no activation epoch; this branch does not connect the proposal to runtime or consensus dispatch.

## Empirical vectors the coordinated gate must supply

The contract cannot establish that a tolerance is scientifically safe. Before activation, the gate must publish raw vectors for every supported hardware/backend combination:

1. Exact artifact files and all five hashes, with byte-for-byte retrieval checks.
2. CPU architecture, instruction set, operating system, compiler/runtime version, thread count, math-library implementation, accelerator model/driver, and backend/profile ID.
3. Canonical input bytes and hash for each vector, including empty, maximum-length, Unicode normalization, invalid-input rejection, boundary tokenization, and adversarial prompt cases.
4. Canonical raw output bytes and hash from repeated cold and warm runs on every machine.
5. At least 100 repeated executions per vector per profile to expose nondeterminism, scheduling effects, and thermal/driver drift.
6. Cross-machine component deltas for tolerant fixed-point vectors: raw per-index values, maximum delta, distribution, and first-mismatch index. Do not publish only a pass/fail verdict.
7. Strict-profile negative controls showing that one-bit runtime, tokenizer, weights, manifest, content, input, backend, and profile changes produce a different contract or mismatch.
8. Tolerance-boundary controls at `max_delta - 1`, `max_delta`, and `max_delta + 1`, including i64 minimum/maximum overflow-adjacent values and malformed/truncated vectors.
9. Restart, replay, and mixed-version overlap vectors proving old epochs remain interpreted by their original profile and an activation cannot relabel history.
10. Independent reproduction by at least two machines, plus the three-clock lag/partition gate, before selecting an activation epoch.

## Decisions still required

- Which inference tasks, if any, may use tolerance rather than strict equality.
- The fixed-point scale and evidence-derived maximum delta for each execution profile.
- The typed authority policy that may schedule or retire a contract.
- How reference outputs are generated, independently reproduced, challenged, and replaced.
- Whether mismatches reject rewards, trigger re-verification, or produce slashable evidence. This proposal records a deterministic mismatch outcome but deliberately does not assign economics.

Any activation or economic consequence needs Shin and the coordinated gate. Nothing in this branch is shipped or active.
