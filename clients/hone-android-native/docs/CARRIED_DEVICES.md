# Carried devices: Flipper and Meshtastic radio record with no app open

App 1.18.10 (versionCode 41). Everything runs in `NodeService` (foreground, START_STICKY, restarted by
`BootReceiver` on boot and on update), every 30 s loop.

## Flipper
- `HoneAnnounceScanner` listens for the Flipper's signed BLE adverts (no connection needed). The scan now
  restarts when Bluetooth comes back on (Android stops scans when it goes off), and is retried every loop
  after a permission grant or a scan failure.
- Its queue (`files/hone-node/relay_queue.json`) flushes even when scanning is impossible. HTTP 429 keeps
  the commit; any other permanent refusal is kept in `relay_rejected.jsonl` instead of vanishing.
- The Flipper must run the HONE app (Flipper apps don't run in the background).

## Meshtastic radio (`data/MeshRadio.kt`)
- Devices > Meshtastic radio > Choose radio: pick the already paired board once. The phone then reconnects
  by itself whenever the board is in range (GATT autoConnect).
- Standard phone API (service 6ba1b218-...): writes only `want_config_id` (board-local, nothing goes on the
  mesh, no setting changes), reads fromRadio on every fromNum notify.
- Records every packet the board receives (all ports, other nodes too), its node info and node list.
  Board config and channels (they hold keys) are skipped. Every 5 min one batch on
  `<owner>/mesh-<node>-phone`; quiet or out-of-range intervals are recorded as quiet with the link state.
- Picking the radio is the owner's confirmation to register that sensor with the posting key on the phone.

## Queue (`data/CommitQueue.kt`)
`files/hone-node/commit_queue.jsonl`, 50 MB cap (oldest dropped only past it, logged). Offline, 5xx and 429
retry with backoff (1 min doubling to 15 min); other 4xx go to `commit_rejected.jsonl`. Commits for sensors
whose device key is not on chain yet wait in `commit_held.jsonl` and are released once it is.

## Routes
Public only (Josh, 5 Dec 2026): `ChainHttp.NODES` holds `https://honemesh.net/chain` and nothing on a home
LAN or tailnet. Only one public node API exists today; add more public bases as they come up.

## Remote debugging (no adb, no Tailscale)
`telemetry/AppHealth.kt` builds the health summary: app version and commit, service uptime, Bluetooth and
permissions, Flipper and radio links, every queue, the last answer from each chain route and the last result
per sensor. No location, messages, keys or tokens.
- Always: inside the signed device status as `carry`, every 15 min to `https://honemesh.net/api/devices/status`
  (owner view: `/api/devices/status/<account>` with the owner's auth).
- Owner opt-in (Settings > Health report): committed to the chain every 15 min as
  `<owner>/app-health-<phone prefix>`. The summary is the batch (kept on the phone at
  `files/hone-node/batches/<hash>.json`); the chain holds its hash, signed by the phone's device key, and
  `value` = commits waiting on the phone. Read it with `GET /api/sensor/<owner>%2Fapp-health-<prefix>`:
  a fresh entry means the app is alive and reaching the chain; value says how much is backed up.
