# HONE Passage — condition passports for goods in transit

Status: **PROPOSED vertical.** The chain entries are compiled in but gated behind
`PASSAGE_ACTIVATION_EPOCH = u64::MAX` (inert). Nothing here runs on the live chain.

## What it is

A *passage* is one lot of goods — for example a container of green coffee — watched by
one or more **pucks**: sealed HONE sensors (temperature, humidity, CO₂, mold-gas) that
commit device-signed readings like any other HONE sensor. When the passage closes, the
readings are summarised into a **condition passport** with a mold-risk score, and the
passport's SHA-256 is anchored on chain.

What a buyer gets: a tamper-evident history of the lot's conditions from mill to port to
arrival, the chain of custody (who held it, when, where), and one hash that proves the
passport they were handed is the one the custodian closed the passage with.

## On chain (hone-node)

| Entry | Signed by | Effect |
|---|---|---|
| `PassageOpen` | operator (owns the pucks) | creates `passage:{id}`, binds each puck (`passage_puck:{sensor}`), custody starts with the operator |
| `PassageHandoff` | current custodian | records a pending custody offer to `to` |
| `PassageAccept` | the offered recipient | custody moves; a `CustodyStep` is appended |
| `PassageClose` | operator or current custodian | verdict (`clean`, `flagged`, `accepted`, `rejected`, `damaged`) + passport hash; pucks released |

Rules: pucks must be registered sensors owned by the operator; a puck watches one open
passage at a time; custody offers lapse after ~7 days. All four entries use the posting
key (they record custody, they move no value).

API: `POST /api/passage/{open,handoff,accept,close}`, `GET /api/passage/:id`,
`GET /api/passage/puck/:sensor_id`.

Readings themselves stay off chain; their batch hashes are already on chain via
`SensorDataCommit`, and the passport lists the ones it covers.

## Off chain (rust/hone-passage)

`build_passport(passage_id, lot_ref, readings, batch_hashes, thresholds)` →
`Passport { summary, score 0–100, risk_band low|watch|high }`, and
`passport_hash(&passport)` for `PassageClose`.

The score combines:
- time above the mold-risk humidity (default 70 % RH ≈ water activity 0.70);
- condensation events (RH ≥ 95 %, or a surface cooling below the earlier air's dew point);
- a sustained CO₂ rise over the puck's own baseline (default +400 ppm for ≥ 6 h);
- mold-gas anomalies from the gas sensor's classifier.

It is a **risk screen, not a lab result**. Thresholds are starting points to calibrate
against lab tests (e.g. ochratoxin A) on real shipments.

## Before activation

1. Calibrate thresholds on real shipments with a lab partner.
2. Puck firmware: device-key enrollment (`SensorKeyRegister`), batch commits, store-and-forward.
3. Pick an activation epoch and ship it in a coordinated node release.

See the project spec `hone-passage-vertical` for the business model and the puck hardware.

## Device pre-work (ready for the first puck)

- `docs/PASSAGE-DEVICE.md`: firmware contract (v2). Hone-locked production pucks, magnet mount and placement, sampling (incl. wall temperature and motion), the PSG2 signed batch format, hash chain, clock, data out, chain mapping.
- `docs/PASSAGE-BENCH.md`: bench protocol with pass/fail limits (power, desk soak and power cut, salt-jar calibration, fridge condensation, mold signals, events, magnet mount / wall probe / motion, radio).
- `rust/hone-passage`:
  - `wire`: encodes and verifies PSG2 frames;
  - `testdata/vectors-v2.json`: golden vector firmware must match byte for byte;
  - `puck-sim`: simulated pucks, 10 scenarios (incl. removed-midway and dry-box), and corrupted logs;
  - `passage-bench`: checks a real or simulated log and builds the passport.
