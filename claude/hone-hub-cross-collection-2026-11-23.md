# Hone hub: cross-collection (Birderlands and Fieldwork Scout), counted once, shared by all

Changed by Josh on 23 Nov 2026. Partners: **Birderlands** (Ornigo is part of Birderlands) and
**Fieldwork Scout**.

## What this means

- If **Hone is installed, it is primary**: it alone runs the mic, GPS, Bluetooth scan and sensors in
  the background. Partner apps draw from Hone and hand it what the player collects on screen.
- If **Hone is not installed**, the partner app submits to the Hone network itself. It does not wait
  for Hone. It signs with its own device seat key, bound to the player's Hone account through the
  existing seat binding (`services/hone-birds/hone_devices.py`, `seat_keys`).
- **Counted once**, whichever app collected it. The indexer dedupes by `(account, minute,
  name-or-key, cell)`, keeps every `via`, and credits the account once.

## Parts

### 1. Android library `hone-hub-client` (Kotlin) — `clients/hone-hub-client`

Used by Birderlands and Fieldwork Scout:

- detect Hone (`network.hone.app`), prefer the `.hub` authority, fall back to `.heard`;
- hand rows to Hone (`content://<hone>.hub/register`, with `.heard/register` kept as an alias);
- otherwise sign and submit directly to `https://honemesh.net/api/birds/sightings` (and the sensor
  endpoints, e.g. `/api/devices/status`) with the app's own seat key;
- read Hone's finds (`read/birds`, `.heard/heard` alias) and status (`read/status`).

### 2. Hone app — `clients/hone-android-native`

A `.hub` provider (the `.heard` authority is kept as an alias), an allowlist of Birderlands' and
Fieldwork Scout's package names and release-certificate SHA-256 values, `read/<kind>`, and
`read/status` (which sensors Hone is running).

### 3. Indexer — `services/hone-birds/hone_birds.py`

Dedupe across collectors and keep `via` (`sightings.via` + `sighting_vias`), so the same
`(account, minute, name-or-key, cell)` counts once no matter how many partner apps handed it in.

## Via values

`hone` (Hone's own listener), `birderlands`, `fieldwork_scout`.

## Identity allowlist

| Partner | Package | Release cert SHA-256 |
|---|---|---|
| Birderlands | `net.honemesh.birderlands` | `d1eff2f8e16c279684c0925c6ce34f01f280e378c8a8a1acf1a8925fb1b335f9` |
| Fieldwork Scout | `net.honemesh.fieldworkscout` | **Ash to confirm** (all-zero placeholder refuses every build until the real value is filled in) |
