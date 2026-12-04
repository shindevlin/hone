# HoneSens Protocol

**What runs today. Checked against the code on main, 4 December 2026.**

HoneSens (formerly called Verasens) is the name for all of Hone's device and sensor data work: devices and sensors registered on the HONE chain, readings they sign, rewards for that data, and the services that make it searchable. Since 4 December 2026 the name covers the whole area, not only the original protocol (Josh).

Everything below is a native HONE ledger entry handled in `rust/hone-node` (entry types in `crates/hone-types/src/entry.rs`, checks in `src/tx.rs`, state in `src/chain.rs`, rewards in `src/main.rs`). There is no contract and nothing to deploy. The on-chain entry types keep their original names. For the longer design write-up, see [HONESENS_PROTOCOL_WHITEPAPER.md](HONESENS_PROTOCOL_WHITEPAPER.md).

---

## Entry types that exist

### Registration and keys

| Entry | Signed by | What the node does |
|---|---|---|
| `SensorRegister` | owner's posting key | Stores the sensor record (`sensor:<id>`: owner, type, location, metadata, epoch). |
| `SensorKeyRegister` | owner's posting key | Enrolls the device's Ed25519 public key for that sensor. Registering again rotates the key; an empty key revokes it. |
| `SensorVouch` | the voucher | Kept in the ledger only. No reputation score is computed from it. |
| `DeviceKeyRegister` | owner's posting key | Kept in the ledger only. |

### Data

| Entry | Signed by | What the node does |
|---|---|---|
| `SensorReading` | the enrolled device key, or the owner's posting key if no device key is enrolled | One reading (value, data hash, JSON metadata). Never accepted unsigned. Pays the normal entry fee. GNSS readings that move faster than 300 m/s between epochs are rejected. |
| `SensorDataCommit` | the enrolled device key, or the owner's posting key | Commits a batch by its SHA-256 hash and reading count. At most 10,000 readings per sensor per epoch. The same batch is counted once, however many gateways relay it. Optional `gateway_account`. |
| `SensorSummary`, `CoverageReport` | owner | Summary and coverage records used by the explorer and the tracker pool. |
| `SensorSeatRegister`, `SensorSeatTransfer`, `SensorSeatSet` | owner | Sensor seats (a named slot a sensor fills). |

The chain stores only the batch hash and count. The batch body stays off chain. A node that keeps batch files in `HONE_SENSOR_BATCH_DIR` serves them at `GET /api/sensor-batch/:hash`, and only if the file's SHA-256 matches the hash on chain.

### Rewards (system entries, made at epoch seal)

| Entry | What it pays |
|---|---|
| `SensorReward` | A sensor owner's share of the sensor pool. |
| `GatewayRewardSplit` | When a commit names a gateway: 60% to the sensor owner, 40% to the gateway. |
| `StorageReward` | Storage nodes, from the storage pool (general storage, not sensor batches only). |

### Staking and liveness

| Entry | Signed by | What the node does |
|---|---|---|
| `DeviceYieldOptIn`, `DeviceYieldOptOut` | device owner | Lets others stake on a device. |
| `DeviceYieldStake` | staker's active key (or a DeviceYield delegate) | Locks HONE against a device that opted in. It does not change sensor rewards; stakers share the premium when someone overbids the device's claim. |
| `DeviceYieldUnstake` | staker | Returns the stake at once. There is no unbonding period. |
| `DeviceClaimStake`, `DeviceClaimUnstake`, `HardwareClaim` | owner | Hardware identity claims (overbid at 1.5x). |
| `GatewayHeartbeat` | gateway owner's posting key | Records the gateway's last heartbeat epoch. It earns nothing by itself. |
| `StorageHeartbeat` | the storage node | Proves bytes held (Merkle range challenge) and earns from the storage pool. |

### Selling data

| Entry | Signed by | What the node does |
|---|---|---|
| `SensorDataPurchase` | buyer's active key | Moves the fee from buyer to owner: **80% to the sensor owner, 20% to the recycle fund.** The comment in `entry.rs` mentions a 15% storage share; the code does not pay one. |

---

## How sensor rewards work

Each epoch the node splits its activity pool across nine work pools (inference, storage, sensor, verify, service, mempool, tracker, LinkGit, LinkGit builds). Each pool's share follows how busy that pool was, measured against a calibration target. There is no fixed percentage for sensors.

Inside the sensor pool, each sensor with a `SensorDataCommit` that epoch earns by its score. The score depends on the commit's declared type (`continuous`, `event`, `sampled`, `pulse`; see `sensor_score` in `emission.rs`). While fewer sensors than the critical mass are active, the pool pays out only part of its share and the rest goes to the recycle fund. Stake does not weight sensor rewards.

---

## API routes on main

| Route | What it does |
|---|---|
| `GET /api/sensors` | All registered sensors |
| `GET /api/sensor/:id` | One sensor |
| `GET /api/sensor-commits` | Recent commits, for the explorer's Devices page |
| `GET /api/sensor-batch/:hash` | A batch body, if this node keeps it |
| `POST /api/sensor/register` | `SensorRegister` |
| `POST /api/sensor/key-register` | `SensorKeyRegister` |
| `POST /api/sensor/commit` | `SensorDataCommit` |
| `POST /api/sensor/vouch` | `SensorVouch` |
| `POST /api/sensor/summary`, `POST /api/coverage/report` | Summaries and coverage |
| `GET /api/sensor/usefulness/:owner` | Proven and queued points for an owner |
| `GET /api/sensors/:sensor_id/consensus/:epoch`, `GET /api/sensors/:sensor_id/strikes` | Cross-checks and strikes, kept by the node that received the commit (not chain state) |
| `POST /api/sensor/seat/register`, `/transfer`, `/set`; `GET /api/sensor/seat/:seat` | Sensor seats |
| `GET /api/sensor/heard/:entry` | Which sensors heard an entry |
| `POST /api/gateway/heartbeat`, `GET /api/gateway/:id` | Gateways |

`/api/sensor-commits` and `/api/sensor-batch/:hash` are on main but not yet on the live node (it still runs 1.2.2; the upgrade waits on Josh's go). There is no dedicated route for `SensorReading`, `DeviceYieldStake` or `SensorDataPurchase`.

---

## Services around the chain

| Piece | Status |
|---|---|
| HoneSens aggregation service (`rust/honesens`) | On branch `ash/verasens-aggregation-1204`, not merged. Groups readings by class, place and time window, answers queries under `/api/honesens`, and can save its index to disk (`HONESENS_STATE_PATH`) so a restart loses nothing and counts nothing twice. Not yet fed from a live node. |
| Device ingester (hone-meshtastic recorder) | Running on nebra; commits GPS, SDR, LoRa and mesh readings for 7 enrolled sensors. |
| `rust/hone-gnss-capture` | A prototype. It is not a workspace member, and it posts commits with an empty signature, which the node now rejects, so it cannot commit to the live chain as written. Each commit hashes the frame type, size and time, not the RTCM3 data. |
| hone-fs storage of sensor batches | Not built. Batches live wherever the recorder keeps them. |
| `SensorAccessGrant` (encrypted readings) | Not implemented. No such entry type exists. |

---

## Protocol accounts

| Account | On the live chain |
|---|---|
| `verasens` | Exists (created at epoch 348,745, nonce 0, stake 0). It is listed in `genesis-required-accounts.txt` as an account owned by shindevlin. |
| `verasens-registry` | Does not exist. |
| `honesens`, `honesens-registry` | Do not exist yet. Creating them is prepared and waits on Josh's signature. |

No code pays a fee to any of these accounts and no code reads them. They are names held for the protocol.

---

*See also: [HONESENS_PROTOCOL_WHITEPAPER.md](HONESENS_PROTOCOL_WHITEPAPER.md), [NATIVE_PROTOCOLS.md](NATIVE_PROTOCOLS.md), [HONE_WHITEPAPER.md](HONE_WHITEPAPER.md) section 2.2.*
