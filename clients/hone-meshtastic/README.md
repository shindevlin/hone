# hone-meshtastic

Bridges stock Meshtastic radios (Heltec V3/V4, SenseCAP T1000-E, T-Beam, RAK and
others) to the HONE chain. It replaces the archived Node.js bridge
(`_archived/bin/hone-meshtastic`, `_archived/scripts/meshtastic-setup.sh`).

What it does:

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
  committed; anything else is logged with the command that enrolls it.
- **Never shows a reading as confirmed before the node accepts it.** If the node is
  down or has no peers (it refuses entries with zero peers, to avoid a local fork),
  commits wait in `pending.jsonl` and are retried. Rejections go to `rejected.jsonl`.

Python 3.9 or newer. Runs next to a hone-node, by default at `http://127.0.0.1:4242`.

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
hone-meshtastic status                 # key, enrolled sensors, waiting commits
```

### Enrolling a stock radio's sensors

Each mesh node and kind becomes a sensor named `<owner>/mesh-<node id>-<kind>`, for
example `josh/mesh-a1b2c3d4-env`. Kinds: `env`, `air`, `power`, `device`, `position`.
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

## Tests

```bash
pip install -e './clients/hone-meshtastic[test]' && pytest clients/hone-meshtastic
```

The canonical messages are checked against the node's own test vector in
`rust/hone-node/src/tx.rs`. Not yet tested against a live radio or a live node.
