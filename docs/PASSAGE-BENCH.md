# Passage puck bench protocol

Status: pre-work. This is how we test the first Passage pucks, or a stand-in board, the day they exist. Each step says what to do, what to feed `passage-bench`, and what counts as a pass. The firmware rules are in `docs/PASSAGE-DEVICE.md`.

## 0. Tools

Build the tools once (from `rust/hone-passage`):

```
cargo build --release
# binaries: target/release/puck-sim, target/release/passage-bench
```

Try them on simulated pucks first. Every scenario is listed by `puck-sim list`:

```
puck-sim --scenario container-rain --model seal --out rain.psg --device-out rain.json
passage-bench --log rain.psg --device rain.json --measured-ua 95
puck-sim --scenario clean --corrupt edit --out bad.psg --device-out bad.json
passage-bench --log bad.psg --device bad.json     # must FAIL: signature + hash chain
puck-sim --scenario dry-box --out box.psg --device-out box.json
passage-bench --log box.psg --device box.json     # must FAIL: "wall" puck never on steel
```

`passage-bench` exit codes: 0 pass, 1 warnings, 2 failures, 3 bad input. Add `--json` for a machine-readable report.

## 1. What you need

| Item | For | Rough cost |
|---|---|---|
| Device under test, or a stand-in: RAK4631 WisBlock starter kit, or a Heltec V4, plus SHT45, BME688, SCD41, LIS2DW12 accelerometer and NTC or TMP117 wall-probe breakouts, a reed switch and a pot magnet | everything | $50–90 |
| A sheet of bare steel (at least 30 × 30 cm) or a steel shelf | mount and wall-probe tests | — |
| Nordic Power Profiler Kit II (PPK2) | battery life | ~$100 |
| 3 small airtight jars + table salt (NaCl), magnesium chloride (MgCl₂), potassium chloride (KCl), distilled water | RH calibration | ~$20 |
| Reference thermometer/hygrometer (±0.2 °C) | temperature check | ~$30 |
| Fridge, zip bags, silica gel | condensation test | — |
| Green coffee: one dry clean sample, one deliberately damp sample | mold-gas and CO₂ test | — |
| Laptop with a serial terminal | logs | — |

## 2. Enrol and capture

1. Flash the firmware. Note the `PSGKEY <hex>` line at boot.
2. Make a device profile. Simplest: run `puck-sim --scenario clean --model seal --device-out device.json`, then edit it:
   - set `sensor_id` and `pubkey_hex`;
   - delete `expect` and `calibration`;
   - check `tick_s`, `gas_every`, `co2_every` and `battery_mah` against the real build.
3. Set the placement over BLE: `wall` for the mount tests, `bench` for the jar and fridge tests. It shows in the bench report under `mount`.
4. To get a log, connect USB, send `dump`, and save the terminal output to a file. That file is the bench log; noise lines are ignored.
5. Run `passage-bench --log log.txt --device device.json`.

Chain registration (`SensorRegister` + `SensorKeyRegister`) is not needed on the bench.

## 3. Power (battery life)

- Power the board from the PPK2 in source mode: 3.6 V for the Seal, 3.3 V for the Live.
- Run the normal in-trip schedule for at least 6 hours (24 h is better), covering several CO₂ cycles.
- Read the average current. Pass it in with `--measured-ua N`, or set `measured_avg_ua` in device.json.

Pass / fail:

| Check | Seal | Live |
|---|---|---|
| Target | ≥ 5 years on 7,700 mAh (85 % usable) | ≥ 365 trip-days per charge on 3,000 mAh (90 % usable) |
| Average current to pass | ≤ ~149 µA (design budget ~92 µA, ≈ 2.2 mAh/day, plus a few µA for the accelerometer and wall probe) | ≤ ~308 µA (budget ~325 µA, ≈ 7.8 mAh/day) |
| Sleep floor, all sensors off | ≤ 5 µA | ≤ 10 µA |

- The bench warns between 60 % and 100 % of target and fails below that.
- If the SCD41 is not power-gated, the Seal average roughly doubles. This is the first thing to check if it fails.
- The Live budget is already slightly over its target (7.8 mAh/day × 365 ≈ 2.85 Ah, against 2.7 Ah usable). Expect to tune its reporting rate or cell size here.

## 4. Desk soak and power cut (sequence, clock, cadence)

1. Leave the puck on the desk for 72 h.
2. Halfway through, pull the battery for 10 s and put it back.
3. Dump and run the bench.

Pass:

- `sequence` PASS: no missing batches; the chain continues across the power cut;
- `time` PASS: clock synced;
- `cadence` PASS;
- `boot_count` went up by one (check the frames after the cut).

A gap or a broken chain after the power cut means the firmware isn't saving `seq` and the last hash correctly (contract §4).

## 5. RH and temperature calibration (salt jars)

Saturated salt solutions hold a known humidity in a closed jar:

| Salt | RH at 20 °C | RH at 25 °C |
|---|---|---|
| MgCl₂ | 33.1 % | 32.8 % |
| NaCl | 75.5 % | 75.3 % |
| KCl | 85.1 % | 84.3 % |

1. Make a slurry: salt with just enough distilled water to look like wet sand, with some undissolved salt left.
2. Seal the puck in the jar, not touching the slurry, at a steady room temperature. Leave 12 h per jar.
3. Write the Unix start and end times into `calibration` in device.json. Use the RH for the measured room temperature, and the reference thermometer's reading as `temp_c`.
4. For CO₂: put the puck outdoors in fresh air for 2 h, away from people and traffic, with `co2_ppm` around 425.

`puck-sim --scenario salt-cal` shows the exact format.

Pass:

- RH within ±2.0 % (SHT45 is ±1.0 % typical);
- temperature within ±0.4 °C;
- CO₂ within ±(50 ppm + 5 %).

The bench compares only the second half of each window, so the sensor has time to settle. If RH fails the same way in all three jars, it is an offset. Note it, then decide whether firmware corrects it or the puck gets rejected.

## 6. Condensation (fridge)

1. Run 4 h at room temperature, 4 h in the fridge, then back to the room. Set `expect: { "condensation_min": 1 }`.
2. **Control:** repeat with the puck sealed in a zip bag with fresh silica gel. Set `expect: { "condensation_max": 0 }`.

Pass: the first run shows ≥ 1 condensation event and the control shows none. This proves the condensation rules fire on real moisture, not just on cooling.

Compare with `puck-sim --scenario fridge-condensation`.

## 7. Mold signals (CO₂ and gas) — with a lab partner later

1. Use two jars of green coffee:
   - A: dry, about 10–11 % moisture;
   - B: dampened to about 18 % and kept warm, 25–30 °C, for 5–10 days.
2. Put one puck in each, sealed, with a small air gap.
3. Expect:
   - A: `{ "co2_rise_max": 0 }` and no gas anomalies;
   - B: a sustained CO₂ rise and at least 1 gas anomaly as mold grows (`co2_rise_min`, `gas_anomalies_min`).

Notes:

- Wear gloves and a mask with moldy samples and dispose of them sealed. Don't open jar B indoors.
- These logs are also training data for the BME688 gas classifier (Bosch BME AI-Studio). Keep every log.
- The real calibration ties these signals to lab ochratoxin A results on shipped lots. That is the lab partner's job, in pilot step 2.

## 8. Events, shock, sealing

- **Tamper:** open the case → `TAMPER` on the next record.
- **Light:** shine a torch on the light sensor → `DOOR`.
- **Shock:** drop from 1 m onto concrete, in the case → `SHOCK`, and the puck keeps logging.
- **Ingress (Seal):** 30 min at 1 m of water. No water inside. RH reading back to normal within 1 h after drying the outside.
- **Vent response:** move from the MgCl₂ jar to the NaCl jar. RH reaches 63 % of the step within 30 min. Slower means the vent or membrane is restricting air.
- Run the bench after each step. `events` lists the counts; tamper shows as a warning by design.

## 8b. Magnet mount, wall probe, motion (placement `wall`)

1. **Mount switch.** Stick the puck on the steel sheet for 2 h, pull it off for 30 min, then put it back. Expect:
   - `MOUNTED` on the stuck periods;
   - `mount` WARN with 1 removal, about 0.5 h unmounted;
   - the passport shows `removals 1`.

   Then never mount it at all for 2 h with placement `wall`: the bench must FAIL `mount`.
2. **Wall probe.** On the steel sheet, chill one spot with an ice pack behind the steel. The wall temperature drops while the air doesn't.
   - Compare against the reference thermometer taped to the steel: within ±0.5 °C.
   - With a cold enough spot (below the room's dew point, ~13 °C at 22 °C / 50 %), the passport should count wall-wet time and a condensation event.
3. **Motion.** Log 1 h still on a desk (motion under 5 mg), then 1 h on a running washing machine or in a car (well above 15 mg). The passport's moving hours should match the moving hour.
4. **Hold strength.** The puck must stay on a vertical steel sheet through the drop and shock test (§8) when stuck to it, and must not slide under its own weight at 60 °C (sun-heated wall). Test with a heat gun or warm oven, puck switched off.

## 9. Radio

- **BLE:** a full flash dump to a phone or laptop; the bench passes on the dumped log.
- **LoRa:** Meshtastic client-mute to a Heltec V4 or Hone Max. Frames of ≤ 5 records arrive and verify.
- **In a container:** use the antenna test in the hardware-tiers doc §11 (vent, door seam, middle; 10 / 50 / 200 m). The door puck sits on the door frame by its magnet, with the coupler variants across the gasket gap.

## 10. Results sheet

Record each run: date, firmware build, puck ID, step, log file name, bench verdict, notes. Keep the logs and the `--json` reports with the results. They are the evidence for the pilot and for picking cell sizes.

| Date | fw_build | Puck | Step | Log | Verdict | Notes |
|---|---|---|---|---|---|---|
| | | | | | | |
