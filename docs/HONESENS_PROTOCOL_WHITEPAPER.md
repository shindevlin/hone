# HoneSens Protocol

### Signed Sensor Data Recorded on a Proof-of-Compute Chain

**Shin Devlin**
**Version 1.1, December 2026** (Version 1.0, April 2026, was published as the Verasens Protocol)

---

> **Name and scope.** HoneSens was formerly called Verasens. Since 4 December 2026 HoneSens is the name for all of Hone's device and sensor data work. Chain entry types and on-chain fields keep their original names.
>
> **How to read this paper.** Sections 1 to 8 describe what the HONE node does today, checked against `rust/hone-node` on 4 December 2026. Anything that is designed but not built, and every economic idea that is not in the code, is in section 9, **Proposals (not live, need Josh's go)**. A short reference of what runs is in [HONESENS_PROTOCOL.md](HONESENS_PROTOCOL.md).

---

## Abstract

HoneSens is the sensor data layer built into the HONE chain. Devices and sensors are registered on chain, each device signs its own readings with an Ed25519 key enrolled by its owner, and the chain records those readings or batch hashes with the epoch they landed in. Sensor owners are paid each epoch from the chain's sensor pool, gateways that relay a sensor's data share that reward, and buyers can pay an owner directly for a batch. No contract or broker is involved: every step is a native ledger entry.

---

## 1. Why

Most sensor data today passes through a cloud broker. The broker holds the data, the buyer has to trust that a reading is what the device sent, and the device owner earns nothing from the data their hardware collects. HoneSens replaces the broker with signatures: a reading is signed by the device that produced it, recorded on a public chain, and can be checked by anyone later without asking a third party.

Other networks cover parts of this. Helium pays for radio coverage but not for the data itself. Filecoin and Arweave store content but have no notion of a registered device. HoneSens puts device identity, signed data and payment for that data on one chain.

---

## 2. Architecture as built

```
Device (GPS, SDR, LoRa or mesh radio, Flipper, phone)
   |  signs with its enrolled Ed25519 device key
   v
Recorder or gateway (for example the hone-meshtastic recorder on nebra)
   |  SensorReading, or SensorDataCommit with the batch's SHA-256
   v
HONE node: checks the signature, applies at epoch seal, stores the record
   |
   v
Explorer and API: /api/sensors, /api/sensor-commits, /api/sensor-batch/:hash
```

### 2.1 Device identity

The owner registers a sensor with `SensorRegister` and enrolls the device's public key with `SensorKeyRegister`, both signed once with the owner's posting key. From then on every `SensorReading` and `SensorDataCommit` for that sensor must be signed by the device key, and a device can only submit for the account it was enrolled under. The owner's key never has to live on the device. Registering a new key rotates it; registering an empty key revokes it. A sensor with no enrolled device key is signed by the owner's posting key instead. A sensor entry is never accepted unsigned.

### 2.2 Data on chain and off chain

A `SensorReading` carries one value, a data hash and free-form JSON metadata (the ingest convention puts `class`, `lat`, `lon` and a payload there). A `SensorDataCommit` carries only the SHA-256 of a batch and its reading count, capped at 10,000 readings per sensor per epoch. The same batch is accepted once, however many gateways relay it.

The batch body is kept off chain by whoever recorded it. A node that holds batch files in `HONE_SENSOR_BATCH_DIR` serves them at `GET /api/sensor-batch/:hash`, and only when the file's SHA-256 matches the hash on chain, so what comes back is exactly what was committed. There is no shared storage layer for batches yet.

### 2.3 Gateways

A `SensorDataCommit` may name a `gateway_account`. When it does, that commit's reward is split 60% to the sensor owner and 40% to the gateway (`GatewayRewardSplit`). Gateways also send `GatewayHeartbeat`, which records their last heartbeat epoch; the heartbeat itself earns nothing.

### 2.4 Plausibility checks

GNSS readings that imply movement faster than 300 m/s between consecutive epochs are rejected. When a commit arrives through `POST /api/sensor/commit`, the receiving node cross-checks it against other submissions for that sensor and epoch (2 of N) and counts a strike when it is unconfirmed. These views (`/api/sensors/:sensor_id/consensus/:epoch`, `/api/sensors/:sensor_id/strikes`) are kept by that node; they are not agreed chain state and do not change rewards.

---

## 3. Entry types

| Entry | Signed by | What it does |
|---|---|---|
| `SensorRegister` | owner (posting) | Registers a sensor: id, owner, type, optional location and metadata |
| `SensorKeyRegister` | owner (posting) | Enrolls, rotates or revokes the device key |
| `SensorVouch` | voucher | Recorded in the ledger; no reputation score is computed from it yet |
| `SensorReading` | device key, or owner (posting) | One signed reading |
| `SensorDataCommit` | device key, or owner (posting) | Batch hash and reading count, optional gateway |
| `SensorSummary`, `CoverageReport` | owner | Summaries and coverage records |
| `SensorSeatRegister`, `SensorSeatTransfer`, `SensorSeatSet` | owner | Sensor seats |
| `DeviceKeyRegister` | owner (posting) | Recorded in the ledger only |
| `DeviceYieldOptIn`, `DeviceYieldOptOut` | device owner | Allow or stop others staking on a device |
| `DeviceYieldStake` | staker (active) or delegate | Locks HONE against an opted-in device |
| `DeviceYieldUnstake` | staker | Returns the stake immediately (no unbonding period) |
| `GatewayHeartbeat` | gateway owner (posting) | Records gateway liveness |
| `StorageHeartbeat` | storage node | Proves bytes held through a Merkle range challenge |
| `SensorDataPurchase` | buyer (active) | Buyer pays an owner for a batch |
| `SensorReward`, `GatewayRewardSplit`, `StorageReward` | system, at seal | Reward payouts |

Exact fields are in `rust/hone-node/crates/hone-types/src/entry.rs`.

---

## 4. Rewards as coded

### 4.1 The sensor pool

Each epoch the node divides its activity pool among nine work pools: inference, storage, sensor, verify, service, mempool, tracker, LinkGit and LinkGit builds. Each pool's share is proportional to how busy it was against its calibration target, so the sensor pool grows and shrinks with sensor activity. There is no fixed percentage set aside for sensors or IoT. Unused share goes to the recycle fund.

### 4.2 Sharing the sensor pool

Every sensor with a `SensorDataCommit` in the epoch earns in proportion to its score. The score depends on the declared type: `continuous` grows with the square root of the reading count, `event`, `sampled` and `pulse` each have their own curve and cap (`sensor_score` in `emission.rs`). While fewer sensors are active than the pool's critical mass, the pool pays out only part of its share. Staked HONE does not change a sensor's reward.

### 4.3 Device yield stakes

A device owner can opt a device in to yield staking; others can then stake HONE on it. The stake is held on chain and returned on unstake. It earns stakers a share of the premium when someone overbids the device's hardware claim (overbids must be at least 1.5 times the current claim). It does not feed the sensor pool.

### 4.4 Buying data

`SensorDataPurchase` moves the buyer's fee: **80% to the sensor owner and 20% to the recycle fund.** No share goes to storage or to a protocol account today.

### 4.5 Slashing

There is no automatic slashing for bad sensor data. Strikes (section 2.4) are kept per node and take no stake.

---

## 5. Privacy as built

Every sensor entry is public: sensor id, owner, epoch, counts, hashes and any metadata the device puts in a reading. Batch bodies are as public as the node or recorder that holds them chooses to make them. Owners who want privacy should use pseudonymous sensor ids and keep batch bodies off public nodes. Encrypted readings are a proposal (section 9).

---

## 6. GNSS corrections

`rust/hone-gnss-capture` is a prototype base-station tool. It listens for RTCM3 frames from a GNSS receiver, checks them (preamble, length, CRC-24Q), can forward them to outside NTRIP casters, and posts `SensorRegister` and `SensorDataCommit` to the local node every N frames (`HONE_GNSS_CHAIN_INTERVAL`). As written it is not a workspace member, its commits hash the frame type, size and time rather than the correction data, and it sends them with an empty signature, which the node now rejects. It needs device-key signing and a real batch before it can record on the live chain. A paid correction network built on it is a proposal (section 9).

---

## 7. Protocol accounts and ownership

The chain has no special handling for protocol accounts. They are ordinary named accounts whose keys their owner holds.

| Account | Live chain, 4 Dec 2026 |
|---|---|
| `verasens` | Exists (created at epoch 348,745). Listed in `genesis-required-accounts.txt` as owned by shindevlin. |
| `verasens-registry` | Does not exist. |
| `honesens`, `honesens-registry` | Do not exist yet. Their creation is prepared and waits on Josh's signature. |

No code sends fees to these accounts or reads them. Ownership can move the same way as any account: `AccountUpdateKey` rotates its keys, and the code lives in the HONE repository.

---

## 8. Implementation

- **Chain side.** `rust/hone-node`: entry types in `crates/hone-types/src/entry.rs`, signature rules in `src/tx.rs` (`check_sensor_signature`), state in `src/chain.rs`, rewards in `src/main.rs`, scoring in `crates/hone-types/src/emission.rs`.
- **API.** `GET /api/sensors`, `GET /api/sensor/:id`, `POST /api/sensor/register`, `POST /api/sensor/key-register`, `POST /api/sensor/commit`, `POST /api/sensor/vouch`, `POST /api/sensor/summary`, `POST /api/coverage/report`, `GET /api/sensor/usefulness/:owner`, consensus, strikes, seats, `POST /api/gateway/heartbeat`, `GET /api/gateway/:id`. On main but not yet on the live node: `GET /api/sensor-commits`, `GET /api/sensor-batch/:hash`.
- **Aggregation service.** `rust/honesens`, on branch `ash/verasens-aggregation-1204` (not merged): groups readings by sensor class, place and time window, returns count, mean, min, max, p50 and p95 with verified and unverified counts and per-reading provenance, under `/api/honesens`. It saves its index to disk when `HONESENS_STATE_PATH` is set, so a restart neither loses nor double counts readings. It is not yet fed from a live node.
- **Recorder.** The hone-meshtastic device recorder runs on nebra and commits readings for 7 enrolled sensors (GPS, SDR, LoRa and mesh), quiet readings included.

---

## 9. Proposals (not live, need Josh's go)

Everything here was in Version 1.0 of this paper or in other HONE documents, but is **not in the code**. None of it is live. Numbers are kept as they were proposed so they can be decided; nothing here changes a token, reward or fee value.

### 9.1 Economics

- **A fixed IoT pool of 8% of each epoch's reward.** Version 1.0 said 8% of every epoch's reward would go to an IoT pool. The code instead sizes the sensor pool by activity (section 4.1).
- **A storage pool of 12%, and a 15% storage share of each data purchase.** Neither is coded. Purchases pay 80% owner and 20% recycle; the comment in `entry.rs` that mentions a 15% storage share does not match the code.
- **Stake-weighted sensor rewards**, `reward_weight = readings × log10(1 + stake)`. Not coded; stake does not affect sensor rewards.
- **Gateway rewards by unique sensors relayed, and heartbeat rewards.** Not coded; gateways earn only the 40% split on commits that name them.
- **Protocol revenue to the `verasens` (now `honesens`) account**: a share of each data commit fee and of storage rewards. Not coded; no code pays these accounts.
- **Data query fees** charged per API call, and **a HONE stake to register a sensor**. Not coded; sensor queries are free and registration needs no stake.
- **A 72-epoch unbonding period** for device yield stakes. Not coded; unstake is immediate.
- **Rover subscriptions to GNSS corrections** paid per epoch in HONE. Not coded.

### 9.2 Features

- **hone-fs storage of batches**, with `StorageHeartbeat` proving that sensor batches specifically are held, and the binary blob format from Version 1.0. Not built; `StorageHeartbeat` proves general storage.
- **`SensorAccessGrant`** for encrypted readings, using the same key approach as LinkGit private repositories. No such entry type exists.
- **Reputation from `SensorVouch`.** Vouches are recorded but not scored.
- **On-chain dispute resolution** for faked data, and **multi-observer consensus** for high-value readings.
- **A data marketplace** where buyers find streams by type, place and price.
- **Hardware certification** for HoneSens-native devices, a mobile SDK, and export to outside oracle networks.
- **`verasens-registry` / `honesens-registry` as the anchor for all sensor records.** Sensor records are stored under `sensor:<id>` and do not reference any registry account.

The current plan and order of this work is kept in the HoneSens roadmap.

---

## Appendix: changes from Version 1.0

- Renamed Verasens to HoneSens.
- Entry type table and field descriptions now follow `entry.rs` (Version 1.0 described fields such as `cid`, `device_sig`, `sensor_count` and `merkle_root` that the entries do not have).
- The API section lists the real routes (Version 1.0 listed `/api/sensors/{id}/commits`, which does not exist).
- Rewards, purchase split, staking and storage now describe the code; the earlier figures moved to section 9.
- Account section says which protocol accounts exist on the live chain. Version 1.0 said `verasens` and `verasens-registry` were seeded at genesis block 0; only `verasens` exists.
- `hone-gnss-capture` described as the prototype it is.

---

*HoneSens Protocol, Version 1.1, Shin Devlin, December 2026. Part of the HONE native protocol suite. See also: [Freeport Protocol Whitepaper](FREEPORT_PROTOCOL_WHITEPAPER.md), [LinkGit Protocol Whitepaper](LINKGIT_PROTOCOL_WHITEPAPER.md).*
