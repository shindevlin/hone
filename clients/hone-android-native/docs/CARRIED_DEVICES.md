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

## Any phone relays any Hone device (6 Dec)

Every phone running Hone carries every nearby Hone Flipper's signed commits, not only its owner's
(Settings > Relay > "Relay nearby Hone devices", on by default; the owner's own devices are always relayed).

- The commit is checked against the device key **on chain** (`GET /api/sensor/flipper-<id>-subghz`, cached 6 h).
  An announce's own key counts only after the chain confirmed it. The commit is posted unchanged under the
  device's signature; nothing is re-signed with the phone owner's key. The node accepts a device-signed commit
  from any submitter: `gateway_account` (the relaying phone) only routes the gateway share.
- Key not known yet (offline, or the device isn't registered): the frame is parked
  (`relay_unverified.json`, 500 per device, 5,000 in total) with the stamp made when it was heard, so it keeps
  that time and place. Lookups for unknown devices back off from 10 min up to 6 h; "offline" retries after 2 min.
- At most 600 commits per device per hour enter the queue. Duplicates are dropped by batch hash (and seq).
- The relayer stamp (`heard_at`) holds observed_at, the relaying phone, the device clock, and either the phone's
  fix (exact spot encrypted, area cell public, revealed after 24 h and never inside the home zone) or `no_fix`
  when there is no location permission or fresh fix.
- Mesh radios: the shared submission path is being built in the radio-link thread (ash/radio-link-1206); the
  Flipper relay moves onto it when that lands.

### Acceptance test (Josh, 6 Dec)

Setup: Josh is out with his Flipper and radio, Shin is out with theirs, and both have Hone devices at home
(relayed by a home node: grouchly's hone-relay or the nebra recorder).

Pass when, within an hour:
1. /live shows one area per place a relayer heard a device: 2 to 4 areas. It's fewer when someone is within the
   same res-5 area (~250 km²) as a home or as the other person.
2. Each device's readings sit at the **relaying** phone's or home node's area, dated by when they were taken
   (a backlog posted late shows "delayed (heard HH:MM)" on the Devices page and counts at its taken time).
3. /live shows res-5 cells only. A home area is never shown finer than res 7, anywhere, ever. An exact spot
   away from home appears in the Devices view only after 24 h.
4. Each relaying phone's own account appears as the gateway. The device's owner can be someone else.
5. Turning "Relay nearby Hone devices" off on Shin's phone stops it relaying Josh's Flipper, not Shin's own.

Automated: `services/hone-birds/test_live_carried.py` simulates the four relayers (two phones away, two home
nodes) and checks the /live areas, the res-5 limit and the taken-time window (5 checks).
`RelayGuardTest` covers the key cache back-off, the rate cap and the queue caps.

Known gaps before this passes live (found while writing the test):
- **Home devices don't reach /live.** /live's Flipper areas come from `POST /api/flipper/frames`, which only the
  phone app sends. grouchly's hone-relay and the nebra recorder post to the node, not there. They need to post
  their verified frames with their cell too, or /live has to read the node's heard records.
- **Mesh radios have no /live kind.** Radio readings never show on /live yet.
- **A second relayer is lost.** When two phones hear the same commit, the node refuses the second post as a
  duplicate, so the second phone's place isn't kept. The node should store an extra heard_at stamp on a
  duplicate of an accepted entry.
- Nothing here works for Josh until the public chain route (honemesh.net/chain, 502) is fixed and the new app is
  on the phones.
