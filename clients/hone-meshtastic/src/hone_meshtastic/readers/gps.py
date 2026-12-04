"""GPS reader: records every gpsd report (TPV position and SKY satellites).

Connects to gpsd over TCP (default the grouchly tailnet bridge), turns on JSON
watching, and hands every TPV and SKY report to the core. A report with no fix
(TPV mode 1) or no satellites is recorded too: an empty sky is data.
"""

from __future__ import annotations

import json
import logging
import socket
import threading
from typing import Any, Dict, List, Optional, Tuple

log = logging.getLogger("hone-meshtastic.gps")

REGISTER_TYPE = "gps"
KIND = "gps"
WATCH = b'?WATCH={"enable":true,"json":true};\n'



def add_args(group) -> None:
    group.add_argument("--gps-source", action="append", default=None, metavar="NAME=HOST:PORT",
                       help="a gpsd to record, as sensor name = host:port; repeat for more "
                            "receivers (default grouchly-gps=100.90.146.17:2947). The "
                            "sensor id is <owner>/<NAME>.")


def sources(core: Any, args: Any) -> List[Tuple[str, str, int]]:
    """(sensor id, host, port) for every gpsd to record."""
    out = []
    for spec in (getattr(args, "gps_source", None) or ["grouchly-gps=100.90.146.17:2947"]):
        name, _, addr = spec.partition("=")
        host, _, port = addr.rpartition(":")
        if not name or not host or not port.isdigit():
            raise ValueError(f"--gps-source wants NAME=HOST:PORT, got {spec!r}")
        out.append((name if "/" in name else core.sensor_id(name), host, int(port)))
    return out


def to_reading(report: Dict[str, Any]) -> Dict[str, Any]:
    """Turn one gpsd JSON report into a reading dict. Nothing is skipped or trimmed:
    we don't judge what is useful, the chain does. TPV and SKY get two summary
    fields (mode; satellites seen and used) so they are easy to read back."""
    cls = str(report.get("class") or "unknown")
    r: Dict[str, Any] = {"k": cls.lower(), **{k: v for k, v in report.items() if k != "class"}}
    if cls == "TPV":
        r.setdefault("mode", 0)
    elif cls == "SKY":
        sats = report.get("satellites") or []
        r["seen"] = len(sats)
        r["used"] = sum(1 for s in sats if s.get("used"))
    return r


def value_of(r: Dict[str, Any]) -> Optional[float]:
    """Representative number: fix mode for positions, satellites used for sky reports."""
    if r.get("k") == "tpv":
        return float(r.get("mode", 0))
    if r.get("k") == "sky":
        return float(r.get("used", 0))
    return None


def _stream(host: str, port: int, stop: threading.Event, timeout: float = 5.0):
    """Yield gpsd JSON reports until the connection drops or stop is set."""
    with socket.create_connection((host, port), timeout=timeout) as s:
        s.settimeout(1.0)
        s.sendall(WATCH)
        buf = b""
        while not stop.is_set():
            try:
                chunk = s.recv(65536)
            except socket.timeout:
                continue
            if not chunk:
                raise ConnectionError("gpsd closed the connection")
            buf += chunk
            while b"\n" in buf:
                line, buf = buf.split(b"\n", 1)
                line = line.strip()
                if not line:
                    continue
                try:
                    yield json.loads(line)
                except ValueError:
                    log.debug("skipping non-JSON gpsd line")


def _follow(core: Any, stop: threading.Event, sid: str, host: str, port: int) -> None:
    backoff = 1.0
    while not stop.is_set():
        try:
            log.info("gps: connecting to gpsd %s:%s as %s", host, port, sid)
            for report in _stream(host, port, stop):
                r = to_reading(report)
                core.record(sid, r, value=value_of(r))
                backoff = 1.0
        except (OSError, ConnectionError) as e:
            log.warning("gps %s: %s; retrying in %.0fs", sid, e, backoff)
            core.record(sid, {"k": "down", "error": str(e)[:200]}, value=None)
            stop.wait(backoff)
            backoff = min(backoff * 2, 60.0)


def run(core: Any, stop: threading.Event, args: Any) -> None:
    """One thread per receiver; returns when stop is set and they have finished."""
    srcs = sources(core, args)
    for sid, _, _ in srcs:
        core.declare(sid, KIND, REGISTER_TYPE, always=True)
    threads = [threading.Thread(target=_follow, args=(core, stop, sid, h, p),
                                name=f"gps:{sid}", daemon=True) for sid, h, p in srcs]
    for t in threads:
        t.start()
    for t in threads:
        t.join()
