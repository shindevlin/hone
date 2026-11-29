# Hone hub client

Android library for the Hone hub partner apps — **Birderlands** and **Fieldwork Scout** — per the
cross-collection design (`claude/hone-hub-cross-collection-2026-11-23.md`). Include this directory
as a Gradle library module.

When Hone is installed it is primary: the partner hands each collected row to Hone's `.hub`
provider (`.heard` is kept as an alias) and Hone uploads it under the player's Hone account, using
the same rules as its own listener. When Hone is absent, the library signs the exact JSON payload
with the partner's own bound seat key and posts straight to the Hone network. The indexer dedupes
by `(account, minute, name, cell)`, counts once, and keeps every `via`, so a row handed to Hone and
a row posted directly can never double-count.

The partner supplies a persistent, already bound Ed25519 seat signer; the library does not create,
bind, or store a key. Request `network.hone.permission.READ_HEARD` at runtime before using the Hone
provider. Call on a background thread and retain each row in a durable queue until `Taken`; retain
`Retry` and surface `Refused` for review. A stable row ID, unique for the seat, is required for
retries. A `Taken` response is not proof of credit.

## API

- `honeInstalled()` — whether Hone (package `network.hone.app`) is present.
- `submitBird(row, account, signer)` — hands a bird row to `.hub/register` (`.heard/register` as an
  alias) when Hone is present, otherwise posts seat-signed to `/api/birds/sightings`.
- `submitStatus(account, signer, device, cell7)` — the sensor endpoint `/api/devices/status`, signed
  by the seat, reporting the device is alive (and its coarse cell).
- `readBirds(sinceMs)` / `readFinds(sinceMs)` — Hone's finds (`.hub/read/birds`, `.heard/heard` as an
  alias): columns `t, name, conf, cell`.
- `readStatus()` — which sensors Hone is running (`.hub/read/status`): columns
  `account, sound, listening, sensors, gps, ble`.
- `readAccount()` — Hone's account on this phone: columns `account, handle, referrer`.

Both partners (`birderlands`, `fieldwork_scout`) are accepted. The Hone app authorizes a caller by
its package name and release-certificate SHA-256; Fieldwork Scout's certificate is filled in on the
Hone side (Ash to confirm) and is refused until then.
