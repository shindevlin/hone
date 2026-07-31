# Reputation v2 liveness and economics adversary review

Status: offline proposal review only. No live node, chain state, cohort, key, or network was used.

## Executive finding

The strict weighted-majority rule preserves its narrow intersection property: exhaustive enumeration
of every weight tuple in `[1,4]` through eight members found no two disjoint passing certificates for
one frozen snapshot. The broader liveness and capture assumptions do not yet hold, however. The
proposal should not be activated without resolving the high-severity findings below.

## Counterexamples

### High — “half of an even cohort can finalize” is conditional, not a protocol guarantee

With equal weights, `2-of-4` signs weight 8 of 16 and `3-of-6` signs 12 of 24. Both fail because the
weighted test is strict (`signed_weight * 2 > total_weight`). They require 3-of-4 and 4-of-6. Half can
finalize only when it owns more reputation weight than the other half, for example `[4,4]` against
`[2,2]`.

This does not invalidate the safety proof. It does mean adding an equally reliable fourth or sixth
clock can increase the effective signer requirement—the precise outcome the odd-step count floor was
intended to avoid.

**Decision required:** decide whether this conditional behavior is intended. If exactly half must
always be live at even `N`, strict majority weight cannot provide that guarantee while also preventing
two equal disjoint halves from both passing. A deterministic tie-break/fork-choice can select between
certificates after the fact, but does not turn both halves into a single safe finality decision.

### High — reputation can become an ostracism and denominator-capture loop

A dominant passing set can finalize the winning hash while refusing to witness, include, or relay the
other clocks' participation proofs. The omitted clocks then cannot independently manufacture the
required active-cohort witnesses. After 97 missed observations (visible to decisions after the lag),
they fall below 60% and leave the active denominator. The dominant set's share rises further.

Calling this “chain-wide censorship” does not remove the circular incentive: the very quorum whose
power reputation is meant to constrain is able to choose the canonical history and therefore which
competitors accumulate reputation. At 4 clocks, a `[4,4]` pair against `[2,2]` already has enough
weight to run this attack.

**Mitigation direction:** attendance must not depend exclusively on support for the eventual winner
or cooperation from the winning quorum. Credit a timely, non-equivocating epoch vote through an
objective availability commitment made before winner selection, or make omission of a previously
committed valid vote objective slashable evidence. Merely extending the relay window does not fix
witness censorship.

### High — permissionless Sybil maturation can buy control cheaply and arrive as a cliff

Two identities that each post the minimum stake and behave for 120 opportunities can reach weight 4.
Against two retained-but-degraded honest members of weight 2, those two identities pass `2-of-4` by
themselves. Hardware identity contributes no consensus security, so the actual capture cost is two
minimum stakes plus time.

Batch graduation also creates a liveness cliff. Three weight-4 incumbents can finalize 2-of-3. If
three weight-4 probationary identities become active together, the incumbents' 3-of-6 holds exactly
half the weight and immediately stops finalizing.

**Mitigation direction:** epoch-bound admission limits, delayed/staggered activation, and an explicit
economic bound on adversarial registrations are needed. The security argument must state the minimum
stake in relation to attack value; “one bounded stake point” is not a Sybil defense.

### High — active-set shrink can create an unrecoverable consensus deadlock

The activation gate requires three active identities only once. Later slashing, stake loss, or
reputation exit can leave one active member. The identity floor remains two, so no certificate can
finalize. Because recovery depends on future canonical opportunities and receipts, stopped finality
also prevents inactive members from rebuilding to 80%.

Two active identities avoid this only while both cooperate: the floor requires both. There is no
post-enforcement downgrade or separately finalized recovery mechanism.

**Mitigation direction:** specify a frozen emergency/recovery committee or a last-known-good committee
transition rule whose safety does not depend on epochs that the failed committee cannot finalize.
This needs a Shin + gate decision; an automatic local fallback would be consensus-unsafe.

### Medium — thresholds create predictable strategic-downtime cliffs

In a full 240-opportunity window an established clock remains active through 96 absences (60%) and
exits on the 97th. Its weight drops at the 13th miss (below 95%), the 49th (below 80%), and the 97th
(below 60%). The 40-epoch finalized-history lag delays every consequence. An operator can schedule
downtime immediately after a high-weight snapshot and retain stale influence during that lag; it can
also remain barely active at 60% indefinitely.

This may be acceptable policy, but “real and measurable reliability” should not imply rapid response.
Document the maximum stale-authority interval and gate sustained patterns at 60%, 80%, and 95%.

### Medium — recovery hysteresis is slow and partition outcomes are path-dependent

An expelled clock needs an 80% rolling rate to re-enter. After a long outage, continued registered
opportunities remain in its denominator, so recovery can take most of a window even after service is
restored. Meanwhile only active identities can witness receipts. A minority partition can therefore
be operationally healthy yet lose reputation because it did not support the canonical winner, then
face a much longer recovery than the majority partition.

Publish an exact recovery table for outage lengths and test healed 2/2 and 3/3 partitions. Consider a
separate probationary recovery status that can prove availability without affecting quorum.

### Low/clarification — active weight is actually 2..4 under the written rules

The proposal says active range `1..4`, but active status requires `staked`, and every active member
therefore receives the one stake point. Reliability contributes 1..3, making the reachable active
range 2..4. The stake point does not distinguish capital among active members; it adds a constant that
pulls weighted quorum toward flat identity count.

Clarify whether minimum stake is an eligibility predicate or a weight bonus. If it is mandatory, call
the range 2..4 and consider removing the redundant point.

## What survived attack

- The 240-element interval `[E-280, E-41]` is arithmetically correct.
- A claim through `e+20`, finalized by `e+40`, is available to the `E-41` observation at decision `E`.
- Strict majority of one identical frozen weight tuple prevents two disjoint winners.
- The identity floor prevents a single weight-4 identity from finalizing.

Those properties do not by themselves establish durable finality, permissionless Sybil resistance,
or recovery liveness.

## Required gate additions

1. Equal-weight 2/2 and 3/3 partitions; record that neither half finalizes under the current rule.
2. Unequal-weight 2/2 partition where one half finalizes, censors receipts, and shrinks the denominator.
3. Simultaneous graduation of enough probationary identities to change `N` from odd to even.
4. One- and two-member active-set shrink after enforcement, followed by attempted recovery.
5. Outages of 12/13, 48/49, and 96/97 observations, including the 40-epoch authority lag.
6. Sybil splitting at fixed total stake and at one minimum stake per identity.
7. Healed partitions where losing-side clocks prove they were timely and non-equivocating.

All outputs should remain raw counters and canonical snapshots. Shin and the gate—not the test
harness—decide whether each policy outcome is acceptable.
