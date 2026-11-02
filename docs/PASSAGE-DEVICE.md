# Passage puck firmware contract (v2)

Status: pre-work. No puck hardware exists yet. This is what any Passage firmware must do so the HONE tools (`passage-bench`, the passport builder, the chain) accept its data. It applies to:

- the **Seal** puck (RAK4631, sealed Li-SOCl₂, years);
- the **Live** puck (nRF9151 LTE-M/GNSS, LiFePO₄, rechargeable);
- any **stand-in** used before those exist: a RAK4631 WisBlock kit or a Heltec V4 with SHT45 / BME688 / SCD41 / accelerometer breakouts.

Tools and tests live in `rust/hone-passage`; the bench procedure is in `docs/PASSAGE-BENCH.md`. Format v1 was never deployed and is not supported.

## 1. Locked, always (production pucks)

A passport is a claim to strangers: buyers, insurers, customs. So **every production puck is Hone-locked**. There is no open option, unlike the Mini and Max.

- **Boots only Hone-signed firmware:**
  - Live (nRF9151): TrustZone, the key store and an immutable bootloader.
  - Seal (nRF52840): a signed-update bootloader in write-protected flash, plus readback protection.
- **One firmware image only:** the Passage firmware, with Meshtastic in client-mute. No multi-slot launcher. Any image Hone signs could use the device key, so sign only this one.
- **Device key:**
  - Seal: an Ed25519 key made inside a secure element (Microchip ATECC608B or NXP SE050, ~$1), so it can never be read out. The secure element also signs an attestation that the key belongs to a genuine Hone puck.
  - Live: the nRF9151 key store.
- **The chain decides what counts** (to build):
  - A `PassageOpen` should accept only pucks whose key was registered as attested.
  - The firmware build in each header (`fw_build`) must be on the chain allow-list.
- **Bench and stand-in units stay open.** Their keys are never attested, so they cannot produce a valid passport.

At boot the device prints `PSGKEY <public key hex>` and exposes it over BLE. `key_id` = the first 8 bytes of SHA-256(public key).

On chain:

- `SensorRegister` (`sensor_type: "continuous"`);
- `SensorKeyRegister` (`device_pubkey`). **Blocker:** this has no HTTP route yet.

## 2. Mounting and placement

The puck body has a **rubber-coated neodymium pot magnet** in its base.

| Placement | Where | Why |
|---|---|---|
| `wall` (1) | Container wall, on a flat spot: corner post, top rail or door frame (the panels are corrugated) | Measures the steel where container rain forms |
| `door` (2) | Door frame at the seam, with a small coupler across the gasket gap | The relay and antenna puck: the only spot where radio leaves a closed container |
| `cargo` (3) | Between bags, no magnet | Catches mold starting inside the cargo |
| `bench` (4) | Lab or bench test | — |

- The installer sets the placement over BLE at install. It goes in every batch header (byte 62).
- A typical container has one door puck, one or two wall pucks high up, and one or two cargo pucks.
- **Mount switch** (reed or hall sensor, ~$0.30): it closes when the magnet sits on steel. The `MOUNTED` flag goes on every record while it is closed. Mounted → not mounted is a removal; the passport counts removals and the bench warns on them.
- A wall or door puck that never reports `MOUNTED` fails the bench. This is the defence against a puck kept in a dry box.
- **Reefers:** the inside is aluminum or stainless steel, so magnets won't hold. Use the strap or adhesive mount and the `cargo` placement.
- The Live puck's GNSS won't get a fix inside a closed container. It picks one up at the door or yard, and LTE-M is limited to the door puck.

## 3. Sampling

One **record** per tick. On every record:

- air temperature and RH (SHT45);
- wall temperature: a contact probe through the magnet base, NTC 10k ±0.2 °C or TMP117, not needed in `cargo`/`bench` placements;
- motion (accelerometer, e.g. LIS2DW12 low-power mode with FIFO, a few µA).

| Model | Tick | Gas (BME688) | CO₂ (SCD41, power-gated single shot) |
|---|---|---|---|
| Seal | 600 s | every 2nd (20 min) | every 6th (hourly) |
| Live | 300 s | every record (5 min) | every 3rd (15 min) |

- **Motion** = RMS of (|acceleration| − 1 g) over the interval, in milli-g. Rough levels:
  - parked: ~0–5 mg;
  - ship roll and swell: tens of mg;
  - trucks: ~100+ mg.

  The passport counts hours with motion ≥ 15 mg as "moving". Pucks in the same container should agree. A real voyage moves for days; a box in an office doesn't. A drop or impact over the threshold also sets `SHOCK`.
- **Faults:** if a sensor fails, leave its value missing and set its fault flag (`FAULT_TRH`, `FAULT_CO2`, `FAULT_GAS`, `FAULT_PRESSURE`, `FAULT_WALL`, `FAULT_MOTION`).
- **Heater:** if RH has been ≥ 95 % for over an hour, run the SHT45 heater to clear creep, and set `HEATER` on the next record.
- **Battery:** voltage goes on every record (0 if not measured). Set `LOW_BATTERY` below the cutoff (Seal 3200 mV, Live 3000 mV).

## 4. Frames (wire format PSG2)

Records are grouped into batches, one per hour by default. Each batch becomes one signed frame:

```
frame      = header (64 B) || records (n × 20 B) || signature (64 B)
batch_hash = SHA-256(header || records)
signature  = Ed25519("HONE-PASSAGE-BATCH-V2" || batch_hash)
```

Header (little-endian):

| Offset | Size | Field |
|---|---|---|
| 0 | 4 | magic `PSG2` |
| 4 | 1 | version 2 |
| 5 | 1 | flags (bit 0 Live, bit 1 clock synced) |
| 6 | 2 | record count (≤ 1024) |
| 8 | 8 | key_id |
| 16 | 4 | seq |
| 20 | 4 | start_t (Unix s) |
| 24 | 32 | prev_hash |
| 56 | 4 | fw_build |
| 60 | 2 | boot_count |
| 62 | 1 | placement |
| 63 | 1 | reserved, 0 |

Record (20 bytes):

| Offset | Field | Missing value |
|---|---|---|
| 0 | dt_s (u16, seconds after start_t) | — |
| 2 | air temp °C ×100 (i16) | `0x8000` |
| 4 | RH % ×100 (u16) | `0xFFFF` |
| 6 | CO₂ ppm (u16) | `0xFFFF` |
| 8 | gas index ×10 (u16) | `0xFFFF` |
| 10 | pressure hPa ×10 (u16) | `0xFFFF` |
| 12 | battery mV (u16) | `0` |
| 14 | flags (u16) | — |
| 16 | wall temp °C ×100 (i16) | `0x8000` |
| 18 | motion milli-g (u16) | `0xFFFF` |

Record flags:

| Bit | Flag |
|---|---|
| 0 | `DOOR` (light) |
| 1 | `TAMPER` (case opened) |
| 2 | `SHOCK` |
| 3 | `HEATER` |
| 4 | `FAULT_TRH` |
| 5 | `FAULT_CO2` |
| 6 | `FAULT_GAS` |
| 7 | `FAULT_PRESSURE` |
| 8 | `LOW_BATTERY` |
| 9 | `MOUNTED` (state) |
| 10 | `FAULT_WALL` |
| 11 | `FAULT_MOTION` |

**Golden vector:** `rust/hone-passage/testdata/vectors-v2.json` holds a test key, inputs and the exact expected bytes, hash and signature. Firmware CI must reproduce `body_hex`, `batch_hash_hex` and `signature_hex` byte for byte. Ed25519 is deterministic, so the signature must match exactly too. Never use the test key on a device.

## 5. Sequence, hash chain, power loss

- `seq` starts at 0, goes up by 1 per batch, and is never reused.
- `prev_hash` is the `batch_hash` of batch `seq-1` (all zeros for seq 0). A deleted, edited or swapped batch breaks the chain, and the bench fails it.
- Keep `seq`, the last hash and `boot_count` in flash (wear-levelled). Write order:
  1. append the frame;
  2. then update `seq` and the last hash.

  A power cut between the two must not reuse a seq number.
- After a reboot, close the open batch and start a new one with `boot_count + 1`.
- A batch may be shorter than an hour: an alert closes it early. `dt_s` is a u16, so a batch can't span more than 18 h. Maximum 1024 records.

## 6. Clock

- Set the clock from a phone or gateway over BLE/LoRa, or from GNSS on the Live puck. Set the clock-synced header flag once it is set.
- Before sync, write time-since-boot with the flag clear. The bench warns.
- Never step the clock backwards inside a batch; close the batch and start a new one.

## 7. Getting data out

- **Serial (USB):** on the `dump` command, print each stored frame as one line `PSG <hex>`. Other lines are ignored, so a raw terminal capture is a valid bench log.
- **BLE:** a phone or the Hone Max reads stored frames (characteristic layout to be decided with the app). Same bytes.
- **LoRa (Meshtastic, client-mute):** a frame of **up to 5 records** fits one Meshtastic packet (64 + 5×20 + 64 = 228 ≤ 233 bytes).
  - Cargo and wall pucks relay to the door puck over BLE or LoRa; the door puck sends out through the seam.
  - Still to decide for the Seal: a short frame every 30–60 min, or only alerts with full logs at the dock. Measure the power cost first.
- **Live (LTE-M):** post frames to the operator's gateway hourly, and immediately on an alert.

## 8. Alerts

Close the batch and send it at once when any of these happens:

- RH ≥ 95 %;
- the wall is at or below the air's dew point;
- the air cools below the dew point of the last 3 hours;
- a wall or door puck is taken off the steel.

## 9. On chain

| Chain entry | From the frame |
|---|---|
| `SensorDataCommit.batch_hash` | `batch_hash` (hex) |
| `SensorDataCommit.reading_count` | record count |
| `SensorDataCommit.sensor_type` | `"continuous"` |

- The owner or gateway submits the commit (`signed_by` = `owner`).
- The device signature is checked off chain against the registered key.
- `passage-bench` prints these fields for every batch, and the passport hash for `PassageClose`.
- The passport (model `passage-risk-0.2`) adds wall-wet hours and wall condensation. It also lists moving hours, door and tamper events, and removals.
- Passage chain entries stay gated (`PASSAGE_ACTIVATION_EPOCH = u64::MAX`).

## 10. Changing the format

Any change to the layout or signing bumps the version byte, the magic and the domain string (`...-V3`), and adds a new vector file. Once devices ship, tools must keep reading every deployed version.
