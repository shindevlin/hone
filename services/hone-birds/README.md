# hone-birds

Off-chain indexer for public bird sightings and user photos (v1). Runs on ferryvps:
`/opt/hone-birds/hone_birds.py`, systemd unit `hone-birds` (DynamicUser, 127.0.0.1:9460),
data in `/var/lib/hone-birds`. Caddy routes `https://honemesh.net/api/birds/*` to it.

Privacy: the phone publishes ~5 km cells inside the user's home area and GPS-precise cells
elsewhere. Sightings are anonymous with one-time ids unless the user opts in to show their
name, in which case they are signed with the phone's Ed25519 device key. Photos are
re-encoded on the phone (no EXIF) and published under UFL after the user agrees.

Next: anchor a daily hash of new sightings on chain; on-chain entry type later.

## Observation ledger (game data, phase 1 — 25 Nov 2026)

`hone_ledger.py` starts keeping what games (Birderlands, Fieldwork) and data buyers will read. It is
bookkeeping only: it derives everything from the records the indexer already receives and changes no
consensus, reward amount or earning rule.

For every record it stores, in `obs_verdict` (SQLite, same `birds.db`):
record id, owner account, device, observation type, cell (res 9; res 7 at home and on coarse
sources), window, status (`accepted|held|rejected`), a plain stable reason code
(`hone_ledger.REASON_CODES`), the usefulness weight Hone already gives the record (0 when it earns
nothing), location confidence, decided-at, a `first_reporter` flag, device mode
(`carried|docked|fixed`) and `corroboration` (other owners' devices that agreed; the same owner never
counts). `obs_first` keeps the first accepted record per (cell, window, type); ties go to the earliest
decided-at, then the lowest record id. `obs_fresh` keeps, per cell and type, the newest accepted
record, distinct devices in the type's window, and `fresh|stale|never` with what it wants
(`stale_age`, `no_recent_devices`, `no_data`). `obs_params` holds the freshness window of every
observation type as a Hone parameter.

Observation types (unified-observations): pressure, temp_humidity, cell_coverage, wifi_env,
ble_density, subghz, lora, aircraft, birds_noise, outage_signal, foot_traffic, presence.
Sources: bird sightings → `birds_noise`; coverage rows fan out by metric prefix; Flipper batches →
`subghz|lora`/`wifi_env`/`ble_density`/`presence` by sensor kind.

Freshness start values: signal 7 d, Wi-Fi 7 d, crowd 1 d by hour of week, pressure 1 h, noise 7 d by
hour of week, mesh 1 d. Tune them without code:

```python
import hone_ledger as ledger
ledger.set_freshness("crowd", 2 * 86400, by="hour_of_week")   # alias: signal, wifi, crowd, pressure, noise, mesh
ledger.set_freshness("pressure", 1800)
```

Weights mirror Hone's existing pay rules: a bird row 25 × conf/255 (the same strength heard-days
reports); a coverage report 100 (signal) or 300 (dead spot), ×1.5 when 3+ distinct owners' devices
agree; a Flipper batch `sensor_score(reading_count, sensor_type)`.

Filling: the service runs `ledger.start()` from `__main__`; the first pass backfills every stored
record, then it fills live every 60 s. Sighting and coverage/Flipper uploads also call `sync()` right
after they commit, and recent sightings whose verdict changed (a release, a seat binding, a rare
confirmation) are re-derived on each pass (`HONE_LEDGER_RECHECK_S`, default 8 days). Set
`HONE_LEDGER=0` to keep it off. Backfill by hand (service stopped, or any time — it is idempotent):

```sh
HONE_BIRDS_DATA=/var/lib/hone-birds python3 hone_ledger.py            # backfill + report
HONE_BIRDS_DATA=/var/lib/hone-birds python3 hone_ledger.py --verify   # counts only
```

Admin reads (token `HONE_DEVICES_ADMIN_TOKEN` in `X-Hone-Admin`), until the partner reads of phase 2:
`GET /api/birds/admin/ledger/status`, `GET /api/birds/admin/ledger/verdicts?account=&type=&status=&cell=&since=&limit=`,
`GET /api/birds/admin/ledger/fresh?cell=&type=`, `POST /api/birds/admin/ledger/sync` `{"full":true}`.

Privacy is unchanged: cells stay res 9 at most (res 7 at home / on coarse sources), devices are only
the short ids the indexer already stores, and no audio, network names, addresses or keys are kept.

Tests: `test_ledger.py` (each reason code, first-reporter ties, device modes, corroboration, weights,
freshness states, backfill idempotency) and `test_ledger_live.py` (a running service: live fill,
history backfill through the admin route, freshness read).
