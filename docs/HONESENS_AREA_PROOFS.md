# HoneSens area proofs (`hone-area-proof/1`)

A device proves **"this reading was taken inside this map area"** without
showing where inside it. The exact spot stays on the device. This turns the
map's clearing points from "trusted blur" into "provable blur": anyone can check
that a reading really belongs to the area it is drawn in, and nobody learns more.

Code: `rust/hone-zk` (library + `hone-zk` command). No chain format change.

## What is proved

Public: the area (a lat/lon box in microdegrees, bounds inclusive), two
32-byte commitments, a ~740-byte proof.
Hidden: the exact latitude and longitude.

The device commits to its position with Pedersen commitments on Ristretto
(`C_lat = lat·B + r_lat·B'`, same for lon) and gives one aggregated
Bulletproofs range proof that `lat − lat_lo`, `lat_hi − lat`, `lon − lon_lo` and
`lon_hi − lon` all lie in `[0, 2^32)`. The verifier rebuilds those four
commitments from `C_lat` and `C_lon` itself, so the proof can only be about the
committed position.

Why Bulletproofs: no trusted setup (nothing to ceremony, nothing to leak), a
mature audited Rust implementation (dalek/zkcrypto `bulletproofs` 5.0, audited
by Quarkslab), small proofs, and proving takes about 20 ms on a laptop, so a
Pi or phone can prove every reading.

## Areas

* **Grid cell** (default): side 0.01° (about 1.1 km), anchored at (−90, −180),
  the same blur the recorders already use for `fix`. Id like `g10000:10369:9078`.
* **Clearing point box**: any box the map defines around a clearing point.
* Minimum side 0.001° (about 110 m). Smaller boxes are refused by both prover
  and verifier, because they would give the spot away.

## Binding to the reading

The proof's transcript includes a context:

```
sha256("hone-area-proof/1" || sensor_id || 0x00 || canonical_json(reading without "area_proof"))
```

canonical_json = keys sorted at every level, no spaces. Change the value, the
time, the device or the sensor id and the proof fails. A proof cannot be copied
onto another reading or moved to another area.

## Where it travels

Inside the reading, in the batch body, under `area_proof`:

```json
{"t": 1796960000, "value": 21.5, "device": "!a35c39e0",
 "area_proof": {"v": "hone-area-proof/1", "scheme": "bulletproofs-ristretto-range32x4",
   "area": {"lat_lo": 13690000, "lat_hi": 13699999, "lon_lo": -89220000, "lon_hi": -89210001},
   "c_lat": "…64 hex…", "c_lon": "…64 hex…", "proof": "…hex…"}}
```

The batch body is hashed into `SENSOR_DATA_COMMIT.batch_hash`, which the device
key signs. So the proof is signed by the same key as the reading, with no new
entry type and no consensus change. A reading with an area proof should not also
carry a `fix`; the map draws it at the area's centre.

## The opening (exact position)

`prove` also returns an opening (`lat_e6`, `lon_e6`, `r_lat`, `r_lon`). It stays
on the device. It is only ever released to a buyer who paid for exact positions
under a HoneSens key grant, never for a home zone. `hone-zk area-open` (or
`check_opening`) confirms an opening matches a proof.

## Command line

```
hone-zk area-prove  < {"sensor_id":"josh/nebra-gps","reading":{…},"lat_e6":…,"lon_e6":…,"cell_e6":10000}
hone-zk area-verify < {"sensor_id":"josh/nebra-gps","reading":{… with area_proof}}
hone-zk area-open   < {"area_proof":{…},"opening":{…}}
```

JSON in on stdin, JSON out. Exit 0 ok, 1 rejected, 2 usage.

## What it does not prove

It proves the signed device's own claimed position is inside the area. It does
not prove the GPS fix is honest. That trust still comes from the device key and,
later, from attested GNSS, neighbour cross-checks (radios that hear each other)
and the satellite sky view matching the area. See the ZK roadmap
(`_project/roadmaps/zk.md` in the project folder).

## Tests

`cargo test -p hone-zk`: 16 tests cover round trips, cell edges and the poles,
proofs that refuse to move, widen or shrink to another area, context binding,
swapped or foreign commitments, wrong openings, tiny areas, malformed input and
key-order independence.
