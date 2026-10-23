# Sensor Plugins — Design Draft

**Status:** DRAFT for Shin (owner) and Josh (operator) review. Documentation only. Nothing in this
file is implemented, active, or consensus-affecting. Every consensus-affecting rule below is
behind an activation gate that is `None` (OFF) until a coordinated release sets it.

**Lineage:** `integration/2026-10-unify` @ `9e627a9e` (live-chain lineage). Shin's proposal read
from the separate checkout `hone-sensor-evidence-v1` @ `61663ad9`.

**Date:** 2026-10-23

**Labels used throughout**

| Label | Meaning |
|---|---|
| **EXISTS** | In code on this branch today. Cited by file and function. |
| **NEW** | Proposed by this document. |
| **CONSENSUS** | Every node must compute it identically. Needs an activation epoch and a coordinated upgrade. |
| **LOCAL** | Node-local policy (scheduling, budgets, filtering, UI). Can ship any time without a fork. |

---

## A. Summary and how it fits the existing code

### A.1 Summary

1. Sensing becomes a set of **sensor plugins compiled into `hone-node`**, not separate apps.
   A plugin host replaces the current single built-in sensor loop (`sensor.rs::run_sensor_node`).
2. **One scheduler** runs plugins and AI work (decode jobs, verifier re-runs) in spare capacity.
   Sealing and finality always come first. Budgets scale with hardware tier (`HONE_HW_TIER`).
3. **Time comes from GNSS** (USB GPS dongles via gpsd, phones' GNSS clock, Meshtastic GPS), and
   every observation states its time source and uncertainty.
4. Each plugin emits **one signed observation per epoch**. It carries the GNSS timestamp, a
   coarse public location cell plus a private location commitment, the sensor kind, a compact
   summary of values, and an evidence hash. The signed envelope is Shin's
   `SensorEvidenceClaimV1`, unchanged.
5. Heavy sensing (audio) uses **two jobs**. A CAPTURE job records, filters out speech, hashes and
   signs a short clip. A DECODE job goes through the **existing inference job market**
   (`InferenceJobPost` … `InferenceJobPay`). Another node runs the model (for example BirdNET) and
   verifiers re-run it. Both jobs are paid.
6. **Rewards only for verified observations.** Verification depends on the kind: an inference
   re-run (birds), k-of-n neighbour corroboration (GNSS jamming/spoofing, power outages), or
   cross-node correlation (pressure, aircraft overlap, later infrasound, magnetometer and
   lightning). Sensors must be staked (`sensor_min_stake`). Only objectively provable offences
   (equivocation) are slashable.
7. First plugins: `gnss-quality`, `adsb`, `environment`, `power`, `audio-bird`. Meshtastic
   devices (Heltec V4, RAK WisBlock, SenseCAP T1000-E) feed readings into a node over USB serial.
   Phones (Android app, Rust core `rust/hone-android`) act as witness clocks and as sensors.

### A.2 What already exists (EXISTS)

| Area | Where | What it does today |
|---|---|---|
| Sensor ledger entries | `crates/hone-types/src/entry.rs` | `SensorRegister`, `SensorKeyRegister`, `SensorVouch`, `SensorReading` (f64 `value`, `data_hash`, free-form `metadata`), `SensorDataCommit` (`batch_hash`, `reading_count`, `sensor_type`, optional `gateway_account`), `SensorDataPurchase`, `SensorReward`, `GatewayRewardSplit`, `GatewayHeartbeat`, `CoverageReport`, `DeviceKeyRegister`, `DeviceYieldStake`. |
| Signature model | `src/tx.rs::check_sensor_signature` | Sensor entries are never accepted keyless. If `sensor_devkey:{sensor_id}` is enrolled (via `SensorKeyRegister`), only that device key may sign. Otherwise the owner's posting key signs. |
| Canonical signed bytes | `src/tx.rs` signing-message match arm for `SensorDataCommit`; locked by test `canonical_sensor_commit_format_is_locked` | Signs `chain_id, type, sensor_id, owner, batch_hash, reading_count, sensor_type, signed_by`. **Excludes `epoch` and `gateway_account`** (see A.3 #4). |
| Apply rules | `src/chain.rs` (apply match) | `SensorDataCommit`: caps `reading_count` at 10 000, checks owner against the registered `sensor:{id}` (VEC-3), writes `sensor_commit:{epoch}:{sensor_id}`. `SensorReading`: GNSS speed plausibility (`SENSOR_GNSS_MAX_SPEED_M_S = 300` m/s, `sensor_last_gnss:{id}`). `SensorKeyRegister` writes `sensor_devkey:{id}`. |
| Stale-entry window | `src/tx.rs::entry_epoch` | `SensorDataCommit` and `CoverageReport` are epoch-checked for staleness. `SensorReading` is not listed. |
| Sensor rewards | `src/main.rs` epoch reward driver ("Sensors: type-aware sensor_score()…") | Scans `sensor_commit:{epoch}:`, scores with `emission.rs::sensor_score(reading_count, sensor_type)` (`continuous` / `event` / `sampled` / `pulse`), applies ×1.3 if a location is registered (`SENSOR_LOCATION_BOOST_BPS = 13_000`), and merges `CoverageReport` scores into the same pool. `SENSOR_LOCATION_REQUIRED_EPOCH = 0` (off). Pool sized by `CALIBRATION_SENSOR = 5_000` and `CRITICAL_MASS_SENSOR`. Emits `SensorReward`, or `GatewayRewardSplit` (60/40) when a gateway is associated. |
| Built-in sensor | `src/sensor.rs::run_sensor_node` | Registers `{account}/system` and, every epoch, commits a hash of `{cpu_temp_mC, uptime_s}` as `sensor_type: "sampled"`, `reading_count: 1`. Enabled by `HONE_SENSOR=true`, or **by default when `hardware_probe::probe_gnss` succeeds**, which only pings `HONE_GNSS_DEVICE_IP` (`main.rs`, `env_or_probe("HONE_SENSOR", capabilities.has_gnss)`). |
| Sensor API | `src/api.rs` routes | `GET /api/sensors`, `POST /api/sensor/{register,key-register,commit,vouch}`, `GET /api/sensor/:id`, `GET /api/sensors/:sensor_id/consensus/:epoch`, `GET /api/sensors/:sensor_id/strikes`, `GET /api/chain/param/:key`. |
| API-side cross-validation | `src/api.rs::post_sensor_commit`, `sensor_cross_validate` | /24 network diversity, a 2-of-N median ±15 % check, strike counting, and `sensor_slash_pending:{id}` at 5 strikes. **All written only by the node that received the HTTP POST** (A.3 #3). |
| Staking parameters | `src/api.rs::get_staking_requirements` | `chain_param:sensor_min_stake`, default 2 HONE. Reported by the API only. The role list (`entry.rs` comment near `NodeRoleOptIn`) includes `"sensor"`. |
| Corroboration precedents in consensus | `CoverageReport` (`COVERAGE_CORROBORATION_MIN_REPORTERS = 3`, `coverage_cell:{epoch}:{lat_q}:{lon_q}:{carrier}`); tracker T4-4 acoustic-proof gate in the reward driver | These show k-of-n and physical-presence gating already done deterministically inside consensus. This design copies those patterns. |
| Inference market ("AI side") | `src/inference.rs` | Job lifecycle Posted → Awarded → Completed → Verified → Paid (plus the dispute path). `auto_scale_min_verifiers` (1/3/5 by `active_verifier_count`), `resolve_quorum_verdict`, commit-reveal (`InferenceJobCommit` / `InferenceJobVerify.reveal_salt`), `InferenceJobPay.dissenter_slashes`, and `node_fingerprint` (same-machine bids rejected). |
| Verifier behaviour | `src/main.rs` verifier loop | **LLM-as-judge**: asks the local model "Did the AI assistant adequately complete the task? APPROVED/REJECTED/REVIEW". It does **not** re-execute the job. `value_score = inference_score(word_count, 0, model)`. |
| Worker input | `src/miner.rs` | The awarded job's prompt is "derived from job_id + input_hash … actual off-chain data is fetched in future work, D1". The worker does not yet fetch real job input. |
| Model runner | `src/inference_engine.rs` | Chat only: embedded candle GGUF, or an external OpenAI/Ollama-compatible server. No audio or classifier backend. |
| Hardware tier | `src/miner.rs` (`HONE_HW_TIER`, default 1); `emission.rs::hw_tier_weight` | 0 = phone, 1 = cpu-only, 2 = gpu-consumer, 3 = gpu-prosumer, 4 = gpu-server. Self-declared. |
| Slashing | `src/slashing.rs::apply_slash` | `SlashValidator` filed by a **staked clock node**. Split is 50 % to the reporter and 50 % to recycle. Appeal through a 5-member panel at 66 %. |
| Clock time | `src/clock.rs` | Seal timestamps come from the system clock. The median and outlier tolerance are `OUTLIER_EPOCH_TOLERANCE = 2` epochs. No GNSS input. |
| Android | `rust/hone-android/src/sensors.rs::submit` | Builds `SensorReading` (accelerometer … GPS, battery, audio-level) with `data_hash = sha256(sensor_id:type:value_bits:epoch)`. `hone-android/src/clock.rs` mirrors desktop seals. |
| LoRaWAN | `src/lorawan.rs` | Semtech UDP forwarder ingress. Delivery layer only; every entry still goes through `chain.apply_entry`. |
| Shin's evidence v1 | `hone-sensor-evidence-v1` @ `61663ad9`: `docs/SENSOR_EVIDENCE_V1_PROPOSAL.md`, `crates/hone-types/src/sensor_evidence_v1.rs` | Pure and default OFF (`SensorEvidenceV1Gate::OFF`). Contains `SensorEvidenceClaimV1` (domain `HONE:SENSOR-EVIDENCE:V1`, binds epoch, `observed_at_ms`, `device_key_version`, `location_privacy_commitment`, `reading_batch_commitment`), `SensorEligibilitySnapshotV1::root`, `SensorEvidenceVouchV1` (Support/Reject), `evaluate_sensor_evidence_v1` → `SensorEvidenceFactV1` {NonFinalInsufficient, NonFinalTie, FinalizedSupported, FinalizedRejected}, `finalized_payout_weight_v1`, and `SensorPurchaseReceiptV1`. Not connected to the ledger, store, API or payouts. |

Not found on this branch: `ModelManifestPublish` / `ModelUsageAttest` (described in whitepaper
§1.1.1). A grep of `src/` and `crates/` returns nothing.

### A.3 Gaps this design closes (honest findings)

1. **Rewards trust a self-declared count.** The sensor score comes from `reading_count`, which
   the device declares. `batch_hash` commits to bytes that no other node ever sees or checks. The
   built-in `{account}/system` sensor earns for reporting its own CPU temperature.
2. **`sensor_min_stake` is not enforced in consensus.** It appears only in
   `api.rs::get_staking_requirements`.
3. **The API-side 2-of-N check, strikes and `sensor_slash_pending` are node-local.** Only the node
   that received the POST writes those keys. Peers applying the gossiped entry never see them, and
   nothing outside `api.rs` reads `sensor_slash_pending`. These keys do not enter the
   `balance_merkle_root` state root, so they do not fork the chain. They also cannot drive rewards
   or slashing.
4. **`SENSOR_DATA_COMMIT` signed bytes exclude `epoch` and `gateway_account`.** Within the
   stale-entry window, a relaying node appears able to re-date a commit or name itself as
   `gateway_account`. The reward driver's `sensor_gateway_map` is keyed by owner, so this would
   divert 40 % of that owner's sensor reward. Needs confirmation by test. The fix is a v2
   canonical message, which new observations get by construction (§C).
5. **The verifier does not re-run work.** Whitepaper §1.1.1 says verifiers re-run jobs to
   reproduce output; `main.rs` uses an LLM judge. Decode jobs need a real re-run mode (§D).
6. **Job input transport is unbuilt (D1).** Decode jobs need the worker to fetch the clip by hash.
7. **No classifier backend.** `inference_engine.rs` cannot run BirdNET-style audio models.
8. **Slash split mismatch.** `slashing.rs` pays 50 % reporter / 50 % recycle. Whitepaper §1.2.2
   says 80 % recycle / 10 % submitter / 10 % `__legal__`.
9. **No GNSS time.** `probe_gnss` is a ping. There is no gpsd/NMEA/UBX reader, and `clock.rs`
   uses the system clock. Per the 2026-10-22 device audit, nebra has no working GNSS; a VK-162
   is planned.
10. The older sensor docs (`SENSOR_DATA_MONETIZATION_PLAN.md`, `SENSOR_DATA_MARKET_BUILD_NOTES.md`,
    `WHITEPAPER_IMPLEMENTATION_NOTES.md`) describe the JS/BTCPC-era code (`src/services/*.js`),
    not `hone-node`. This draft uses their privacy rules (no raw GPS by default; metro or cell
    bucketing) and data-fee ideas (70/20/10) as inputs only.

---

## B. Plugin interface, scheduler, and resource budgets

### B.1 Where the code goes (NEW)

```
rust/hone-node/crates/hone-types/src/
    sensor_evidence_v1.rs     # Shin's pure types (to be merged from 61663ad9 after his review)
    sensor_obs_v1.rs          # NEW pure types: summaries, canonical bytes, gates, evaluators
rust/hone-node/src/sensor_plugins/
    mod.rs                    # PluginHost: lifecycle, per-epoch buffers, signing, submission
    scheduler.rs              # priority classes, seal guard, budgets, degrade levels
    time.rs                   # TimeSource impls: gpsd, UBX, Android GNSS clock, Meshtastic, system
    plugins/gnss_quality.rs
    plugins/adsb.rs
    plugins/environment.rs    # I2C (MCP2221A / native) + Meshtastic serial
    plugins/power.rs          # NUT (upsd TCP 3493)
    plugins/audio_bird.rs     # capture + speech gate; decode goes to the inference market
```

`sensor.rs::run_sensor_node` stays as the legacy path until the legacy reward sunset (§E.6).
The host starts only when `HONE_SENSOR_PLUGINS=<comma list>` is set. Probing may *suggest*
plugins; it never enables one. This matches the whitepaper's capability-provisioner rule.

### B.2 Plugin trait (sketch)

```rust
/// Stable kind id. The string form is the on-chain `sensor_type` for v1 observations.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum PluginKind { GnssQuality, Adsb, Environment, Power, AudioBird }

pub struct HostCtx {
    pub chain_id:   String,
    pub account:    String,
    pub tier:       HwTier,                        // HONE_HW_TIER or provisioner-detected
    pub time:       Arc<dyn TimeSource>,           // GNSS-first, see B.3
    pub seal_phase: watch::Receiver<SealPhase>,    // driven by clock.rs, see B.4
    pub budget:     ResourceBudget,                // this plugin's slice, see B.5
}

/// Implemented with async-trait or a BoxFuture-returning method; whichever hone-node already uses.
pub trait SensorPlugin: Send {
    fn kind(&self) -> PluginKind;
    fn version(&self) -> u16;

    /// Side-effect-free discovery (no writes, no downloads, no device opens held).
    fn probe(&self, hw: &HardwareInventory) -> ProbeReport;

    /// Minimum budget. The host refuses to start the plugin on a smaller tier budget.
    fn requirements(&self) -> ResourceBudget;

    /// Long-running acquisition. Pushes raw samples into the host's per-epoch buffer.
    /// Anything heavier than a device read must check `ctx.seal_phase` first.
    async fn run(&mut self, ctx: &HostCtx, out: mpsc::Sender<RawSample>) -> anyhow::Result<()>;

    /// PURE and DETERMINISTIC: one epoch of samples -> the canonical on-chain summary.
    /// Same input bytes -> same output bytes on every CPU (golden-vector tested).
    /// Returns None when there is nothing worth publishing this epoch.
    fn summarize(&self, epoch: u64, samples: &[RawSample])
        -> anyhow::Result<Option<ObservationSummaryV1>>;

    /// Heavy-sensing plugins only: evidence blobs to retain plus decode jobs to post (§D).
    fn capture(&self, _epoch: u64, _samples: &[RawSample]) -> Option<CaptureOutput> { None }

    /// Which verification path can finalize this kind (§E).
    fn verification(&self) -> VerificationClass;
}

pub enum VerificationClass {
    InferenceRerun       { model_sha256: [u8; 32] },              // audio-bird
    NeighbourKofN        { k: u16, ring: u8, window_epochs: u8 }, // gnss events, power outages
    CrossNodeCorrelation { metric: CorrelationMetric },           // pressure; later infrasound, mag
    AircraftOverlap      { min_shared: u16 },                     // adsb
    DataOnly,                                                     // published, never rewarded
}
```

The **host**, not the plugin, does these steps:
- stamps time
- builds the public cell and the location commitment
- computes the summary commitment
- signs with the device key (`SensorKeyRegister` enrollment)
- submits

Plugins never touch keys or the chain.

### B.3 Time source (NEW, LOCAL)

```rust
pub enum TimeSourceKind {
    GnssPps,                 // PPS-capable module on GPIO (sub-microsecond class)
    GnssUbx,                 // u-blox binary via gpsd (ms class)
    GnssNmeaSerial,          // e.g. VK-162 over USB; NMEA latency, roughly 10-100 ms
    AndroidGnssClock,        // phone GnssClock / GnssMeasurement (ms class after app latency)
    MeshtasticGps,           // time field from an attached Meshtastic node (second class)
    SystemGnssDisciplined,   // chrony locked to one of the above
    SystemUnverified,        // plain NTP or free-running
}
pub struct TimeStamp { pub unix_ms: u64, pub source: TimeSourceKind,
                       pub uncertainty_ms: u32, pub sats_used: u8 }
pub trait TimeSource: Send + Sync { fn now(&self) -> TimeStamp; fn health(&self) -> TimeHealth; }
```

Rules:
- **Recommended operator setup:** gpsd + chrony, so that the system clock (and therefore
  `clock.rs` seals) is GNSS-disciplined with zero consensus change.
- **VK-162 has no PPS line.** It gives tens-of-milliseconds time. That is enough for 30-second
  epochs, outage windows and k-of-n event matching. It is **not** enough for lightning
  time-of-arrival, which needs a PPS-capable module (for example a u-blox M8T/M9N class part
  with PPS wired to a GPIO).
- Observations stamped `SystemUnverified` are still produced. After activation they are
  ineligible for event rewards and for any timing-sensitive kind.

### B.4 Scheduler and priority rules (NEW, LOCAL)

Priority classes, highest first:

| Class | Work | Rule |
|---|---|---|
| **P0 Consensus** | seal production (`clock.rs`), finalize, block/entry apply, gossip handling, reward driver | Runs on the existing main runtime. Never throttled by sensing. |
| **P1 Deadline-bound cheap duties** | signing/submitting own observations, witness vouches, verifier commit/reveal messages | Must complete inside its window (observation late window, `COMMIT_REVEAL_WINDOW_EPOCHS`). |
| **P2 Sensing** | plugin `run` loops (device reads), `summarize` | Own runtime with `budget.sensing_threads` worker threads. I/O-bound. |
| **P3 Heavy AI** | decode jobs we were awarded; verifier re-runs of decode jobs | Separate blocking pool of `budget.decode_threads`, nice +10 on Linux, earliest-deadline-first by job deadline. |
| **P4 Housekeeping** | evidence upload/serving, retention cleanup, local index | Idle-only. |

Rules:
1. **Seal guard.** `clock.rs` publishes `SealPhase::Sealing` from `epoch_end − SEAL_GUARD_PRE_MS`
   (3 000 ms) until its own seal is broadcast plus `SEAL_GUARD_POST_MS` (2 000 ms). While
   sealing, no new P3 task starts. Running decode tasks yield at segment boundaries (BirdNET
   works in 3-second windows, which are natural yield points). P2 keeps reading devices into
   RAM buffers but defers summarize/sign.
2. **Degrade on pressure.** Track own seal latency (epoch boundary → own seal broadcast) and
   apply-queue depth. If p95 seal latency over the last 20 epochs exceeds
   `SEAL_LATENCY_BUDGET_MS` (1 500 ms, placeholder):
   - L1 stops P3 (no decode, no re-runs).
   - L2 stops audio capture.
   - L3 runs cheap plugins only.

   Recovery uses hysteresis (10 healthy epochs per level). Every level change is logged and
   shown in `/api/sensor-plugins/status`.
3. **Exclusive device ownership.** Each device path has exactly one owning plugin (serial port,
   RTL-SDR index, ALSA device, I2C bus address). Other plugins consume data through in-process
   channels. Example: `gnss-quality` consumes NIC/NACp from `adsb` without opening the SDR.
4. **No surprise downloads.** A decode model loads only from the operator's local model store,
   after explicit opt-in (whitepaper §1.1.1 provisioner rule). It is unloaded after
   `MODEL_IDLE_UNLOAD_S`.
5. **Phones (tier 0).** Run as an Android foreground service. Audio capture is allowed only when
   the operator opts in, and by default only while charging on unmetered network. A phone never
   decodes.
6. **Budgets are LOCAL, not consensus.** `HONE_HW_TIER` is self-declared, so sensing rewards must
   **not** scale by tier (no `hw_tier_weight` on observations). Tier only governs what a node
   attempts.

### B.5 Resource budgets per hardware tier (LOCAL, placeholders to tune on real devices)

| Tier | Example | Sensing threads | Decode concurrency | RAM cap (plugins + models) | Evidence ring buffer | Uplink per epoch (obs + evidence) |
|---|---|---|---|---|---|---|
| 0 phone | Android app | 1 (shared) | 0 | 128 MB | 64 MB | 32 KB obs; clips only on Wi-Fi |
| 1 cpu-only | **nebra (CM3+, 1 GB)**, Pi 4/5, N100 | 1 | 0 if RAM < 2 GB (nebra), else 1 | 256 MB (+ about 100 MB per loaded classifier) | 2 GB | 256 KB |
| 2 gpu-consumer | desktop with GPU | 2 | 2 | 1 GB | 20 GB | 1 MB |
| 3 gpu-prosumer | workstation | 2 | 4 | 4 GB | 100 GB | 4 MB |
| 4 gpu-server | server | 4 | 8+ | 16 GB | 500 GB | 16 MB |

BirdNET-class models run fine on CPU, so tiers mostly set *concurrency and RAM*, not
feasibility. All numbers are starting points to measure in Phase 1/3 (§H), not commitments.

---

## C. Ledger entries and wire format

### C.1 Principles

1. **Sign everything that moves money.** This covers epoch, observation time, relay/gateway,
   plugin kind and version, and the summary. It fixes A.3 #4 by construction.
2. **Reuse Shin's envelope verbatim.** `SensorEvidenceClaimV1` is the signed object. Its existing
   fields carry plugin data:
   - `sensor_type` = plugin kind string
   - `observed_at_ms` = GNSS timestamp
   - `location_privacy_commitment` = private location commitment (§F)
   - `reading_batch_commitment` = hash of the summary and everything else below
3. **Binary canonical bytes, no JSON, no floats.** Consensus-read fields are length-prefixed and
   big-endian, the same style as Shin's `put()`. All values are integer fixed-point. The existing
   `SensorReading.value: f64` is not reused.
4. **Bounded.** An observation is at most 1 KB of summary. There is at most one observation per
   `(sensor_id, kind, epoch)`, and at most 4 evidence roots.
5. **Raw data never goes on chain.** Clips, NMEA/UBX logs, dump1090 frames and NUT polls stay
   off-chain. Only hashes and compact summaries go on chain.

### C.2 New entries (NEW, CONSENSUS, gated by §E.7)

```rust
/// One per (sensor_id, kind, epoch). Signed by the enrolled device key (claim.signature).
SensorObservationV1 {
    claim:          SensorEvidenceClaimV1,   // Shin's type, unchanged
    plugin_version: u16,
    public_cell:    GeoCellV1,               // coarse, public; see §F.2
    time:           TimeAttestationV1,       // { source: u8, uncertainty_ms: u32, sats_used: u8 }
    summary:        ObservationSummaryV1,    // C.3; canonical bytes ≤ 1 KB
    evidence_roots: Vec<[u8; 32]>,           // ≤ 4; clip / raw-log blob hashes
    relay:          Option<AccountId>,       // gateway that carried it (signed, unlike gateway_account)
    decode_job_id:  Option<String>,          // audio only: "sd:" + hex(claim.digest())[..32]
    submitted_by:   AccountId,               // pays the entry fee; may be the relay
},

/// Explicit witness vouch (phones as witness clocks; cross-kind witnesses). Shin's type, unchanged.
SensorWitnessVouchV1 { vouch: SensorEvidenceVouchV1, epoch: Epoch, signed_by: AccountId },

/// Anyone may submit two valid, conflicting signed claims from one device for one epoch and kind.
SensorEquivocationV1 {
    a: SensorEvidenceClaimV1, b: SensorEvidenceClaimV1,
    reporter: AccountId, epoch: Epoch, nonce: u64, signed_by: AccountId,
},
```

**Binding rule.**
`claim.reading_batch_commitment == sha256("HONE:SENSOR-OBS-V1" || chain_id || u16 plugin_version || canonical(public_cell) || canonical(time) || canonical(summary) || evidence_roots || relay || decode_job_id)`.

Because the claim signature covers `reading_batch_commitment`, every field of the entry is
signed by the device. `submitted_by` is the only exception: it pays the fee and earns nothing.

**Apply checks** (`chain.rs`, CONSENSUS, only when `epoch ≥ gates.obs_accept`):

1. `claim.chain_id` matches. `claim.epoch` is in `[current − OBS_LATE_EPOCHS, current]`
   (placeholder 2). `observed_at_ms` is inside the epoch bounds ± `OBS_TIME_SLACK_MS`, as Shin's
   `SensorEvidenceRulesV1` already checks.
2. `sensor:{sensor_id}` is registered to `claim.owner` and its `sensor_type` equals the kind
   string.
3. The device key and version match the enrolled key. NEW state: `SensorKeyRegister` keeps a
   `version` counter in `sensor_devkey:{id}`. The entry shape is unchanged; the version is the
   number of enrollments.
4. The signature is valid over `claim.signing_bytes()`. The binding rule holds.
5. Summary bounds per kind pass (C.3), and the `public_cell` resolution is allowed for the sensor.
6. Stake check (from `gates.stake_enforce`). The owner's sensor stake must be at least
   `chain_param:sensor_min_stake × active_sensor_count(owner)`. The stake source is an open
   question (Q5).
7. Uniqueness. If `sensor_obs:{epoch}:{sensor_id}:{kind}` exists with the same digest, it is a
   no-op. With a **different** digest, both claims are recorded as equivocation evidence (§E.5).

**State written:**
- `sensor_obs:{epoch}:{sensor_id}:{kind}` → `{digest, owner, cell, summary, relay, ...}`
- `sensor_obs_by_cell:{epoch}:{kind}:{cell}:{sensor_id}` → index for neighbour scans
- `sensor_fact:{epoch}:{sensor_id}:{kind}` → written at settlement (§E.1)

### C.3 Plugin summaries (NEW, canonical, CONSENSUS-read)

```rust
pub enum ObservationSummaryV1 {
    GnssQuality {
        constellations: u8,          // bitmask GPS|GLO|GAL|BDS|QZSS|SBAS
        sats_visible: u8, sats_used: u8,
        cn0_mean_dbhz_x10: u16,      // mean C/N0 of used sats
        cn0_spread_dbhz_x10: u16,    // unusually uniform C/N0 is a spoofing tell
        fix_ratio_bp: u16,           // fraction of the epoch with a 3D fix (basis points)
        jam_ind: Option<u8>,         // u-blox UBX-MON-HW jamInd, if the receiver exposes it
        agc_cnt: Option<u16>,
        spoof_det_state: Option<u8>, // u-blox UBX-NAV-STATUS, if available
        max_pos_jump_m: u32,         // largest position step inside the epoch
        clock_step_ms: i32,          // GNSS time minus monotonic-clock drift step
        event: GnssEvent,            // None | JammingSuspected | SpoofingSuspected | FixLost
    },
    Adsb {
        msgs: u32, aircraft: u16,
        low_integrity_aircraft: u16, // aircraft reporting NIC < 7 or NACp < 8 (dump1090 nic/nac_p)
        nacp_hist: [u16; 12],        // count of aircraft per NACp 0..11
        sightings: Vec<[u8; 8]>,     // ≤ 64, sorted: trunc8(sha256(icao24 || t_bucket_30s || pos_cell))
    },
    Environment {
        source: EnvSource,           // I2c { bus_kind } | Meshtastic { node_num: u32 } | Ble
        indoor: bool,                // declared; indoor readings are DataOnly
        metrics: Vec<(EnvMetric, MinMeanMax<i32>)>, // TempCx100, RhBp, PressurePa, GasOhm, Co2Ppm, Iaq
    },
    Power {
        status: PowerStatus,         // Mains | OnBattery | LowBattery | Unknown  (NUT ups.status)
        outage: Option<(u64, u64)>,  // GNSS ms start/end inside the epoch
        v_rms_x10: MinMeanMax<i32>,
        freq_mhz: MinMeanMax<i32>,   // milli-Hz
        freq_resolution_mhz: u16,    // what the UPS actually reports (often 100 = 0.1 Hz)
        samples: u16,
    },
    AudioCapture {
        clips: u8, clip_ms: u32, sample_rate: u32,
        speech_dropped: u8,          // clips discarded by the on-device speech gate (§F.1)
        prescreen_hits: u8,          // clips with on-device bird-band activity (only these are decoded)
        rms_dbfs_x10: i16,
    },
}
```

The sighting tokens contain only public aircraft broadcasts. They let consensus compute aircraft
overlap between receivers deterministically (§E.3) without shipping raw frames.

### C.4 Legacy entries

| Entry | After `gates.verified_rewards` |
|---|---|
| `SensorDataCommit` | Still valid and still writes `sensor_commit:*` for data continuity. **Scores 0** from `gates.legacy_commit_reward_end`. Optional `v2` signing (epoch + gateway signed) can land separately, before then. |
| `SensorReading` | Unchanged. DataOnly. Never rewarded (it is not rewarded today either). |
| `SensorVouch` | Unchanged. It has no evidence binding, so it is superseded by `SensorWitnessVouchV1` for any reward effect. |
| `CoverageReport` | Unchanged. It keeps its own corroboration path and stays in the sensor pool. |
| `SensorReward`, `GatewayRewardSplit` | **Reused** as the payout entries for verified observations. `GatewayRewardSplit` is only used when `relay` is signed in the observation. |
| `SensorDataPurchase` | Unchanged for payment. Shin's `SensorPurchaseReceiptV1` commitment can be added as an optional field later (data-market work, out of scope here). |

### C.5 What is consensus-relevant

| Item | CONSENSUS? |
|---|---|
| New entry types, their canonical bytes, apply checks, state keys | **Yes** |
| Eligibility snapshot construction and root (`sensor_elig_root:{epoch}`) | **Yes** |
| Per-kind evaluators (§E) → `sensor_fact:*` | **Yes** |
| Sensor pool scoring from facts, payout entries, slashes | **Yes** |
| Activation gates and `chain_param` values read by the above | **Yes** |
| Plugin `run` loops, sampling rates, VAD/speech gate, prescreen, retention | No (LOCAL) |
| Scheduler, budgets, seal guard, degrade levels | No (LOCAL) |
| Fine location, salts, raw evidence blobs | No (off-chain) |
| `/api/sensor-plugins/*` views, shadow evaluator in Phases 1–3 | No (LOCAL) |
| API-side `sensor_cross_validate` / strikes (existing) | No. It stays advisory and should be labelled as such. |

---

## D. Capture / decode: the two-job flow on the existing inference market

### D.1 Flow

```
 CAPTURE NODE (mic, owner A)                CHAIN                       DECODER (B) / VERIFIERS (C1..Cn)
 ─────────────────────────────              ─────                       ───────────────────────────────
 1 record 3 s windows into RAM ring
 2 speech gate (VAD + speech class) ──drop──> (counter only)
 3 bird-band prescreen; keep hits
 4 store clip blob, root R = sha256(clip)
 5 SensorObservationV1{AudioCapture,
     evidence_roots=[R], decode_job_id=J} ──>  sensor_obs:E:A/mic:audio-bird
 6 InferenceJobPost{job_id=J, model="cls:<model_sha256>",
     input_hash=R, mode="solo", max_fee, min_verifiers,
     deadline_epoch=E+DECODE_DEADLINE} ─────>  infer_job:J  (escrow max_fee)
                                               InferenceJobBid (role=worker) <──────── B bids
                                               InferenceJobAward (node-emitted) ─────> B
                                                                                       7 B fetches clip by R from A
                                                                                         (or hone-fs), checks sha256
                                                                                       8 B runs model -> DecodeResultV1
                                               InferenceJobComplete{result_hash} <──── B
                                               InferenceVerifyClaim / Commit / Verify <─ C1..Cn re-run (D.3)
                                               InferenceJobPay (existing split) ──────> B, C1..Cn, recycle, refund
 9 settlement (§E.1): job J Paid + quorum "approved" -> sensor_fact = FinalizedSupported
                       -> capture reward to A from the sensor pool
```

The job id is `J = "sd:" + hex(claim.digest())[..32]`. That is deterministic, so the chain can
link the job to the observation without changing the `InferenceJobPost` schema. A later
schema change may add an explicit `sensor_ref`.

### D.2 What is reused, what is new

| Step | Reused (EXISTS) | New / to build |
|---|---|---|
| Post / bid / award / complete | `InferenceJobPost`, `InferenceJobBid`, `InferenceJobAward`, `InferenceJobComplete`; escrow in `inference.rs` | The `sd:` job-id convention. A model string scheme for classifiers (`cls:<sha256>`). |
| Anti self-dealing | `node_fingerprint` rejects same-machine bids | **Also** reject a worker or verifier whose account equals the capture owner (CONSENSUS, gated). |
| Input transport | none (miner derives the prompt from `job_id + input_hash`, D1) | Blob fetch by hash from the capture node's API or hone-fs, with a hash check. Clips are encrypted to the awarded worker's and verifiers' memo keys (same pattern as the whitepaper's encrypted verifier payloads). |
| Execution | `inference_engine.rs` (chat GGUF only) | A `classifier` backend. Candidate: pure-Rust `tract` running an ONNX export of the model, CPU only, fixed thread count, pinned model hash. |
| Verification | commit-reveal, `resolve_quorum_verdict`, `auto_scale_min_verifiers`, `dissenter_slashes` | A **re-run verifier mode** for `cls:` jobs (D.3) instead of the LLM judge. |
| Payment | `InferenceJobPay` worker/verifier/recycle split, `VerifierReward` | A value score for classifier jobs: proposed `clip_seconds × model_weight`, no tier multiplier (Q9). |
| Capture reward | `SensorReward` (sensor pool) | A settlement rule linking `sensor_fact` to job state (§E.1). |

### D.3 Decode result and re-run verification

```rust
pub struct DecodeResultV1 {
    pub model_sha256: [u8; 32],
    pub clip_root:    [u8; 32],
    /// One entry per 3 s segment with any class ≥ DETECT_THRESHOLD_BP (5 000 = 0.50).
    /// Top-3 classes per segment, confidence quantized DOWN to 500-bp buckets.
    pub segments: Vec<(u32 /*start_ms*/, Vec<(u16 /*class index*/, u16 /*conf_bp*/)>)>,
}
// result_hash = sha256("HONE:DECODE-RESULT:V1" || canonical(DecodeResultV1))
```

The re-run verifier fetches the clip, checks `sha256 == clip_root`, runs the **same model hash**,
and builds its own `DecodeResultV1`. Verdicts:
- `approved` if the result hash is identical, or if every segment has the same class set and every
  confidence is within one bucket.
- `rejected` if the class sets differ.
- No verdict (abstain) if the verifier lacks the model or the clip is unavailable. If the clip is
  unavailable, the verifier records it locally as an availability strike against the capturer.

Quorum, commit-reveal and dissenter slashing are the existing mechanisms.

**Unknown to measure in Phase 3:** whether tract/ONNX float output is bit-identical across x86 and
aarch64 for this model. Quantizing down to buckets and the one-bucket tolerance exist because it
may not be.

### D.4 Payment summary for the two jobs

| Party | Paid from | Condition |
|---|---|---|
| Decoder (worker) | job escrow (`INFERENCE_FEE_WORKER_BPS`) plus the inference pool via value score | quorum `approved` |
| Verifiers | the existing verifier share plus `VerifierReward` | they revealed a verdict that matches quorum |
| Capturer | sensor pool (`SensorReward`) | observation `FinalizedSupported`: job `Paid` with `approved`, and ≥ 1 detection ≥ threshold |
| Who funds `max_fee` | **open (Q9)** | Proposal: the capturer posts and pays a small `max_fee` and recovers it through the capture reward. Alternatives are a protocol decode subsidy drawn from the sensor pool, or buyer-funded decodes. |

Silent or empty clips earn the capturer nothing, so there is no reason to decode silence. The
on-device prescreen keeps decode demand (and fees) for clips likely to contain birds.

---

## E. Verification, rewards, slashing, and activation

### E.1 Settlement pipeline (NEW, CONSENSUS)

For epoch `E`, at the reward computation of epoch `E + SENSOR_SETTLE_DELAY_EPOCHS` (placeholder 6,
i.e. 3 minutes). Audio uses its job deadline (≤ `DECODE_DEADLINE_EPOCHS`, placeholder 40).

1. **Eligibility snapshot.** Build `SensorEligibilitySnapshotV1` deterministically from consensus
   state at the seal of `E`:
   - witnesses = staked sensor owners with an observation in `E`
   - stake from the stake source (Q5)
   - reputation from a NEW `sensor_rep:{sensor_id}` counter (Q2)
   - neighbour sets from `public_cell` rings

   Store `sensor_elig_root:{E}`. This answers Shin's open item "eligibility-snapshot production
   and authority": it is computed by every node from state, with no authority.
2. **Evaluate** each `sensor_obs:{E}:*` with its kind's evaluator (E.3). Support comes from one
   of two places:
   - **co-observations**: other owners' observations of the same kind in the neighbour ring that
     are compatible by the kind's rule. These are implicit, need no extra entries, and follow the
     CoverageReport pattern.
   - **explicit `SensorWitnessVouchV1`**, for witnesses of a different kind (for example a phone
     acting as a witness clock).

   Both feed Shin's `evaluate_sensor_evidence_v1` semantics: self/own-owner support excluded,
   equivocation detected, ties non-final.
3. **Write** `sensor_fact:{E}:{sensor_id}:{kind}` = `SensorEvidenceFactV1`.
4. **Score.** Only `FinalizedSupported` scores (`finalized_payout_weight_v1 > 0`). Proposed:
   `score = KIND_BASE[kind] + EVENT_BONUS[kind] × corroborated_event`. Support weight is a
   threshold, not a multiplier (Q4).
5. **Anti-farm cap.** At most one scored observation per `(owner, kind, public_cell, epoch)`.
   Ten dongles on one roof earn like one. Different owners in one cell each need their own stake.
6. **Pay** from the existing sensor pool. The pool keeps its calibration and critical-mass logic,
   with `sensor_total` = sum of fact scores. Payout uses `SensorReward`, or `GatewayRewardSplit`
   when a signed `relay` is present.

### E.2 Windows (placeholders)

| Constant | Value | Purpose |
|---|---|---|
| `OBS_LATE_EPOCHS` | 2 | Late acceptance for observations. |
| `VOUCH_WINDOW_EPOCHS` | 4 | Explicit vouches accepted until `E + 4`. |
| `SENSOR_SETTLE_DELAY_EPOCHS` | 6 | Facts for `E` written and paid at `E + 6`. |
| `EVENT_MATCH_EPOCHS` | ±2 | Event co-observations matched across adjacent epochs. |
| `DECODE_DEADLINE_EPOCHS` | 40 | Audio settles when the job is Paid or this deadline passes. An unresolved job scores 0. |

### E.3 Per-kind rules

| Kind | Supported when (deterministic) | Rewarded | Never rewarded / DataOnly | Off-chain |
|---|---|---|---|---|
| **gnss-quality** baseline | Time consistency only: own `observed_at_ms` within ±1 s of the neighbour median, with ≥ 1 other owner in ring 2. This proves liveness and time, not truth. | small `KIND_BASE` | `SystemUnverified` time | NMEA/UBX logs |
| **gnss-quality** event (jamming/spoofing/fix lost) | ≥ `k = 3` distinct owners in ring 1 report the same event class within ±2 epochs, **or** ≥ 1 owner plus `adsb` low-integrity aircraft concentrated in overlapping cells (NIC/NACp drop is independent physics: the aircraft's own GNSS). Rejected if ≥ k neighbours with healthy fixes report no event. | `EVENT_BONUS` | Lone event: kept as unverified data, **no strike** (a real local jammer looks the same) | raw C/N0 series |
| **adsb** | ≥ `min_shared = 3` sighting tokens overlap with ≥ 1 other owner's `adsb` observation in the same epoch within the receiver range ring. This also roughly corroborates the receiver's claimed location. | `KIND_BASE × min(isqrt(aircraft), cap)` | Zero overlap (single receiver in a region) | dump1090 frames |
| **environment** pressure | Sea-level-normalised pressure within ±3 hPa (placeholder) of the median of ≥ 2 other owners in ring 2. Needs the registered station altitude (coarse, 10 m). | `KIND_BASE` | Temperature/RH: supported only outdoors and with wide tolerance. **CO2/VOC/IAQ: no verification path, DataOnly.** `indoor = true`: DataOnly. | Meshtastic packets, I2C raw |
| **power** outage | ≥ 3 distinct owners in the same cell report `OnBattery` with windows overlapping by ±60 s (GNSS time). | `EVENT_BONUS` | Lone outage (could be one house's breaker). Voltage alone: plausibility check only. | NUT polls |
| **power** grid frequency | Cross-node: same synchronous grid within tolerance. **Only meaningful if `freq_resolution_mhz` ≤ 10.** Many UPSes report 0.1 Hz resolution, which is useless for correlation. | only with high-resolution hardware (Q13) | 0.1 Hz-resolution UPS data | raw series |
| **audio-bird** | Linked decode job `Paid` with quorum `approved` and ≥ 1 detection ≥ threshold (§D). | `KIND_BASE` (+ optional bonus when a second capturer within ring 1 detects the same class within ±2 epochs) | silent clips | clips, full decode output |
| infrasound (BMP390), magnetometer (RM3100), lightning (AS3935 / TOA) | Later. Correlation needs time series (regional geomagnetic correlation; TOA needs PPS µs time). Proposed as deterministic "correlation jobs" on the inference market in a later phase. | none in v1 | DataOnly in v1 | all |

`ring n` = H3 k-ring of radius n around the observation's `public_cell` at the sensor's resolution
(§F.2). Range rings for `adsb` use a coarser resolution because receivers hear 100–300 km.

### E.4 Staking (CONSENSUS from `gates.stake_enforce`)

- An observation is accepted for **reward** only if the owner's sensor stake is at least
  `sensor_min_stake × active_sensor_count(owner)`. Before `gates.stake_enforce` the stake is
  advisory, as it is today.
- Stake source: proposed `NodeRoleStake { role: "sensor" }` (that role string already exists).
  Alternatives are `DeviceYieldStake` per `device_serial`, or a new per-`sensor_id` bond (Q5).
- Unbonding delay ≥ `SENSOR_SETTLE_DELAY_EPOCHS + APPEAL_WINDOW_EPOCHS`, so a slash can still land.

### E.5 Slashing: objective offences only (CONSENSUS from `gates.slashing`)

| # | Offence | Evidence | Penalty (placeholders) |
|---|---|---|---|
| S1 | Observation equivocation: two valid device-signed claims, same `(sensor_id, device_key_version, epoch, kind)`, different digests | the two claims (`SensorEquivocationV1` or detected at apply) | 50 % of the sensor stake; sensor suspended for `SENSOR_SUSPEND_EPOCHS` |
| S2 | Witness vouch equivocation (Shin's `Equivocation`) | the two vouches | 50 % of the witness stake |
| S3 | Decode worker rejected by re-run quorum | existing `InferenceJobPay` | existing: no fee and reputation loss. Verifiers who dissent from quorum are slashed by the existing `dissenter_slashes`. |
| — | Disagreement, lone reports, unavailable evidence | not objectively provable | **No slash.** No reward, a reputation decrease, and possible ineligibility after sustained `FinalizedRejected` (rate > X % over 2 880 epochs). Escalation to a slash only through governance plus the existing `SlashAppeal` panel. |

- **Slash path.** S1/S2 cannot use `apply_slash`, which requires a staked clock reporter. Add a
  deterministic `SensorEquivocationV1` apply that self-executes and needs no panel.
- **Proceeds.** Follow the whitepaper's 80 % recycle / 10 % reporter / 10 % `__legal__`, or change
  the whitepaper. It must be reconciled with `slashing.rs`'s current 50/50 (Q12).

### E.6 Legacy reward sunset

From `gates.legacy_commit_reward_end`, `SensorDataCommit` scores 0. In particular the built-in
`{account}/system` CPU-temperature sensor stops earning. `CoverageReport` and tracker rewards are
unaffected.

### E.7 Activation gates (placeholders: ALL OFF)

```rust
/// crates/hone-types/src/sensor_obs_v1.rs  — mirrors Shin's SensorEvidenceV1Gate pattern.
pub struct SensorPluginsV1Gates {
    pub obs_accept:               Option<u64>, // new entry variants become valid
    pub stake_enforce:            Option<u64>, // sensor_min_stake enforced for rewards
    pub verified_rewards:         Option<u64>, // pool scores from sensor_fact:* (E.1)
    pub legacy_commit_reward_end: Option<u64>, // SensorDataCommit scores 0
    pub slashing:                 Option<u64>, // S1/S2 execute
}
pub const SENSOR_PLUGINS_V1_ACTIVATION_EPOCH: Option<u64> = None; // PLACEHOLDER — OFF
pub const SENSOR_PLUGINS_V1_GATES: SensorPluginsV1Gates = SensorPluginsV1Gates {
    obs_accept: None, stake_enforce: None, verified_rewards: None,
    legacy_commit_reward_end: None, slashing: None,
};
```

Rules:
- **Ordering:** `obs_accept ≤ stake_enforce ≤ verified_rewards == legacy_commit_reward_end ≤ slashing`.
  A unit test asserts the ordering.
- **Hard-fork nature.** New `LedgerEntry` variants cannot be deserialized by old binaries. Every
  node must run the new release (enforce with `chain_param:min_node_version`) **before**
  `obs_accept`. Nodes must not gossip the new variants on `hone/entries` before the gate.
  Pre-gate observations travel on a separate LOCAL topic (§H Phase 2).
- **Off is off.** With a gate at `None`, the apply path rejects the new variants and the reward
  driver is byte-for-byte today's code path. A replay test proves `balance_merkle_root` is
  unchanged.

### E.8 What stays off-chain

Raw samples, clips, NMEA/UBX logs, dump1090 frames, NUT polls and Meshtastic packets. Also off-chain:
full decode outputs (only `result_hash` and the detection summary go in the job/fact), fine
location and salts, the scheduler, budgets, VAD/prescreen, dashboards, the existing API-side
cross-validation, and data delivery to buyers (payment stays on-chain via `SensorDataPurchase`).

---

## F. Privacy

### F.1 Audio: speech never leaves the device (LOCAL, mandatory for audio-bird)

1. **RAM-only capture.** Audio is captured in 3-second windows into a RAM ring buffer. Nothing
   is written to disk before it passes the gate.
2. **Speech gate.** It runs on every window:
   - a voice-activity detector (WebRTC-VAD class, or Silero-VAD ONNX), plus
   - a speech class from a small on-device classifier. On tier ≥ 1 this can be the bird model's
     own "Human vocal" class, if the model has one.

   Any speech-positive window drops the clip **and one window on each side**. Only the counter
   `speech_dropped` survives. Thresholds favour dropping, so a false drop costs a bird and a
   false keep costs privacy.
3. **Bird-band prescreen.** Only clips with prescreen hits are retained and decoded.
4. **Retention.** Clip blobs are deleted once the decode job is `Paid` and the commit/reveal and
   claim windows have passed. The exception is an explicit owner opt-in to persist (the
   existing `persist_on_fs` job flag). In transit, clips are encrypted to the awarded worker's
   and verifiers' memo keys.
5. **Phones.** Audio is off by default. It needs an explicit, visible opt-in, and a persistent
   notification while capturing.
6. **Sensitive species.** Detections of species on a configurable sensitive list publish with a
   coarser `public_cell` (eBird-style obfuscation).
7. **Legal (open).** Recording laws vary by jurisdiction. Filtering out speech reduces the risk
   but does not remove it. This needs a legal review before mainnet (Q10).

### F.2 Location: coarse public cell plus a private commitment

- **`public_cell`** is an H3 cell. It is needed so neighbours can corroborate. Resolution per sensor:

  | H3 res | avg cell area | Default for |
  |---|---|---|
  | 5 | ~253 km² | phones / mobile |
  | 6 | ~36 km² | fixed sites (default) |
  | 7 | ~5 km² | opt-in fixed sites wanting stronger corroboration |
  | 3 | ~12 400 km² | `adsb` range rings only |

  Coarser cells give more privacy and weaker spoof resistance. The trade-off is per operator,
  within a min/max set by `chain_param`. An alternative to H3 is the existing CoverageReport-style
  lat/lon quantization (Q7).
- **`location_privacy_commitment`** (Shin's field) =
  `sha256("HONE:SENSOR-LOC:V1" || chain_id || sensor_id || lat_e7 || lon_e7 || alt_dm || salt32)`.
  It uses a 256-bit random salt, which prevents grid brute force. The salt is revealed only to a
  buyer under a license the owner accepted (ties into `SensorPurchaseReceiptV1.license_id`).
  - Fixed sites may keep one salt (they are static anyway).
  - **Phones rotate the salt daily**, so commitments cannot be linked across days.
- **Phones.** Home/work exclusion zones: nothing is published within X m of user-set points.
  Mobile observations may be published late, which conflicts with the settlement window. The
  proposal is a larger late window for tier 0 (Q15).
- **GNSS raw data from phones.** Only summary statistics (C/N0, AGC, clock-bias jumps). Never
  pseudoranges or positions.
- **ADS-B honesty note.** Aircraft data is public, but the *set of aircraft a receiver hears*
  roughly reveals where the receiver is. Operators should know this. A coarse `public_cell`
  does not hide it.
- **Meshtastic.** Positions of remote mesh nodes are never forwarded. Only their telemetry
  metrics are.

---

## G. Whitepaper

### G.1 Ready-to-paste section

> Proposed placement: new **§1.1.2**, directly after §1.1.1, with a one-line cross-reference from
> §2.2 Verasens. Placeholder constants are named, not valued.

```markdown
### 1.1.2 Sensor Plugins and Verified Real-World Data

A chain that pays for observations of the physical world has to be able to check them. A signed
reading proves only that a device key said something; it does not prove the device was where it
claims, when it claims, measuring what it claims. HONE therefore pays for **verified
observations**, not for readings.

**Sensing is built into the node.** Sensors are not separate applications that post data to an
API. They are **sensor plugins** compiled into the node binary — GNSS quality, ADS-B aircraft
reception, environment, power, and acoustic capture at launch — and they run under the same
scheduler as everything else the node does. That scheduler has one fixed rule: **sealing and
finality always come first.** Sensing and AI work use only the spare capacity left over, sized
to the machine's hardware tier, and step back automatically when the node's seal latency rises.
A sensor that slows the clock is not a sensor HONE wants.

**Time comes from the sky, not the CPU.** Every observation is stamped by a GNSS receiver — a
USB GPS dongle, a phone's satellite clock, or a mesh radio's GPS — and states its time source
and uncertainty. A node's own clock is not evidence.

**One signed observation per epoch.** Each plugin produces at most one observation per sensor
per epoch: a GNSS timestamp, a coarse public location cell, a private commitment to the exact
location, the sensor kind, a compact summary of the values, and the hash of any evidence kept
off-chain. The whole observation is signed by the device's enrolled key. Raw data never goes on
chain; its hash does.

**Heavy sensing is two jobs.** Some observations need a model to interpret them. A microphone
records a few seconds of birdsong; turning that into a species list is AI work. HONE splits it in
two. The **capture job** runs on the device with the microphone: it records, discards anything
containing human speech before it ever touches disk, hashes and signs the clip. The **decode job**
is posted to HONE's inference market like any other job: a different node runs the model,
verifier nodes re-run the same model on the same clip, and the decoder is paid when they agree.
Both the capturer and the decoder earn. Neither can verify itself.

**Verification depends on what is being measured.**

| Observation | How the chain checks it |
|-------------|------------------------|
| Bird and wildlife audio | Independent re-run of the decode model on the stored clip |
| GNSS jamming and spoofing | Agreement of independent nearby receivers, and the integrity figures aircraft broadcast about their own GNSS |
| Power outages | Agreement of independent nearby nodes inside the same time window |
| Aircraft reception | Overlap with aircraft heard by other receivers in range |
| Air pressure | Correlation with neighbouring stations |

An observation that no one else can confirm is still recorded, and may still be sold as
unverified data, but it earns nothing from the sensor pool. A lone report is never punished —
a real local event and a lie look the same from one sensor — it simply is not paid.

**Stake, and what is slashable.** Every rewarded sensor is backed by a HONE stake of at least
`sensor_min_stake`. Only offences the chain can prove from signed data are slashed — a device
signing two different observations for the same epoch, or a witness signing two different
verdicts. Disagreement alone lowers a sensor's reputation; it does not take its stake.

**Privacy is the default.** Speech is filtered on the device and never transmitted. Public
locations are coarse cells; exact locations exist only as salted commitments revealed to a buyer
the operator has agreed to. Phones rotate those commitments and honour exclusion zones.

**Activation.** Every consensus rule in this section takes effect at a published activation
epoch (`SENSOR_PLUGINS_V1_ACTIVATION_EPOCH`) after all nodes have upgraded. Until then, sensor
rewards follow the legacy commit rules.
```

### G.2 Exact whitepaper sections that need edits (`docs/HONE_WHITEPAPER.md`)

| Section | Line (approx.) | Edit |
|---|---|---|
| Abstract, ¶1 | ~13–18 | "reporting a sensor reading that a subscriber is paying for" → "reporting a verified observation of the physical world". |
| §1.1 Proof of Compute: "Sensors/IoT" bullet | ~68–70 | Replace "Baseline epoch reward for uptime" with "reward for observations that pass per-kind verification (§1.1.2)". |
| §1.1 "Verifiers" bullet | ~72–76 | Add re-run verification of classifier decode jobs. |
| §1.1.1 Embedded Inference | ~99–145 | (a) "any verifier node can re-run the same job" does not match the code: `main.rs` uses an LLM judge. Either soften the wording to roadmap, or ship the re-run verifier (§D.3) first. (b) Add sensor plugins to the capability-provisioner paragraph. (c) Add non-chat classifier models to the model-agnostic paragraph. (d) `ModelManifestPublish` / `ModelUsageAttest` are not on this branch: mark them as roadmap or point to where they live. |
| New §1.1.2 | after ~145 | Paste G.1. |
| §1.2.2 "What fills the recycle fund", Slash proceeds | ~263 | Add sensor slashes. Reconcile 80/10/10 with `slashing.rs` 50/50. |
| §1.3 Account Model, `hd` device row | ~319 | Mention versioned device keys (`device_key_version`) and key rotation. |
| §2.2 Verasens | ~486–516 | (a) Entry table: add `SensorObservationV1`, `SensorWitnessVouchV1`, `SensorEquivocationV1`; mark `SensorDataCommit` as legacy. (b) "earn IoT pool emissions pro-rata to verified readings": define "verified" by pointing to §1.1.2. (c) "Sensor registration requires a HONE stake" is not enforced in consensus today: say so or gate it. (d) Gateway split: relay must be device-signed. (e) Revenue: add decode-job fees. |
| §3.3 Monetization Path, Verasens bullet | ~671–673 | Add verified-data premium and decode demand. |
| §5 Governance | ~742–765 | List `sensor_min_stake`, the cell-resolution bounds, and the activation gates as governed parameters. |

Related non-whitepaper docs to update when this lands: `docs/VERASENS_PROTOCOL.md`,
`docs/CHAIN_CONSTANTS.md`, `docs/ROLE_MATRIX.md`, `docs/DEVICE_ROADMAP.md`.

---

## H. Phased implementation plan

Each step is small, has a check that an observer can run from outside (curl, logs, hash compare),
and does not touch consensus until Phase 4. Phases 0–3 are LOCAL and safe on the live chain.

### Phase 0 — Pure types and fixes on paper (no runtime change)

| Step | Deliverable | Test |
|---|---|---|
| 0.1 | Merge Shin's `sensor_evidence_v1.rs` (after his sign-off). Add `sensor_obs_v1.rs` with summaries, canonical bytes, binding rule, gates (all `None`), and the ordering assertion. | `cargo test -p hone-types`; golden vectors for every summary variant; gates-off test. |
| 0.2 | Write the regression test for A.3 #4: re-date a signed `SensorDataCommit` / swap `gateway_account`, then apply. | The test demonstrates (or refutes) the issue. No fix shipped in this step. |
| 0.3 | Write the replay harness: rebuild state from blocks on two data dirs, compare `balance_merkle_root`. | Reused by every later phase as the "off is off" proof. |

### Phase 1 — Observer-only plugins (LOCAL; no ledger writes)

| Step | Deliverable | Observer test |
|---|---|---|
| 1.1 | `sensor_plugins` host + scheduler skeleton behind `HONE_SENSOR_PLUGINS` (empty = off). `GET /api/sensor-plugins/status` shows plugins, devices, budgets, `SealPhase`, degrade level and time source. | `curl /api/sensor-plugins/status`. Seal timing in the clock logs is unchanged with the host on vs. off over 100 epochs. |
| 1.2 | `time.rs` gpsd client (TCP 2947 JSON). Operator step on nebra: VK-162 + gpsd + chrony. | `status.time.source == GnssNmeaSerial`. The `chronyc tracking` offset is reported. |
| 1.3 | `power` plugin (NUT `upsd` TCP 3493 `LIST VAR`). Observations go to `data/sensor_obs/{epoch}.jsonl` and `GET /api/sensor-plugins/observations?epoch=N`. | Unplug the UPS: `OnBattery` plus an outage window appears within one epoch. `freq_resolution_mhz` is reported honestly. |
| 1.4 | `gnss-quality` plugin (gpsd SKY/TPV; UBX MON-HW / NAV-STATUS where the receiver supports it). | Cover the antenna with foil: C/N0 drops and `FixLost` is logged. |
| 1.5 | `environment` plugin: BME280/680 or SCD41 via MCP2221A (`hid-mcp2221` gives `/dev/i2c-N`) on nebra; Meshtastic serial API ingest from a Heltec V4 / RAK4631 / T1000-E. | Pressure matches the nearest METAR within a few hPa (checked off-chain). Meshtastic `EnvironmentMetrics` appear with `source = Meshtastic{node_num}`. |
| 1.6 | `adsb` plugin (dump1090 `aircraft.json` poll; NIC/NACp feed into `gnss-quality`). | Aircraft count matches the dump1090 web UI. Sighting tokens are stable for the same input. |

### Phase 2 — Signed observations, off-ledger gossip, shadow verification (LOCAL)

| Step | Deliverable | Observer test |
|---|---|---|
| 2.1 | Device keys via the existing `SensorKeyRegister`. The host signs `SensorEvidenceClaimV1` locally. | Signature verifies with the enrolled key through a CLI check. |
| 2.2 | Gossip signed observations on a NEW topic `hone/sensor-obs` (not `hone/entries`, so old nodes ignore it), rate-limited by the budget. | Two nodes list each other's observations at `/api/sensor-plugins/observations?epoch=N`. |
| 2.3 | Shadow evaluator: every node runs §E over gossiped observations and serves `GET /api/sensor-plugins/shadow-facts?epoch=N` with a `facts_root`. It also logs shadow sensor rewards next to the legacy rewards. | **Determinism gate:** ≥ 2 nodes report identical `facts_root` for ≥ 2 880 consecutive epochs (1 day). False-positive and corroboration rates are published. |

### Phase 3 — audio-bird (LOCAL, then testnet market)

| Step | Deliverable | Observer test |
|---|---|---|
| 3.1 | Capture, speech gate and prescreen, local only. | Speak near the mic: `speech_dropped` increments and **no clip file exists on disk** (`find` on the data dir). |
| 3.2 | `classifier` engine backend (tract/ONNX), model pinned by sha256, local decode. | **Cross-CPU determinism:** the same clip on x86 and aarch64 gives the same `DecodeResultV1` hash, or a measured tolerance that fits in one bucket. |
| 3.3 | Blob fetch by hash (closes D1 for this job type) and the re-run verifier mode for `cls:` jobs, on **testnet**, using `sd:` job ids with the existing market entries. | A testnet job runs Posted → Awarded → Completed → Verified → Paid with ≥ 2 re-run verifiers. A tampered result is rejected. |

### Phase 4 — Consensus on testnet behind gates

| Step | Deliverable | Test |
|---|---|---|
| 4.1 | `LedgerEntry` variants and apply checks (§C.2); gates set on testnet only. | Gates-off replay on a mainnet snapshot: `balance_merkle_root` is identical (0.3 harness). |
| 4.2 | Stake enforcement, `sensor_fact` settlement, and the reward driver reading facts. | Testnet: verified-only rewards. The legacy system sensor earns 0 after the gate. |
| 4.3 | `SensorEquivocationV1` slashing on testnet. | Submit two conflicting claims: deterministic slash on every node. |

### Phase 5 — Mainnet activation (coordinated)

Steps, in order:
1. Bump `min_node_version`.
2. Announce the epochs.
3. Set `obs_accept`, then `stake_enforce`, then `verified_rewards` together with
   `legacy_commit_reward_end`.

### Phase 6 — Slashing on mainnet

Turn slashing on only after at least 2 weeks (~40 000 epochs) of mainnet facts show an
acceptable false-positive rate.

---

## Appendix — Device notes for the first plugins

| Device | Path into the node | Notes and unknowns |
|---|---|---|
| VK-162 (u-blox 7 or M8030 variant) | USB CDC-ACM → gpsd | No PPS. Jamming indicators depend on the chip/firmware exposing UBX MON-HW. Spoof-detection state is M8-class only. To verify on the actual unit. |
| Phone GNSS | Android `GnssClock` / `GnssMeasurement` → `rust/hone-android` | Raw measurements need a supporting device. The summary only is published. |
| RTL-SDR (NESDR Smart v5) | dump1090 (owns the SDR) → JSON poll | One plugin owns the SDR. `rtl_433` would need a second SDR or time-sharing. |
| Heltec V4 / RAK4631 / SenseCAP T1000-E | USB serial, Meshtastic protobuf serial API | Mesh telemetry is **not end-to-end signed** per device. The ingesting hone node is the signer of record and the mesh node id is recorded. Trust class: relayed (Q14). |
| BME280/680, SCD41 | MCP2221A USB-I2C on nebra (`hid-mcp2221` kernel driver), or native I2C | nebra (CM3+, 1 GB) is a sensing host only. No decode there. |
| UPS | NUT (`upsd`) | `input.frequency` resolution varies by model. Many report 0.1 Hz. |
| Microphone | ALSA/cpal; phones via the Android audio API | Speech gate is mandatory (§F.1). |

---

## Open questions for Shin

1. **Envelope.** Can every plugin observation use your `SensorEvidenceClaimV1` unchanged, with
   plugin version, cell, time attestation, relay and decode-job id bound through
   `reading_batch_commitment`? Or do you want those fields in the claim itself (a V2 claim)?
2. **Eligibility snapshot and reputation.** Is it OK for every node to compute the snapshot
   deterministically from state at the seal of `E` (no authority)? Where should sensor
   `reputation` come from? It does not exist today; `node_rep` is inference-only.
3. **Implicit support.** Can co-observations (the CoverageReport pattern) count as support inside
   your evaluator, alongside explicit `SensorEvidenceVouchV1`? This avoids n² vouch entries.
4. **Payout weight.** Should the reward be a flat `KIND_BASE` once `FinalizedSupported`, or
   proportional to `finalized_payout_weight_v1` (stake × reputation of supporters)? The latter
   pays more where rich witnesses cluster.
5. **Stake source.** Should the sensor stake come from `NodeRoleStake{role:"sensor"}`,
   `DeviceYieldStake` per device, or a new per-`sensor_id` bond? Is 2 HONE per sensor right?
6. **Device key versioning.** Is it OK to derive `device_key_version` from an enrollment counter
   in `sensor_devkey:{id}` state, with no entry shape change?
7. **Location cells.** H3 (adds an `h3o`-style dependency into consensus), or CoverageReport-style
   lat/lon quantization? What default resolution and bounds?
8. **Legacy.** Do you accept A.3 #1/#4? Should `SensorDataCommit` get a v2 signed message (epoch
   + gateway) before the sunset, and when should the built-in system sensor stop earning?
9. **Decode economics.** Who funds decode `max_fee` (the capturer, a protocol subsidy from the
   sensor pool, or buyers)? What value score do classifier jobs get?
10. **Model licence.** BirdNET model weights are, to our understanding, released under a
    non-commercial licence (CC BY-NC-SA). Is paid decoding compatible with that? Should we use an
    alternative classifier with a permissive licence? Please verify. A legal check on audio
    recording is also needed before mainnet.
11. **Verifier.** Do you agree to a deterministic re-run verifier mode for `cls:` jobs (keeping the
    LLM judge for chat jobs), and to correcting §1.1.1 wording until re-run exists for chat?
12. **Slashing.** Which proceeds split is canonical: the whitepaper's 80/10/10 or `slashing.rs`
    50/50? Is a self-executing `SensorEquivocationV1` slash, with no clock-staked reporter and no
    panel, acceptable?
13. **Grid frequency.** Should grid frequency be DataOnly until there is mHz-resolution hardware,
    and should we specify that hardware?
14. **Meshtastic relays.** Mesh telemetry is not device-signed end to end. Should it be rewarded at
    a lower trust class (with a gateway split), or should only directly attached sensors earn?
15. **Phones.** Late publication for privacy vs. the settlement window. Is a longer late window for
    tier 0 acceptable?
16. **Sequencing.** Do you agree with the gate ordering and the Phase 2 determinism gate (identical
    `facts_root` on ≥ 2 nodes for a full day) as the bar before any consensus code merges?


## Context from Josh (2026-10-23)

- Sensor stake is intentionally NOT enforced during bootstrap, so the network can grow. Keep sensor_min_stake advisory until a later activation epoch.
- The network is closed: only Josh and Shin run nodes and can update the chain. The gateway/reward-farming findings are hardening work to finish before the network opens to the public, not live emergencies.
