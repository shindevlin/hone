# HONE whitepaper design-gap audit

Date: 2026-08-01  
Whitepaper reviewed: `docs/HONE_WHITEPAPER.md`, v1.1, all 781 lines  
Code baseline: `07ed9d391fd718475d6b2219e1196178c907ed58`  
Purpose: planning only; no assertion here activates, migrates, or changes chain state

## How to read this audit

This is an audit of promises, not an indictment of unfinished software. A ledger-entry
enum is not by itself a protocol design. A claim is **designed** only when the repository
specifies deterministic authorization, state transition, replay behavior, economics,
failure handling, and activation/migration rules well enough for independent
implementations to agree.

- **ND — not designed:** the whitepaper states an outcome but no complete deterministic
  protocol exists.
- **DO — designed only:** a sufficiently concrete proposal or pure types exist, but it is
  not integrated into consensus/runtime.
- **P — partial:** meaningful code/specification exists, but at least one required rule or
  end-to-end path is absent or unsafe.
- **I — implemented:** an implementation exists on this baseline. This does not mean it
  is deployed, economically active, or proven safe.
- **C — contradiction/overclaim:** two promises conflict, or the claimed guarantee is
  stronger than the design can establish.

The highest-value planning work is the ND and C rows. “Implemented” rows still require
the normal tests, adversary review, reproducible install artifact, and coordinated gate.

## Executive answer

The whitepaper is strongest as a product and monetary vision. Its largest undesigned
areas are the places where an external or subjective fact must become a deterministic
chain fact:

1. Cross-machine deterministic inference and an objective verifier/value-score contract.
2. Proofs for storage usefulness, container-service uptime, sensor truth/quality, and
   gateway uptime that cannot be self-reported for reward.
3. Dispute systems for Freeport and Wiiv, including reviewer selection, reputation,
   conflicts, evidence, appeal, slashing, and payout.
4. The Bitcoin-height oracle trust/adversary model and deterministic report selection.
5. Protocol-owner powers: exactly which parameters an owner may change, and how native
   consensus logic can be “owned” or transferred without granting arbitrary control.
6. Encrypted-delivery wire protocols, key rotation/revocation, and access after rotation.
7. General reputation. The whitepaper relies on it for trusted names, sensor vouches,
   reviewers, and rendering disputes without defining one.
8. Governance consistency. The launch constitution rejects councils and multisig for
   fundamental parameters, while current safety proposals use typed 2-of-3 activation.

Finality is also a missing foundation: the whitepaper does not define when a block is
final, how non-finality is recorded, or what a certificate commits to. Branch proposals
now exist, but they remain gated and therefore count as DO, not shipped protocol.

## Claim-by-claim design inventory

### 1. Chain, proof of compute, and inference (§1.1–§1.1.1)

| Whitepaper claim | Status | Missing design or evidence needed |
|---|---:|---|
| Every token is earned by useful work that had a customer | C/P | Infrastructure base rewards do not have a customer; the design must define “earned,” and prove every issuance path is classified and supply-conserving. |
| Six work categories receive utilization-proportional dynamic rewards | P | Code has emission machinery, but the canonical category set, utilization units, target calibration, anti-Sybil rules, and exact rounding/remainder order need one normative spec. Later §1.2.2 names eight pools. |
| Inference value = tokens × hardware tier × model weight × complexity, assessed by verifiers | ND | No objective formula, attestation trust model, sampling rule, collusion resistance, disagreement rule, or appeal/slash transition is specified. |
| In-process greedy inference is reproducible by any verifier | ND/C | Greedy decoding alone does not guarantee byte-identical output across CPU/GPU backends, architectures, library versions, quantizations, or floating-point kernels. Define a canonical model/runtime hash and equality/tolerance commitment. |
| Storage reward = bytes proven × query activity | P | Heartbeats and storage paths exist; proof selection, challenge unpredictability, replication/Sybil resistance, query-authenticity accounting, and unavailable-data penalties are not fully specified. |
| Sensor rewards represent verified readings and purchase premium | P | Device signing proves origin, not truth. Define measurement validity, duplicate/location/Sybil policy, purchase accounting, and quality/dispute consequences. |
| Verifiers receive encrypted prompt/result and can re-run work | P | Entry paths exist, but deterministic encryption recipients, verifier assignment, unavailable model handling, verdict aggregation, privacy leakage, and collusion rules are incomplete. |
| Containerized services earn for active uptime | ND | A heartbeat is not proof of service. Define workload request, externally observable challenge, SLA measurement, attribution, settlement, and fraud/slash rules. |
| Permissionless clocks advance consensus | P/DO | Current legacy behavior exists, but state-binding certificates, reputation/quorum semantics, post-apply commitments, and atomic persistence are proposal branches awaiting integration and gates. |
| Model manifests are first-valid-by-content-hash and usage-weight rewarded | DO/ND | A protocol document exists, but the three named whitepaper entries have no Rust ledger variants on this baseline. Canonical analyzer, conflicts, validation, analyzer identity, caps, paid-job attestation, and exact reward formula need an end-to-end design. |
| A lying manifest is slashable | ND | No contradiction proof, tolerance, challenger bond, adjudication, appeal, or slash distribution is specified. |
| Capability provisioner discovers, hardware-gates, and explicitly enables every role | P | Provisioning components exist, but one normative capability schema/state machine, attestation format, download integrity, rollback, and role-specific readiness tests are incomplete. |

### 2. Supply, emission, and Bitcoin alignment (§1.2–§1.2.2)

| Whitepaper claim | Status | Missing design or evidence needed |
|---|---:|---|
| Hard cap of 42,000,000 HONE; ten decimals; no premine | I/P | Constants and accounting exist. A complete issuance invariant must cover every entry/API mutation, restart, rollback, and concurrent apply path; current treasury/inference findings show why source-wide conservation tests remain required. |
| Layers A/B/C/D determine each epoch reward | P | Implementation exists, but the whitepaper is not a sufficient executable specification: EMA initialization, fixed-point precision, parameter bounds, fee netting graph, lag boundaries, category normalization, and rounding order must be frozen. |
| Calibration targets drift toward 50% utilization | P | Specify update equation, bounds, inactive-pool behavior, manipulation cost, and activation history as consensus parameters. |
| Fee boost cancels circular pair flows and requires approved verdict plus one-epoch lag | P | Pairwise cancellation does not address multi-account cycles. Define graph/net-flow accounting, identity/Sybil assumptions, and adversary tests for N-party rings. |
| Empty pools recycle immediately; mandatory 1.5% recycle and 0.5% testnet reserve | P | Paths exist, but canonical account names, exact order, dust, overflow, and atomicity must be one tested transition. Treasury routing faults demonstrate namespace drift risk. |
| Era lengths self-calibrate automatically to Bitcoin’s last satoshi | P | Formula/code exist; define timestamp source/finality, late/missing boundary behavior, integer rounding, bounds, reorg handling, and what happens if the target is behind schedule. |
| Seven-report Bitcoin oracle is permissionless/no voting and trustworthy | ND/P | Entry code is not a trust model. Active clocks may share one false source. Define reporter uniqueness, per-height/window limits, Bitcoin reorgs, equivocation, correlated clocks, stale selection, median ordering, and consequences for false reports. |
| Height strictly increases and implied rate stays 540–660 seconds | C | A global strictly-increasing rule can let one extreme valid report censor honest lower-height observations; ±10% excludes legitimate difficulty-window variance. Threat model and aggregation semantics need redesign. |
| Supply ends within minutes of Bitcoin | C | This depends on an unverifiable future oracle and clock/timestamp assumptions. It should be a target with explicit error bounds, not a guaranteed result. |
| Recycle fund is structurally unable to reach zero while transactions occur | C/ND | Fees can be zero/smaller than integer draw or activity can cease after depletion; “impossible” is not established. Define zero-floor rounding, minimum fee, solvency model, and degraded behavior. |
| Era 5 pays the same work pools from 0.001% of recycle balance | P | Constants/code exist; exact pool list conflicts with the earlier six-category list and needs a canonical allocation/rounding/exhaustion specification. |
| Tokens are never burned | P | Define treatment of inaccessible accounts, slashing destinations, failed atomic operations, dust, and legacy aliases; then enforce with whole-state conservation tests. |

### 3. Accounts, addresses, keys, and genesis (§1.3–§1.4; §4)

| Whitepaper claim | Status | Missing design or evidence needed |
|---|---:|---|
| Human-readable names are identities backed by stake and therefore trustworthy | ND/C | Name syntax exists, but claim/renewal/expiry, stake amount, squatting, impersonation, transfer, dispute, and reputation are not defined. Stake alone does not make a handle trustworthy. |
| `hh/hk/ht/hd/hv/he` addresses reject wrong types before value moves | P | Address code/spec exists; every API, CLI, ledger entry, resolver, and legacy-name path must use typed parsing at the value boundary. Define name/address canonicalization and collision behavior. |
| One mnemonic derives six HONE roles and four external wallets | I/P | Wallet code exists; publish golden vectors for every role/chain, define TON’s exact path, version the derivation, and test hardware implementations independently. |
| Ledger/Trezor/Keystone already support this construction natively | C | Supporting ed25519 or bech32 is not equivalent to displaying/signing HONE paths and messages. Treat device support as integration work requiring vendor/app tests. |
| `hide`/`seek` provides end-to-end encrypted commerce and private-repo delivery | ND/P | Crypto helpers/fields exist, but there is no complete versioned envelope: algorithm suite, sender authentication, nonce generation, associated data, recipient/key version, rotation, revocation, forward secrecy, and large-blob handling. |
| Recoverable keystore is mandatory; Argon2id + AES-256-GCM; optional relay backup | P | Local keystore code exists. Specify minimum KDF parameters/upgrades, atomic creation/backup failure, password-change, corrupt-file recovery, relay authentication/deletion/availability, ciphertext versioning, and rollback. |
| Seed is displayed once and never stored by node software | C | The mnemonic is intentionally stored encrypted in the recoverable keystore. Replace with “never stored in plaintext” if that is the intended guarantee. |
| Founding accounts preserve keys and carry no balances | P | Genesis data can establish this, but the observed posting-key anomaly disproves the stronger operational claim until authenticated key correction and recurrence prevention pass the gate. |
| Account key rotation transfers ownership with no override | P/C | Hardened `AccountUpdateKey` proposals exist, but authorization roles, owner recovery, posting-to-owner prohibition, multisig policy interaction, replay, and protocol-specific powers must be normatively settled. |
| Genesis mismatch causes an immediate fork and zero peers | C | Fork risk is real, but “zero peers” is not guaranteed by peer connectivity. Specify handshake chain/genesis identity rejection separately from transport discovery. |

### 4. P2P network (§1.5)

| Whitepaper claim | Status | Missing design or evidence needed |
|---|---:|---|
| QUIC primary, TCP+Noise fallback, maximum 50 peers | I/P | Implemented components exist; define inbound/outbound quotas, identity rotation, resource limits, eclipse resistance, duplicate connection arbitration, and deterministic consensus-message validation. |
| Five discovery layers guarantee a peer can be found | C/P | Code paths exist, but external DNS/Hive/TON/Ordinals availability and freshness cannot be guaranteed. Define signed record format, authority/rotation, expiry, poisoning resistance, priority, and conflicting-record handling. |
| Bootstrap nodes provide guaranteed entry points | C | Operator endpoints cannot guarantee availability. Bootstrap re-dial proposal improves recovery but needs coordinated network gate and operational redundancy/SLO language. |
| Network remains safe under lag/partition/restart | DO | Re-dial/netem and finality proposals exist, but the whitepaper lacks partition behavior, fork choice, non-finality facts, certificate rules, and recovery semantics. |

### 5. Freeport (§2.1)

| Whitepaper claim | Status | Missing design or evidence needed |
|---|---:|---|
| Native storefront, product, order, escrow, fulfillment, cancel, dispute, release, flash sale | P | Many types/handlers exist; publish one state machine covering authorization, inventory races, escrow conservation, timeouts, partial failure, replay, and invalid transitions. |
| `OrderPlace` is signed by memo + active; fulfillment by seek | ND/P | Define multi-role signature envelope, whether both signatures are mandatory, key rotation during an order, encrypted payload authentication, and recovery if a delivery key is lost. |
| Disputes route to a protocol resolution layer | ND | No complete reviewer/arbitrator selection, evidence, deadline, conflict, appeal, verdict quorum, payout, or abuse/slash design. |
| Fulfillment plus timeout releases funds | P | Define authoritative time/epoch, delivery acknowledgement, dispute race ordering, forced refunds, partial fulfillment, and atomic fee/payout transitions. |
| Owner configures default 0.5% settlement fee and other revenue | ND/P | Define parameter namespace, bounds, timelock, signer role, effective epoch, in-flight order semantics, audit history, and whether native code or owner policy controls settlement. |
| No intermediary/platform can reverse a charge | C | A dispute layer necessarily can alter settlement. State the precise conditions and authorized transition rather than an absolute. |

### 6. Verasens (§2.2)

| Whitepaper claim | Status | Missing design or evidence needed |
|---|---:|---|
| Device-key enrollment and device-signed commits provide provenance | P/DO | Branch work and tests cover enrollment/signing/wire order; full canonical Android/repository distribution and gated node integration remain separate from proving measurement truth. |
| Stake signals uptime and readings earn pro-rata | ND/P | Define minimum/duration, unstake delay, identity/Sybil cost, reward unit, duplicate readings, missing epochs, invalid data, slash/recovery, and ownership transfer. |
| Any reading is immutable and attributable to device/time/epoch | P | Signing/commitment provides attribution if keys and wire format are canonical; define timestamp acceptance, device-key rotation/revocation, batch inclusion proof availability, and reorg/non-finality semantics. |
| Sensor vouches establish data quality | ND | Define who may vouch, stake/reputation weighting, conflict/collusion, expiry, false-vouch consequences, and how vouches affect reward or consumers. |
| LoRa gateways earn for heartbeat uptime | ND/P | A signed self-report is not uptime proof. Define challenge/witness or traffic evidence, location/Sybil model, once-per-epoch dedupe, and reward attribution. |
| Historical data API charges per query in HONE | ND/P | Define authenticated metering, quote/payment/receipt, caching/replay, failed query refunds, privacy, and consensus settlement rather than local balance mutation. |

### 7. LinkGit (§2.3)

| Whitepaper claim | Status | Missing design or evidence needed |
|---|---:|---|
| Git objects are stored by HONE nodes with on-chain refs | P | Entry/storage code exists; define canonical Git object validation, availability/replication target, ref authorization/fast-forward policy, forks, quotas, and retrieval guarantees. |
| Private repo grants distribute an encrypted repo key; revoke removes access | ND/P | Revocation cannot make already-disclosed plaintext/key disappear. Define envelope/version, key rotation/re-encryption, historical access, leak model, and what “revoke” guarantees. |
| Prune proofs earn for garbage collection | ND/P | Define deterministic reachability root, challenge, proof that bytes were actually held/freed, multi-node claims, TTL, ref-race ordering, and reward allocation. |
| `linkgit mirror apply` makes every push simultaneous to HONE and GitHub | C/P | Distributed dual-write cannot be atomic across GitHub and HONE. Define ordering, partial failure, retry/idempotency, divergence display, reconciliation, and which ref is authoritative. |
| Storage/private/renewal/extend fees fund nodes and protocol cut | ND/P | Define fee formulas, bounds, payer authorization, renewal/expiry, storage-node selection, proof-to-payment, protocol cut, and atomic conservation. |

### 8. Wiiv (§2.4)

| Whitepaper claim | Status | Missing design or evidence needed |
|---|---:|---|
| Modality-agnostic milestone marketplace with bidding and piecewise escrow | DO/P | Types and protocol documents exist; a complete consensus state machine for dependencies, tranche arithmetic, revision limits, deadlines, cancellation, partial failure, and replay is not integrated/proven. |
| Subjective quality never enters consensus | P/C | Good boundary, but `WiivDisputeResolve` records a reputation-weighted outcome. Define consensus validation of objective authorization/weights without validators recomputing subjective quality. |
| Reviewer market reaches reputation-weighted dispute outcomes | ND | Reputation source/update, reviewer sampling, quorum, stake, conflicts, bribery/collusion, evidence privacy, appeals, deadlock, payout, and slashing are undesigned. |
| Worker registration follows hardware gate, resident model, self-test, attestation, stake | ND/P | Define canonical self-test vectors, attestation trust, capability/version identity, stake amount/lock/slash, hardware privacy, and invalidation after software/model changes. |
| Provenance provides verifiable chain of custody | ND/P | Define versioned provenance DAG, canonical CID/metadata encoding, signature roles, model/runtime hash, transformations, redaction/privacy, and verification rules. |
| Private artifacts are unreadable to storage nodes | ND/P | Requires the complete encrypted-blob protocol, leakage model, metadata policy, key rotation, chunking, and cryptographic test vectors. |
| Bad work/review is slashable | ND | “Bad” is subjective. Define objectively provable offenses separately from buyer dissatisfaction and specify bonds, adjudication, appeal, and distribution. |
| Fees accrue to `wiiv`; reviewers paid from disputes | ND/P | Define exact fee/payout arithmetic, insufficient-fee/deadlock behavior, refunds, rounding, protocol ownership controls, and atomic settlement. |

### 9. Protocol ownership, transfer, and monetization (§3)

| Whitepaper claim | Status | Missing design or evidence needed |
|---|---:|---|
| Four protocol accounts are independently owned and transferable | P | Account keys are transferable, but define protocol authority mapping: which entry parameters and revenue routes read those keys, and which consensus rules remain immutable code. |
| Rotating owner/active keys gives buyer control of fees, escrow logic, and revenue | C/ND | Key rotation cannot safely grant arbitrary control over native settlement logic. Enumerate bounded parameters/actions; code changes still require network consensus. |
| No admin/council can reverse a valid transfer | C/P | General multisig/recovery policy and security incident handling can conflict. Define finality point, recovery boundary, policy transitions, compromised-owner response, and legacy history. |
| GitHub transfer plus chain keys constitutes full business transfer | ND/off-chain | Define verifiable handoff checklist, trademarks/domains/data/licensing, repository authenticity, dependencies, and mismatch disclosure. The chain cannot enforce GitHub transfer. |
| Buyer receives all on-chain state and brand | C/off-chain | On-chain state is public shared history, not an asset moved to a buyer; brand ownership is legal/off-chain. Reword and specify enforceable versus descriptive rights. |
| Cross-chain protocol licensing pays a HONE account | ND | No license identity, terms hash, payment schedule, enforcement, renewal, revocation, or cross-chain proof design exists. |

### 10. Governance (§5) and newly required foundations

| Whitepaper claim | Status | Missing design or evidence needed |
|---|---:|---|
| No formal on-chain governance at launch | C | Legacy `ChainParameterSet` behavior and current typed 2-of-3 proposals must be reconciled with this statement. Publish what is emergency activation authority versus governance. |
| Fundamental parameters cannot be changed by one account and need operator supermajority upgrade | C/P | Adversary tests reproduced a real 1-of-3/other bypass class. A typed 2-of-3 proposal exists but runtime integration and activation remain gated. “Supermajority simultaneously” also needs version signaling and safe activation semantics. |
| No council or multisig can modify fundamental rules | C | The proposed initial treasury council is not necessarily a contradiction if limited to treasury spending, but typed council activation of chain parameters is. Decide constitution first, then constrain code to it. |
| Future stake/compute-weighted governance may be opt-in | ND | No proposal lifecycle, electorate snapshot, Sybil/capture model, quorum, delegation, execution delay, veto/emergency behavior, or opt-in compatibility design. |
| Reputation supports fair quorum/disputes without draconian even-set thresholds | ND/DO | Discussion/proposals exist, but no canonical reputation events, bounded update function, decay, bootstrap, anti-collusion, identity cost, appeal, or consensus snapshot is approved. |
| Finality/non-finality are chain facts | DO | State-binding certificate proposals exist. Runtime producer integration, atomic certificate persistence, restart replay, legacy/v1 overlap, and coordinated cross-machine gate are still required. Never relabel legacy history. |
| General user multisig and community treasury | DO | Pure N-of-M and initial 2-of-3 treasury proposals exist with tests; runtime/store/API, atomic execution, migration, recovery, and future community-vote policy are not yet designed/integrated end to end. |

## Contradictions that require an explicit Shin decision

1. **Governance constitution:** operator software supermajority only, or typed 2-of-3
   activation for selected chain parameters? These are materially different systems.
2. **Pool count:** six categories in §1.1 versus eight named pools in §1.2.2.
3. **Model policy:** no default model/no model shipped versus §2.4 saying a base node
   ships with a small embedded text model.
4. **Seed storage:** “never stored” versus mandatory encrypted mnemonic keystore.
5. **Protocol ownership:** owner controls “escrow settlement logic” versus native logic
   processed identically by every node and changed only through consensus software.
6. **Irreversible commerce:** “no payment processor can reverse” versus protocol dispute
   resolution that must be able to redirect or refund escrow.
7. **Recycle solvency:** “structurally impossible” and “any activity level” are stronger
   than the stated recurrence relation proves.
8. **Bitcoin precision:** “within minutes” is presented as a guarantee although it depends
   on future block production, reports, timestamps, and adversarial clocks.
9. **Discovery guarantee:** five external fallbacks and founder bootstraps improve
   availability but cannot guarantee it.
10. **System-account naming:** `hone_recycle` and `__recycle_fund__` are both used in the
    document; one canonical ledger identifier is required.
11. **Reserve duration:** the 1.5% reserve “never stops,” while new issuance becomes zero
    in era 5. Define whether a reserve is taken from recycle-era redistribution.
12. **Native protocols:** the paper says every node processes all four protocols, while
    Freeport consensus application is currently a no-op/sidecar path and Wiiv is scaffolded.

## Recommended design sequence

This order closes consensus and money hazards before adding markets that depend on them.

1. **Constitution and finality:** decide activation authority; finish state-binding
   commitments, post-apply production, atomic persistence, restart, overlap, and
   non-finality records.
2. **Authorization and money invariants:** key-update fix/correction plan, typed chain
   parameters, general multisig, canonical treasury routing, sealed fee mutations, and
   whole-ledger conservation tests.
3. **Normative emission specification:** executable fixed-point equations, canonical pool
   taxonomy, oracle threat model, recycle solvency behavior, and adversarial fee-flow tests.
4. **Proof contracts:** separately specify inference reproducibility, storage challenge,
   service uptime, sensor/gateway evidence, and model-manifest contradiction proofs.
5. **Reputation and disputes:** design one reusable reputation/evidence framework, then
   specialize it for Freeport, Verasens vouches, inference verification, and Wiiv.
6. **Encryption and access:** versioned hide/seek envelope, test vectors, rotation,
   revocation semantics, blob chunking, and private-repo/artifact flows.
7. **Protocol business state machines:** Freeport, Verasens metering, LinkGit lifecycle,
   and Wiiv milestones—each with authorization, conservation, timeout, replay, and failure
   matrices before runtime activation.
8. **Operations:** signed discovery records, eclipse/partition tests, cross-architecture
   deterministic vectors, Android distribution, reproducible install artifacts, and
   multi-clock netem gates.

## Definition of “designed” for closing a row

A row should leave ND/DO only when its proposal includes:

- canonical wire bytes and domain-separated signatures;
- actor/role authorization and registry snapshot rules;
- deterministic state transition and exact arithmetic/rounding;
- nonce, replay, duplicate, expiry, and equivocation behavior;
- economic conservation plus funding/insolvency behavior;
- adversary model and executable negative tests;
- persistence atomicity and restart/replay result;
- version/activation, legacy overlap, rollback, and migration plan;
- read-only observability sufficient to distinguish final, non-final, rejected, and
  pending facts;
- an explicit statement of what remains off-chain or subjective.

Until then, the whitepaper claim should be labeled design intent rather than an active
protocol guarantee.

## Repository evidence index

These references make the classification reproducible. Line numbers refer to the audited
baseline and will drift as the repository changes.

- Deterministic inference claim: whitepaper lines 101–109. The value-score description is
  lines 58–76; its field-level trace begins at
  `rust/hone-node/crates/hone-types/src/entry.rs:678`, while inference dispute handling is
  separate at `rust/hone-node/src/inference.rs:628`.
- Service proof claim: whitepaper lines 78–79; `ServiceHeartbeat` is declared near
  `entry.rs:1088`, signer authorization near `tx.rs:924`, and self-declared
  `container_hours` is consumed near `chain.rs:2459`.
- Model registry: whitepaper lines 118–134 and `docs/MODEL_REGISTRY_PROTOCOL.md`. The
  named `ModelManifestPublish`, `ModelUsageAttest`, and `ModelAnalysisReward` variants do
  not exist in Rust on this baseline.
- Bitcoin oracle: whitepaper lines 231–247. The desired entry is only discussed near
  `hone-types/src/emission.rs:54`; calibration reads mutable
  `chain_param:btc_end_ms` near `chain.rs:1096`.
- Emission primitives: `hone-types/src/emission.rs:231` and `:353`; recycle constants and
  math near `:110` and `:642`; canonical treasury account near `:173`.
- Sensor quality: whitepaper lines 488–514. `SensorVouch` authorization is near
  `tx.rs:562`; the consensus apply path is ledger-only/sidecar-managed near
  `chain.rs:1967`. Gateway state stores a last epoch near `chain.rs:1958`.
- Freeport: whitepaper lines 455–484. The consensus apply path explicitly leaves these
  entries to the sidecar near `chain.rs:1936`; entry shapes begin near `entry.rs:904`.
- LinkGit: whitepaper lines 521–555. Phase/TODO evidence appears in
  `rust/linkgit/src/remote.rs:42`, `objects.rs:1`, and `api.rs:59`.
- Wiiv: whitepaper lines 557–624. The crate describes future shapes at
  `rust/wiiv/src/lib.rs:7`; discovery is conditional on future node support near
  `rust/wiiv/src/api.rs:68`; model hash pinning is TODO near `comfy.rs:300`.
- Typed addresses: `docs/ADDRESS_SCHEME.md` is a design, while the general chain-address
  representation begins near `entry.rs:2678`; end-to-end typed parsing remains incomplete.
- Keystore: `rust/hone-sdk/src/keystore.rs:15` and `:80`; relay upload/restore paths near
  `rust/hone-sdk/src/bin/wallet_cmd.rs:241` and `:526`.
- Network: QUIC and TCP/Noise are in `rust/hone-p2p/src/node.rs:8`, `:51`, and `:113`;
  peer limits are configurable near `config.rs:43`. Current bootstrap names near
  `node.rs:23` differ from the paper's `bootstrap1/bootstrap2` names.
- Governance: whitepaper lines 742–763. The typed 2-of-3, finality, atomic-persistence,
  multisig, and treasury work referenced here are separate branch proposals and are not
  treated as baseline implementation.

## Maintenance rule

Update this audit whenever a normative design is approved or a gate ships. Do not promote
a row based only on an enum, handler, or passing happy-path test. Link the approved spec,
adversary suite, activation record, and conformance evidence, and retain the old status in
history so planning never silently rewrites what the chain previously guaranteed.
