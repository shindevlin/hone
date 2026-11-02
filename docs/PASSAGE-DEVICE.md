# Passage puck firmware contract (v1)

Status: pre-work. No puck hardware exists yet. This is what any Passage firmware must do so the HONE tools (`passage-bench`, the passport builder, the chain) accept its data. It applies to:

- the **Seal** puck (RAK4631, sealed Li-SOCl₂, years);
- the **Live** puck (nRF9151 LTE-M/GNSS, LiFePO₄, rechargeable);
- any **stand-in** used before those exist: a RAK4631 WisBlock kit or a Heltec V4 with SHT45 / BME688 / SCD41 breakouts.

Tools and tests live in `rust/hone-passage`; the bench procedure is in `docs/PASSAGE-BENCH.md`.

## 1. Identity

- On first boot the device makes an **Ed25519 key** from its hardware RNG. The private key never leaves the device.
  - nRF52840 / nRF9151: keep it in internal flash with APPROTECT (readback protection) on.
  - ESP32-S3 stand-in: flash encryption. Fine for open (unlocked) test units.
- The device prints `PSGKEY <public key hex>` on serial at boot and exposes it over BLE.
- `key_id` = the first 8 bytes of SHA-256(public key). Every frame carries it.
- On chain the owner registers the puck with `SensorRegister` (`sensor_type: "continuous"`) and the key with `SensorKeyRegister` (`device_pubkey`).
  - **Blocker before real devices:** `SensorKeyRegister` has no HTTP route yet (MCP concerns doc, 2026-10-25).

## 2. Sampling

One **record** per tick. Temperature and RH are on every record. The gas and CO₂ sensors run every Nth record.

| Model | Tick | T/RH (SHT45) | Gas (BME688) | CO₂ (SCD41, power-gated single shot) |
|---|---|---|---|---|
| Seal | 600 s | every record | every 2nd (20 min) | every 6th (hourly) |
| Live | 300 s | every record | every record (5 min) | every 3rd (15 min) |

Rules:

- If the T/RH sensor fails, leave temperature and RH as "missing" and set `FAULT_TRH`. Do the same for each other sensor with its own fault flag.
- If RH has been ≥ 95 % for over an hour, run the SHT45 heater to clear creep, and set `HEATER` on the next record.
- Battery voltage goes on every record (0 if not measured). Set `LOW_BATTERY` below the model's cutoff (Seal 3200 mV, Live 3000 mV).
- Samplers may speed up when RH climbs (spec §2). The bench then reports a cadence mismatch, so run it with the normal schedule.

## 3. Frames (wire format PSG1)

Records are grouped into **batches**, one per hour by default. Each batch becomes one signed frame:

```
frame      = header (64 B) || records (n × 16 B) || signature (64 B)
batch_hash = SHA-256(header || records)
signature  = Ed25519("HONE-PASSAGE-BATCH-V1" || batch_hash)
```

The byte layout is in the doc comment at the top of `rust/hone-passage/src/wire.rs`. Integers are little-endian.

Missing values:

| Field | Missing value |
|---|---|
| temperature (i16) | `0x8000` |
| RH, CO₂, gas, pressure (u16) | `0xFFFF` |
| battery | `0` |

Record flags:

| Bit | Flag | Meaning |
|---|---|---|
| 0 | `DOOR` | light seen / door open |
| 1 | `TAMPER` | case opened |
| 2 | `SHOCK` | drop or impact |
| 3 | `HEATER` | heater ran before this sample |
| 4–7 | `FAULT_TRH`, `FAULT_CO2`, `FAULT_GAS`, `FAULT_PRESSURE` | that sensor failed |
| 8 | `LOW_BATTERY` | below the cutoff |

Header flags: bit 0 = Live model, bit 1 = clock synced.

**Golden vector:** `rust/hone-passage/testdata/vectors-v1.json` holds a test key, inputs and the exact expected bytes, hash and signature. Firmware CI must reproduce `body_hex`, `batch_hash_hex` and `signature_hex` byte for byte. Ed25519 signatures are deterministic, so the signature must match exactly too. Never use the test key on a device.

## 4. Sequence, hash chain, power loss

- `seq` starts at 0 and goes up by 1 per batch. It is never reused, even after a reset.
- `prev_hash` is the `batch_hash` of batch `seq-1` (all zeros for seq 0). A deleted, edited or swapped batch breaks the chain, and the bench fails it.
- Keep `seq`, the last `batch_hash` and `boot_count` in flash (wear-levelled). Write order:
  1. append the frame;
  2. then update `seq` and the last hash.

  A power cut between the two must not reuse a seq number.
- After a reboot, close the open batch and start a new one with `boot_count + 1`.
- A batch may be shorter than an hour: a Live alert closes the batch early. `dt_s` is a u16, so a batch can't span more than 18 h. Maximum 1024 records per batch.

## 5. Clock

- RTC time is set from a phone or gateway over BLE/LoRa, or from GNSS on the Live puck. Set the clock-synced header flag once it is set.
- Before sync, write time-since-boot with the flag clear. The bench warns, and the passport tools treat those batches as unplaced.
- Never step the clock backwards inside a batch. If the clock is corrected, close the batch and start a new one.

## 6. Getting data out

- **Serial (USB):** on the `dump` command, print every stored frame as one line `PSG <hex>`. Other lines (boot logs) are allowed, because `passage-bench` ignores anything that isn't a frame. A raw terminal capture is a valid bench log.
- **BLE:** a phone or the Hone Max reads stored frames (characteristic layout to be decided with the app). Same bytes as serial.
- **LoRa (Meshtastic, client-mute role):** a frame of up to 6 records fits one Meshtastic packet (64 + 6×16 + 64 = 224 ≤ 233 bytes). Still to decide for the Seal: send a short frame every 30–60 min, or only alerts, with full logs at the dock. Measure the power cost first.
- **Live (LTE-M):** post frames to the operator's gateway hourly, and immediately on an alert.

## 7. Alerts (Live; optional on Seal)

Close the batch and send it at once when either:

- RH ≥ 95 %; or
- temperature drops below the dew point of the last 3 hours (the same rules as the passport scorer).

The gateway forwards it to the service operator. The frame is a normal frame, so the timeline stays signed.

## 8. On chain

| Chain entry | From the frame |
|---|---|
| `SensorDataCommit.batch_hash` | `batch_hash` (hex) |
| `SensorDataCommit.reading_count` | record count |
| `SensorDataCommit.sensor_type` | `"continuous"` |

- The owner or gateway submits the commit (`signed_by` must equal `owner`).
- The device signature is checked off chain against the registered `device_pubkey`.
- The code comment on `SensorDataCommit` says "SHA-256 of the batch JSON". For Passage pucks the batch is the binary PSG1 body.
- `passage-bench` prints these fields for every batch, and the passport hash for `PassageClose`.
- Passage chain entries stay gated (`PASSAGE_ACTIVATION_EPOCH = u64::MAX`) until a release turns them on.

## 9. Changing the format

Any change to the layout or signing bumps the version byte and the domain string (`...-V2`), and adds a new vector file. Tools must keep reading v1.
