# Native Protocol Businesses

## Overview

HONE ships with three protocol businesses baked in from genesis: Freeport, HoneSens (formerly Verasens), and LinkGit. They are not add-ons, not third-party integrations, and not future roadmap items. They exist from block 0.

**Why native matters:**

- No bridge required — every transaction settles directly on the HONE chain
- No separate token — fees, escrow, and staking all flow through HONE
- Immediate liquidity — protocol activity generates real token demand from day one
- Every node is infrastructure — every node operator earns fees from all three protocols simultaneously

Each protocol is independently valuable. Each is also independently licensable. Together they give HONE three separate, non-correlated demand drivers, any one of which would justify the chain on its own.

---

## Freeport

**What it is:** Freeport is a sovereign marketplace protocol. It enables stores, products, orders, escrow, and encrypted digital product delivery entirely on-chain.

**What it does:**

- Merchants create storefronts and list products via `StoreUpdate` and `ProductCreate` / `ProductUpdate`
- Buyers place orders and pay into escrow via `OrderPlace`
- Sellers fulfill, and escrow releases automatically or via `EscrowRelease`
- Disputes handled via `OrderDispute` and `OrderCancel`
- Digital goods delivered encrypted via the `seek` / `hide` key roles
- Flash sales via `FlashSale` — time-bounded price drops committed on-chain

**Key entry types:** `StoreUpdate`, `ProductCreate`, `ProductUpdate`, `OrderPlace`, `OrderFulfill`, `OrderCancel`, `OrderDispute`, `EscrowRelease`, `FlashSale`

**Key roles:** `posting` (storefront), `memo` (purchase intent), `active` (payment key), `seek` (auto-delivery), `hide` (receive encrypted goods)

**Revenue model:**

- Escrow settlement fees charged on every completed order
- Storage fees for active product listings
- Every purchase locks HONE in escrow for the duration of the transaction — driving sustained token lock-up proportional to commerce volume

**Standalone potential:** Freeport could be extracted and deployed as a standalone sovereign marketplace chain or licensed to an existing L1 as a commerce module. The escrow mechanics, dispute resolution, and encrypted delivery pipeline are a complete product. See [FREEPORT_PROTOCOL_WHITEPAPER.md](FREEPORT_PROTOCOL_WHITEPAPER.md) for the full protocol specification.

---

## HoneSens

HoneSens (formerly called Verasens) is the name for all of Hone's device and sensor data work. What it does today, checked against the code on 4 Dec 2026, is in [HONESENS_PROTOCOL.md](HONESENS_PROTOCOL.md).

**What it is:** a sensor and device data layer built into the HONE chain. Devices are registered on chain, sign their own readings, and their owners are paid for the data.

**What it does today:**

- Sensors register with `SensorRegister`; the owner enrolls each device's Ed25519 key with `SensorKeyRegister`
- Devices sign every `SensorReading` and `SensorDataCommit` with that key; a sensor entry is never accepted unsigned
- Sensor owners earn `SensorReward` from the sensor pool each epoch; a gateway named on a commit takes 40% of that commit's reward (`GatewayRewardSplit`)
- Buyers pay owners with `SensorDataPurchase`: 80% to the owner, 20% to the recycle fund
- Gateways send `GatewayHeartbeat` (recorded, no reward of its own); storage nodes earn from the storage pool with `StorageHeartbeat`
- `SensorVouch` and `DeviceKeyRegister` are recorded in the ledger only; `DeviceYieldStake` locks HONE against a device but does not change sensor rewards

**Key entry types:** `SensorRegister`, `SensorKeyRegister`, `SensorReading`, `SensorDataCommit`, `SensorDataPurchase`, `SensorVouch`, `DeviceKeyRegister`, `DeviceYieldStake`, `GatewayHeartbeat`, `StorageHeartbeat`

**Revenue today:** sensor owners and gateways earn from the sensor pool and from purchases. No fee goes to a HoneSens protocol account.

**Proposals (not live, need Josh's go):** data query fees, a HONE stake to register a sensor, fees to gateway and storage operators for relaying and holding sensor data, and protocol revenue. See section 9 of [HONESENS_PROTOCOL_WHITEPAPER.md](HONESENS_PROTOCOL_WHITEPAPER.md).

**Standalone potential:** HoneSens could be licensed as a standalone data-integrity layer for supply chain, environmental monitoring or industrial sensing.

---

## LinkGit

**What it is:** LinkGit is a decentralized git protocol. It stores repositories as content-addressed objects on HONE-FS and records all ref updates on-chain.

**What it does:**

- Repositories created and anchored on-chain via `LinkGitRepoCreate`
- Branch and tag updates committed as on-chain refs via `LinkGitRefUpdate`
- Access control managed on-chain via `LinkGitAccessGrant` and `LinkGitAccessRevoke`
- Private repositories encrypted via the `hide` key — only holders of the corresponding `seek` key can read
- Storage extended or pruned via `LinkGitStorageExtend` and `LinkGitPruneProof`
- Mirror protocol: developers push simultaneously to LinkGit and GitHub — LinkGit is the canonical, censorship-resistant record; GitHub is the convenience mirror

**Key entry types:** `LinkGitRepoCreate`, `LinkGitRefUpdate`, `LinkGitAccessGrant`, `LinkGitAccessRevoke`, `LinkGitPruneProof`, `LinkGitStorageExtend`

**Revenue model:**

- Per-object storage fees paid in HONE for every blob, tree, and commit stored on HONE-FS
- Private repository fees for encrypted repos using the hide/seek key mechanism
- Storage extension fees for repos that remain active past their initial paid period

**Standalone potential:** LinkGit could be sold as a decentralized GitHub alternative or licensed to any project needing censorship-resistant code storage. The mirror protocol design means zero workflow disruption — teams keep using existing git tooling while the on-chain record provides permanence and auditability.

---

## Monetization Rails

The three protocols create three separate, independent demand drivers for HONE:

| Protocol | Demand Mechanism | Token Lock |
|----------|-----------------|------------|
| Freeport | Every purchase locks HONE in escrow | Duration of transaction |
| HoneSens | Device yield stakes lock HONE against a device | While the stake is held |
| LinkGit | Storage fees paid in HONE per object | Ongoing per-repo |

Each of these operates independently. A collapse in e-commerce activity does not affect sensor data demand. A decline in IoT deployments does not affect code storage. The three demand drivers are non-correlated, which means the token has structural demand as long as any one of the three protocols has active users.

Combined, they make HONE a utility token in the strict sense: holding HONE is required to do things people want to do.

---

## Independence

Each protocol is native to HONE by choice, not by technical constraint.

Freeport's escrow mechanics, HoneSens's device staking model, and LinkGit's content-addressed storage could each be deployed on any chain with sufficient storage and scripting capability. They run on HONE because HONE was designed to support exactly this kind of work-denominated, fee-generating protocol from the start.

This also means each protocol has standalone licensing value. An enterprise that wants on-chain sensor data integrity but does not want to run a full HONE node could license HoneSens as a module. A company that wants censorship-resistant code storage could license LinkGit. A marketplace operator could license Freeport's escrow and delivery infrastructure.

Being native to HONE from genesis means these protocols are battle-tested on a live chain with real blocks, real fees, and real token mechanics — not whitepaper designs.
