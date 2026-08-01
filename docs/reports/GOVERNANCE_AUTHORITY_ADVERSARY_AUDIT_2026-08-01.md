---
title: Governance authority adversary audit for finality activation
date: 2026-08-01
status: characterization only, branch-only, not shipped
base: 07ed9d391fd718475d6b2219e1196178c907ed58
---

# Conclusion

The authenticated governance paths do not currently enforce true 2-of-3 council
authorization. They must not be reused unchanged to schedule or cancel finality
v1. Eight local characterization tests reproduce the concrete bypasses below.

# Reproduced broken assumptions

## Direct `ChainParameterSet`

1. One council member can schedule any parameter change. There is no second or
   third council approval.
2. Its canonical signature commits only to chain ID, key, and value. It omits
   `signed_by`, epoch, nonce/action ID, expiry, and release epoch.
3. The same valid signature can be replayed with a different epoch, creating
   multiple pending changes.
4. Pending keys are `pending_param:{release_epoch}:{key}`. Two valid submissions
   for the same key and release epoch overwrite one another; arrival order chooses
   the stored action.
5. `Chain::apply_entry(ChainParameterSet)` immediately writes the parameter with
   no signature, council, or timelock check. This is intentional for the current
   drain path, but makes `apply_entry` an unsafe authority boundary.
6. `ChainParameterSet` is absent from the generic stale-entry epoch extractor and
   has no nonce. `epoch + 2` is also unchecked for overflow.

## Proposal/vote/finalize path

7. Proposal passage means any two staked accounts voting yes—not two of the
   three governance council identities. Two separately keyed low-stake accounts
   reproduced a passing parameter action.
8. Vote weights are one per account regardless of stake. The path therefore
   assumes account admission is Sybil-resistant, which is not an authorization
   property suitable for finality activation.
9. `GovernanceFinalize` is rejected by external transaction validation, but its
   public `apply_entry` arm trusts caller-supplied outcome and vote counts. It does
   not verify the deadline, recount vote records, check council membership, or
   authenticate `signed_by`. A direct early finalize executed a parameter action.
10. Automatic finalization trusts mutable `yes_votes`/`no_votes` counters in the
    proposal record rather than deriving counts from canonical vote records.
11. Proposal actions can add/remove council members without maintaining a minimum
    size, key validity, uniqueness normalization, or a frozen council snapshot.
    An empty stored council remains empty; malformed/missing JSON silently restores
    bootstrap defaults. Neither behavior is a safe authority transition.
12. Proposal action names, IDs, target keys, voting window bounds, and action-value
    schemas are insufficiently constrained for a consensus activation authority.

## Canonical bytes and API shape

13. Governance proposal/vote entries use the generic canonical form, which
    serializes the full entry including its optional embedded `signature` field.
    The HTTP routes put the submitted signature into that field and also pass it
    externally to validation. A signature made over the unsigned entry therefore
    changes its own canonical message when shaped by the API and fails validation.
14. JSON-string-inside-JSON canonicalization is unsuitable as a permanent
    cross-language consensus authorization encoding.

# Concrete vectors in the branch

- Same parameter key/value, different signer and epoch → identical signing bytes.
- One Shindevlin signature → pending finality activation record.
- Same signature at epochs 1 and 2 → pending records at epochs 3 and 4.
- Shindevlin and Josh submissions for one release/key → Josh value overwrites.
- Outsider direct apply → immediate critical parameter mutation.
- Outsider direct finalize before deadline with invented 2/0 count → action runs.
- Alice and Bob, neither in council, each stake one unit and vote → proposal passes.
- API-shaped embedded vote signature → canonical bytes change and validation fails.

# Required v1 authority design

Use a typed, domain-separated `GovernanceCouncilActionV1`, not either legacy path:

```text
domain = HONE_GOVERNANCE_COUNCIL_ACTION_V1
chain_id
protocol_version
action_id
action_kind = finality_schedule | finality_cancel | council_change
council_snapshot_epoch
council_snapshot_root
created_epoch
not_before_epoch
expires_epoch
exact typed action payload
```

For finality scheduling, the payload must bind `S`, `A`, legacy anchor block/hash,
expected pre-activation commitment, validator snapshot, bridge-root rules, and
cancellation cutoff. Cancellation must bind the scheduled action ID and cannot
alter unrelated fields.

Authorization requirements:

- Every counted signer is a distinct identity from the frozen three-member council snapshot.
- At least two valid signatures (true 2-of-3); duplicate identities never count.
- Registry/account key lookup from the frozen snapshot, never wire-supplied keys.
- Fixed binary canonical bytes; signatures are outside the signed payload.
- Unique action ID/nonce consumed exactly once, with bounded validity epochs.
- Deterministic signer ordering and signature verification on every replay.
- Council changes require the old snapshot's 2-of-3 and take effect only after a
  delay. They cannot authorize themselves. Enforce the intended council-size and
  recovery invariants explicitly.

# Apply and persistence requirements

- Do not expose an unchecked public apply arm for authoritative governance.
- Separate verified action admission from deterministic replay application. The
  replayable chain fact must carry the typed payload, snapshot root, and signatures.
- Recompute authorization from that fact during replay; do not trust cached counters.
- Key pending records by action ID. Maintain a separate protected-target index and
  reject conflicts rather than overwrite them.
- Scheduling and cancellation must be ordered chain facts. Local API acceptance is
  never authority.
- At the v1 authority activation epoch, reject finality-critical keys through legacy
  `ChainParameterSet` and legacy proposal actions. Preserve pre-activation history;
  do not reinterpret or rewrite it.
- The HTTP API should accept an unsigned typed payload plus a signer/signature array,
  render the exact canonical bytes for offline signing, and return the action ID.

# Compatibility and migration gate

1. Introduce the typed path dormant and prove feature-OFF produces identical bytes,
   state, pending records, and API behavior.
2. Freeze the initial council snapshot from an explicitly approved legacy chain fact.
3. Require a future authority cutover epoch. Before it, legacy behavior remains
   readable; at/after it, legacy routes cannot modify protected finality keys.
4. Prove one signer, duplicate signer, stale snapshot, replayed action ID, wrong chain,
   expired action, pending collision, API field reordering, and direct apply all fail.
5. Prove two valid members can schedule and cancel, the third can independently
   replay-verify, and council rotation cannot self-authorize or shrink below policy.

# Test result

Command:

`CARGO_TARGET_DIR=/home/beastly/cargo-target-finality-v1 cargo +1.92.0 test -p hone-node characterization_ --no-fail-fast`

Result: 8 passed, 0 failed. Passing means each documented fault was reproduced.
Existing unrelated warnings remain. No live state or node was accessed.
