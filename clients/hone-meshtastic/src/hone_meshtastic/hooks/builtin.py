"""Built-in adapters: Meshtastic, gpsd, rtl_tcp, ADS-B feeders, Home Assistant.

The first three wrap the readers Hone already runs on nebra and grouchly, so a
reading looks the same whichever way it was turned on. Reticulum is in reticulum.py.
"""

from __future__ import annotations

import argparse
import json
import logging
import os
import threading
import time
from pathlib import Path
from typing import Any, Dict, List, Optional

from .base import Adapter, Found, http_get, split_hostport, tcp_banner

log = logging.getLogger("hone-meshtastic.hooks")


def _ns(ctx: Any, **over: Any) -> argparse.Namespace:
    """A copy of the run arguments with a few overridden for one source."""
    base = dict(vars(ctx)) if ctx is not None else {}
    base.update(over)
    return argparse.Namespace(**base)


def _sid(core: Any, source: Any) -> str:
    return core.sensor_id(source.sensor)


# ── Meshtastic ───────────────────────────────────────────────────────────

class Meshtastic(Adapter):
    name = "meshtastic"
    title = "Meshtastic radio (USB or WiFi)"
    register_type = "mesh_radio"
    kind = "heard"
    contents = True           # text messages: recorded as length only unless allowed
    self_named = True         # one sensor per board, named by the board's node id
    needs = ("meshtastic",)

    def probe(self, hosts: List[str]) -> List[Found]:
        out: List[Found] = []
        try:
            from ..ports import detect_ports
            from ..readers.mesh import stable_path
            for p in detect_ports():
                if p.score > 0:
                    out.append(Found(self.name, "serial:" + stable_path(p.device),
                                     f"Meshtastic radio on USB ({p.description or p.device})",
                                     {"reason": p.reason}))
        except Exception as e:  # noqa: BLE001 - pyserial may be missing
            log.debug("meshtastic USB probe: %s", e)
        for h in hosts:
            # Connect and close only: the radio serves one API client at a time.
            if tcp_banner(h, 4403, timeout=0.5, want=0) is not None:
                out.append(Found(self.name, f"{h}:4403", f"Meshtastic radio on WiFi at {h}"))
        return out

    def run(self, core: Any, stop: threading.Event, source: Any, ctx: Any) -> None:
        from ..readers import mesh
        target = mesh.parse_target(source.endpoint)
        mesh.board_loop(core, stop, target, _ns(ctx, mesh_contents=bool(source.contents)))


# ── gpsd ─────────────────────────────────────────────────────────────────

class Gpsd(Adapter):
    name = "gpsd"
    title = "GPS receiver through gpsd"
    register_type = "gps"
    kind = "gps"

    def probe(self, hosts: List[str]) -> List[Found]:
        out = []
        for h in hosts:
            b = tcp_banner(h, 2947, timeout=0.6)
            if b and b'"VERSION"' in b:
                rel = ""
                try:
                    rel = json.loads(b.split(b"\n", 1)[0]).get("release", "")
                except ValueError:
                    pass
                out.append(Found(self.name, f"{h}:2947", f"gpsd {rel} at {h}".replace("  ", " "),
                                 {"release": rel}))
        return out

    def run(self, core: Any, stop: threading.Event, source: Any, ctx: Any) -> None:
        from ..readers import gps
        sid = _sid(core, source)
        core.declare(sid, gps.KIND, gps.REGISTER_TYPE, always=True)
        host, port = split_hostport(source.endpoint, 2947)
        gps._follow(core, stop, sid, host, port)


# ── rtl_tcp (RTL-SDR) ────────────────────────────────────────────────────

TUNERS = {1: "E4000", 2: "FC0012", 3: "FC0013", 4: "FC2580", 5: "R820T", 6: "R828D"}


class RtlTcp(Adapter):
    name = "rtltcp"
    title = "RTL-SDR dongle through rtl_tcp"
    register_type = "sdr"
    kind = "sdr"
    needs = ("numpy",)

    def probe(self, hosts: List[str]) -> List[Found]:
        out = []
        for h in hosts:
            # rtl_tcp greets every client with "RTL0" + tuner type + gain count.
            b = tcp_banner(h, 1234, timeout=0.6, want=12)
            if b and b.startswith(b"RTL0"):
                tuner = TUNERS.get(int.from_bytes(b[4:8], "big"), "unknown") if len(b) >= 8 else "?"
                out.append(Found(self.name, f"{h}:1234", f"RTL-SDR ({tuner} tuner) on rtl_tcp at {h}",
                                 {"tuner": tuner}))
        return out

    def run(self, core: Any, stop: threading.Event, source: Any, ctx: Any) -> None:
        from ..readers import sdr
        host, port = split_hostport(source.endpoint, 1234)
        sdr.run(core, stop, _ns(ctx, sdr_source=None, sdr_sensor=_sid(core, source),
                                sdr_host=host, sdr_port=port))


# ── ADS-B feeders (readsb, dump1090, tar1090) ────────────────────────────

ADSB_FILES = ("/run/readsb/aircraft.json", "/run/dump1090-fa/aircraft.json",
              "/run/dump1090-mutability/aircraft.json", "/run/dump1090/aircraft.json",
              "/run/adsb-feeder-ultrafeeder/readsb/aircraft.json")
ADSB_URLS = ("http://{h}/tar1090/data/aircraft.json", "http://{h}:8080/data/aircraft.json",
             "http://{h}/dump1090-fa/data/aircraft.json", "http://{h}:8504/data/aircraft.json")


def _aircraft_doc(raw: Optional[bytes]) -> Optional[Dict[str, Any]]:
    try:
        doc = json.loads(raw or b"")
    except ValueError:
        return None
    return doc if isinstance(doc, dict) and isinstance(doc.get("aircraft"), list) else None


class Adsb(Adapter):
    name = "adsb"
    title = "ADS-B feeder (readsb, dump1090, tar1090)"
    register_type = "adsb"
    kind = "adsb"

    def probe(self, hosts: List[str]) -> List[Found]:
        out = []
        for f in ADSB_FILES:
            try:
                if _aircraft_doc(Path(f).read_bytes()) is not None:
                    out.append(Found(self.name, "file:" + f, f"ADS-B feeder ({f})"))
            except OSError:
                pass
        for h in hosts:
            for u in ADSB_URLS:
                url = u.format(h=h)
                st, body = http_get(url, timeout=0.8)
                if st == 200 and _aircraft_doc(body) is not None:
                    out.append(Found(self.name, url, f"ADS-B feeder at {url}"))
                    break
        return out

    @staticmethod
    def read(endpoint: str) -> Dict[str, Any]:
        if endpoint.startswith("file:"):
            raw = Path(endpoint[5:]).read_bytes()
        else:
            st, raw = http_get(endpoint, timeout=3.0)
            if st != 200:
                raise ConnectionError(f"HTTP {st}")
        doc = _aircraft_doc(raw)
        if doc is None:
            raise ValueError("not an aircraft.json")
        return doc

    def run(self, core: Any, stop: threading.Event, source: Any, ctx: Any) -> None:
        sid = _sid(core, source)
        core.declare(sid, self.kind, self.register_type, always=True)
        every = float(getattr(ctx, "adsb_poll", None) or 15.0)
        while not stop.is_set():
            try:
                doc = self.read(source.endpoint)
                ac = doc.get("aircraft") or []
                core.record(sid, {"k": "aircraft", "now": doc.get("now"),
                                  "messages": doc.get("messages"), "n": len(ac),
                                  "aircraft": ac}, value=float(len(ac)))
            except (OSError, ValueError, ConnectionError) as e:
                core.record(sid, {"k": "down", "error": str(e)[:200]}, value=None)
            stop.wait(every)


# ── Home Assistant ───────────────────────────────────────────────────────

HA_DOMAINS = ("sensor", "binary_sensor", "weather", "sun")


def ha_token(ctx: Any) -> Optional[str]:
    tok = os.environ.get("HONE_HA_TOKEN")
    if tok:
        return tok.strip()
    p = Path(getattr(ctx, "data_dir", ".")) / "homeassistant.token"
    try:
        return p.read_text().strip() or None
    except OSError:
        return None


def ha_entities(states: List[Dict[str, Any]], contents: bool) -> List[Dict[str, Any]]:
    """Measurements only (sensor, binary_sensor, weather, sun) unless the owner allowed
    everything: people's whereabouts, notifications and the like stay out by default."""
    out = []
    for e in states or []:
        eid = str(e.get("entity_id", ""))
        if not contents and eid.split(".", 1)[0] not in HA_DOMAINS:
            continue
        attrs = e.get("attributes") or {}
        rec = {"id": eid, "state": e.get("state"), "changed": e.get("last_changed"),
               "unit": attrs.get("unit_of_measurement"), "class": attrs.get("device_class")}
        out.append({k: v for k, v in rec.items() if v is not None})
    return out


class HomeAssistant(Adapter):
    name = "homeassistant"
    title = "Home Assistant (sensor readings)"
    register_type = "home_sensors"
    kind = "homeassistant"
    contents = True           # beyond measurements only when the owner allows it

    def probe(self, hosts: List[str]) -> List[Found]:
        out = []
        for h in hosts:
            st, body = http_get(f"http://{h}:8123/manifest.json", timeout=0.8)
            if st == 200 and body and b"Home Assistant" in body:
                out.append(Found(self.name, f"http://{h}:8123",
                                 f"Home Assistant at {h} (needs a read token to record)"))
        return out

    def run(self, core: Any, stop: threading.Event, source: Any, ctx: Any) -> None:
        sid = _sid(core, source)
        core.declare(sid, self.kind, self.register_type, always=True)
        every = float(getattr(ctx, "ha_poll", None) or 60.0)
        while not stop.is_set():
            tok = ha_token(ctx)
            if not tok:
                core.record(sid, {"k": "waiting", "why": "no Home Assistant token yet"})
            else:
                st, body = http_get(source.endpoint.rstrip("/") + "/api/states", timeout=10,
                                    headers={"Authorization": "Bearer " + tok})
                try:
                    if st != 200:
                        raise ConnectionError(f"HTTP {st}")
                    ents = ha_entities(json.loads(body), bool(source.contents))
                    core.record(sid, {"k": "states", "n": len(ents), "entities": ents},
                                value=float(len(ents)))
                except (ValueError, ConnectionError) as e:
                    core.record(sid, {"k": "down", "error": str(e)[:200]})
            stop.wait(every)
