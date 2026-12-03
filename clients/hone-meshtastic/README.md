# hone-meshtastic

Records what Hone's devices see on the HONE chain, starting with Meshtastic radios.
Josh's rule (3 Dec 2026): record every reading, whatever it shows. A quiet mesh, a GPS
with no fix and an empty band are data too; the chain decides what is useful, not us.

Each board is a sensor, `<owner>/mesh-<board id>-heard`: every packet it receives
(all port types, other people's nodes too) plus a node-list snapshot each interval,
and a quiet reading when nothing came in. Readers for other devices plug into the
same core (`readers/__init__.py` says how):

- **gps**: every gpsd report, whole (TPV, SKY and the rest), no fix and gpsd being
  unreachable included. `--gps-source NAME=HOST:PORT`, repeatable; default
  `grouchly-gps=100.90.146.17:2947`.
- **sdr**: from rtl_tcp (default `100.90.146.17:1234`), every `--sdr-cycle` (600 s) one
  power scan of 24-1700 MHz (per 1.9 MHz step: floor and peak dBFS, peak offset, plus
  every bin 12 dB over the floor as a hit; reading format 1), then rtl_433 on
  433.92/915 MHz for the rest of the cycle if it is installed, every decode recorded.
  Sensor `grouchly-sdr`.
- **hyfix**: every RTCM3 frame from the HyFix GNSS base (a read-only tee, default
  `100.90.146.17:2948`), whole in base64 plus type, station, CRC, MSM constellation and
  satellites, and the 1005/1006 antenna position. Sensor `grouchly-hyfix`.

Run them together: `hone-meshtastic run --readers mesh,gps,sdr,hyfix`.

## Hooks: record the programs already running here

`--readers hooks` records whatever the owner chose from the programs found on this
machine: Meshtastic radios, gpsd, rnsd (Reticulum), rtl_tcp, ADS-B feeders and Home
Assistant, one adapter each, each source its own sensor. Nothing is recorded until
the owner says yes, `hone-hooks list` shows what is recorded, `hone-hooks off <id>`
stops it within seconds, and chat contents stay out unless allowed per source. The
Pi installer uses it. Community adapters plug in through the `hone.adapters` entry
point: see [ADAPTERS.md](ADAPTERS.md).

```sh
hone-meshtastic hooks scan --ask        # find programs, say yes or no to each
hone-meshtastic hooks list              # what is on, readings, last seen
hone-meshtastic hooks off gpsd          # stop one (or: hooks off all)
hone-meshtastic run --readers hooks     # the recorder (follows the list as it changes)
```

The `mesh` reader used directly (as on nebra) is unchanged: it keeps whole packets,
text included, per Josh's record-everything order for Hone's own boards.

Bridges stock Meshtastic radios (Heltec V3/V4, SenseCAP T1000-E, T-Beam, RAK and
others) to the HONE chain. It replaces the archived Node.js bridge
(`_archived/bin/hone-meshtastic`, `_archived/scripts/meshtastic-setup.sh`).

What it does:

- **Reads boards over USB or over TCP** (`--mesh-host 100.90.146.17:4403,...`, the
  same endpoints `meshtastic --host` uses), one thread per board.
- **Finds the radio by itself** on Linux (`/dev/ttyUSB*`, `/dev/ttyACM*`) and Windows
  (`COM*`), preferring known Meshtastic USB chips, and reconnects after a replug or reboot.
- **Keeps a shared `hone` channel** on the radio: adds it in a free secondary slot, or
  fixes its key if it differs. Every radio on the channel must use the same key. The
  default is Meshtastic's public key, because readings are public and each one is signed.
- **Relays signed readings.** A device holding an enrolled HONE device key sends one
  text message on the `hone` channel; the bridge passes it to the node unchanged and
  names itself `gateway_account`. It cannot forge or alter what the device signed.
- **Signs readings from stock radios.** Telemetry (environment, air quality, power,
  device health) and position from mesh nodes are batched per node and kind, the
  batch is kept on disk, and its SHA-256 is committed as a `SensorDataCommit` signed
  with the bridge's own Ed25519 key. Only sensors enrolled to this bridge's key are
  committed; anything else is still recorded on the board's `heard` sensor.
- **Holds, never drops, commits for sensors not enrolled yet.** They wait in
  `held.jsonl` and `enroll` releases them into the send queue.
- **Never shows a reading as confirmed before the node accepts it.** If the node is
  down or has no peers (it refuses entries with zero peers, to avoid a local fork),
  commits wait in `pending.jsonl` and are retried. Rejections go to `rejected.jsonl`.

Python 3.9 or newer. Runs next to a hone-node, by default at `http://127.0.0.1:4242`.

## Outside node owners

Anyone with stock Meshtastic radios and a Raspberry Pi can join with one command and sign
their own enrollment: see [JOIN.md](JOIN.md) (plain-language guide), `install.sh` (the Pi
installer), `web/join.html` (the offline signing page) and `hone-meshtastic join`
(`request` prints a code for the page, `finish` checks the page's signatures and enrolls).
`--mesh-host` also takes `serial:all` (every radio on USB) and `ble:<address>` (beta).

## Install

```bash
python3 -m venv ~/.hone-meshtastic/venv
~/.hone-meshtastic/venv/bin/pip install ./clients/hone-meshtastic
```

Windows: the same with `py -m venv %USERPROFILE%\.hone-meshtastic\venv`. Run it as a
background job under `pythonw` or `conhost.exe --headless` so no window opens.

## Use

```bash
hone-meshtastic detect                 # which radios are plugged in
hone-meshtastic setup                  # make the bridge key, add the hone channel
hone-meshtastic --owner josh run --dry-run   # watch what it would commit
hone-meshtastic --owner josh run       # the real thing (systemd unit in deploy/)
hone-meshtastic status                 # key, enrolled sensors, waiting and held commits
hone-meshtastic run --mesh-host 100.90.146.17:4403,100.90.146.17:4404   # boards over TCP
hone-meshtastic test --mesh-host 100.90.146.17:4403 --to '!ba0a157b'   # mesh test
```

`test` transmits: a text message asking for a delivery receipt, then a traceroute, on
the primary channel by default. It prints JSON and exits 0 only when the destination
itself acknowledged and the traceroute came back. An "implicit ack" (a neighbour was
heard rebroadcasting) is reported but does not count as delivered.

The owner defaults to the account of the hone-node the bridge submits to.

### Enrolling sensors

Board sensors: `enroll --node '!a35ac7e4' --kind heard`. Other readers' sensors:
`enroll --sensor grouchly-gps --type gps`. The messages to sign are also saved under
`to-sign/` in the data dir.

### Enrolling a stock radio's own sensors

Each mesh node and kind becomes a sensor named `<owner>/mesh-<node id>-<kind>`, for
example `josh/mesh-a1b2c3d4-env`. Kinds: `env`, `air`, `power`, `device`, `position`, `heard`.
Enrolling registers the sensor and enrolls this bridge's key for it; both entries are
signed by the owner's posting key, which does not need to be on the bridge machine:

```bash
hone-meshtastic --owner josh enroll --node '!a1b2c3d4' --kind env
# prints the two messages to sign with josh's posting key, then:
hone-meshtastic --owner josh enroll --node '!a1b2c3d4' --kind env \
  --register-sig <hex> --key-sig <hex>
```

(`--owner-key-file` signs both locally instead, for a key the operator holds on that machine.)

### The signed mesh packet

A radio with its own enrolled key sends this as a text message on the `hone` channel
(keep it under about 228 bytes):

```json
{"h":1,"s":"josh/flipper-subghz","o":"josh","b":"<batch hash>","n":3,"t":"sampled","v":-92.5,"g":"<signature>"}
```

`b` is the 32-byte batch hash and `g` the 64-byte Ed25519 signature over the node's
canonical `SENSOR_DATA_COMMIT` message (see `wire.py`), each as hex or base64url.
`v` (value) and `n` (reading count, default 1) are optional; `t` defaults to `sampled`.

## Files (in `~/.hone-meshtastic`, or `HONE_MESH_DATA`)

| File | What |
|---|---|
| `bridge.key` | the bridge's Ed25519 seed. Private. Never copy it into a repo or a message. |
| `sensors.json` | sensors enrolled to this bridge's key |
| `batches/<hash>.json` | the readings behind each committed hash |
| `pending.jsonl`, `accepted.jsonl`, `rejected.jsonl` | the node queue and its outcomes |
| `held.jsonl` | signed commits for sensors not enrolled yet |
| `to-sign/` | enrollment messages waiting for the owner's signature |

## Tests

```bash
pip install -e './clients/hone-meshtastic[test]' && pytest clients/hone-meshtastic
```

The canonical messages are checked against the node's own test vector in
`rust/hone-node/src/tx.rs`. Not yet tested against a live radio or a live node.
