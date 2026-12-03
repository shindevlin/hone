# Hone hooks: adapters

Hone records what the programs already running next to it see: a Meshtastic radio,
gpsd, rnsd, an RTL-SDR, an ADS-B feeder, Home Assistant. Each program gets a small
**adapter**. Every adapter writes the same signed reading format, so a reading from a
community adapter is committed exactly like one from a built-in.

## The owner decides

* `hone-meshtastic hooks scan --ask` looks for programs on this machine (read-only,
  a second at most) and asks yes or no for each one. Nothing is recorded before a yes.
* Each source records to its own sensor, `<owner>/hook-<adapter>-<6 hex>` (Meshtastic
  radios keep `<owner>/mesh-<node>-heard`), enrolled to the owner with `hone-join`.
* `hone-hooks list` shows every source, whether it is on, how many readings it made
  and when it last saw something. `hone-hooks off <id>` (or `off all`) stops it within
  seconds; the running recorder follows the list file. A "no" or an "off" sticks: a
  later scan never turns a source back on.
* Programs that carry people's messages (Meshtastic text, Reticulum announce names,
  Home Assistant beyond measurements) are recorded as counts, sizes and signal data
  only. The words are recorded only if the owner turns contents on for that one
  source (`hooks on <id> --contents`), and turning the source off clears that choice.

## Built-in adapters

| name | program | finds it by | records | sensor type |
|---|---|---|---|---|
| meshtastic | Meshtastic radio | USB ports, TCP 4403 | every packet heard, node list; text as length only by default | mesh_radio |
| gpsd | gpsd | TCP 2947 VERSION banner | every TPV and SKY report, no-fix too | gps |
| rtltcp | rtl_tcp (RTL-SDR) | TCP 1234 `RTL0` header | power scan 24 MHz to 1.7 GHz + rtl_433 decodes | sdr |
| reticulum | rnsd | `@rns/<name>` unix socket, TCP 37428, process | announces heard (hash, hops, app data size), interface stats, path table | mesh_network |
| adsb | readsb, dump1090, tar1090 | `/run/*/aircraft.json`, local web ports | aircraft.json snapshot every 15 s | adsb |
| homeassistant | Home Assistant | `:8123/manifest.json` | sensor, binary_sensor, weather, sun states every 60 s (needs a read token in `~/.hone-meshtastic/homeassistant.token`) | home_sensors |

The Reticulum adapter joins rnsd as an ordinary local client and never starts
interfaces of its own, never sends and never announces. If rnsd is not running it
waits and records that it is down.

## Writing an adapter

An adapter is a class in your own Python package:

```python
from hone_meshtastic.hooks.base import Adapter, Found, tcp_banner

class WeeWX(Adapter):
    name = "weewx"                 # 2-24 lowercase letters/digits; part of the sensor id
    title = "WeeWX weather station"
    register_type = "weather"      # SENSOR_REGISTER sensor_type
    kind = "weather"
    contents = False               # True if the program carries people's messages

    def probe(self, hosts):
        # Look, don't touch: read-only and quick. Return what you found.
        return [Found(self.name, f"{h}:8000", f"WeeWX at {h}")
                for h in hosts if tcp_banner(h, 8000, want=0) is not None]

    def run(self, core, stop, source, ctx):
        sid = core.sensor_id(source.sensor)
        core.declare(sid, self.kind, self.register_type, always=True)
        while not stop.is_set():
            reading = {"k": "obs", "temp_c": 21.5}      # whatever the program says
            core.record(sid, reading, value=reading["temp_c"])
            stop.wait(60)
```

Register it in your package's `pyproject.toml`:

```toml
[project.entry-points."hone.adapters"]
weewx = "hone_weewx:WeeWX"
```

Install it into the recorder's environment (`~/.hone-meshtastic/venv/bin/pip install
hone-weewx`) and run `hone-hooks scan --ask`.

Rules for adapters:

* Record everything the program reports, quiet periods included (`always=True` makes
  the core commit a quiet reading when nothing came). Don't judge what is useful.
* Never change the program's settings, never transmit, never write to it.
* Return soon after `stop` is set, and reconnect by yourself when the program drops
  (record a `{"k": "down", "error": ...}` reading when it does).
* Don't sign, don't talk to the chain, don't touch keys: `core.record` does the rest.
* If the program carries messages, set `contents = True` and keep the words out unless
  `source.contents` is true.
* A community adapter cannot take a built-in's name, and a broken one is skipped with
  a warning instead of stopping the others.
