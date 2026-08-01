# SensorEvidenceV1 Pure Proposal

Status: branch-only, pure, default OFF. No ledger, store, API, payout, device, or live-chain path is connected.

SensorEvidenceV1 separates provenance from physical truth. A device signature proves that the registered versioned device key authorized bytes binding its owner, sensor ID/type, privacy-preserving location commitment, epoch/timestamp, and reading/batch commitment. It does not prove the device is honest, correctly calibrated, physically present, uncompromised, or measuring the claimed phenomenon.

Witness eligibility is an immutable deterministic snapshot binding chain/epoch/version, witness registry keys and owners, stake and reputation inputs, and eligible neighboring sensor IDs. Vouches bind that snapshot and exact evidence digest. Owner/self/own-neighbor vouching is rejected; ineligible and invalid signatures do not count; exact duplicates are ignored; conflicting valid vouches from one witness are explicit equivocation.

Facts remain explicitly non-final below quorum or on an equal weighted tie. Stake × reputation weights use checked u128 arithmetic. Only `FinalizedSupported` has nonzero payout weight; rejected and all non-final evidence yield zero. Purchase receipts separately bind buyer, seller, evidence, amount, license, and nonce.

Before any runtime design, Shin and the gate must define eligibility-snapshot production and authority, privacy commitment construction and unlinkability, stake/reputation provenance, quorum, conflict handling, device compromise/revocation, calibration standards, challenge/appeal windows, purchase licensing, and payout economics. Adversary gates must cover colluding neighbors, shared ownership, copied readings, GPS/location commitment correlation, Sybil witnesses, key rotation overlap, equivocation, partitions, ties, stale timestamps, and restart/replay.

Signatures are provenance—not truth. Needs Shin + coordinated gate; not shipped.
