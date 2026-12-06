"""Recorder core: readers hand it readings; it batches, signs and queues commits.

Every declared sensor gets one SensorDataCommit per interval: the batch of readings
is kept on disk (batches/<sha256>.json) and only its hash goes on chain, signed by
this host's bridge key. A sensor declared with always=True commits a quiet reading
when nothing arrived, so silence is recorded too.

Commits for sensors not yet enrolled to the bridge key are held on disk and
released by `enroll`, so nothing recorded before the owner signs is lost.

Every reading carries (Josh 2026-12-05) `observed_at` (ms, when it was taken: the reader's `t`),
the relaying `device` {id, model, transport} and a GPS fix at that time: the newest gpsd fix or a
fixed station position (CoreConfig.fixed_fix), else `no_fix: true` with the last fix's age.
`record` refuses a reading it cannot say this for. The fix added here is blurred to 0.01 degrees
(about 1 km): a node with HONE_SENSOR_BATCH_DIR serves these batches publicly, and a fixed recorder
sits in its owner's home zone, which stays blurred for good.
ponytail: always blurred; a roaming recorder would need the phone's encrypted fix + 24 h reveal.
"""

from __future__ import annotations

import base64
import json
import logging
import threading
import time
from dataclasses import dataclass, field
from pathlib import Path
from typing import Any, Callable, Dict, List, Optional, Tuple

from . import wire

try:  # for the heard_at cell; without it commits still go in, with no /live stamp
    import h3
except ImportError:  # pragma: no cover
    h3 = None

log = logging.getLogger("hone-meshtastic")

COMMIT_SENSOR_TYPE = "sampled"
FIX_FRESH_S = 600  # an older fix is reported as no_fix with its age
HEARD_RES = 7      # heard_at cell resolution (about 5 km2): the public place on /live


def blur(lat: float, lon: float) -> Tuple[float, float]:
    return round(float(lat), 2), round(float(lon), 2)


class MissingObservation(ValueError):
    """A reading without observed time or relaying device is never recorded."""


def jsonable(obj: Any) -> Any:
    """Make a reader's dict safe for JSON: bytes become base64, protobufs are dropped."""
    if isinstance(obj, dict):
        return {str(k): jsonable(v) for k, v in obj.items() if k != "raw"}
    if isinstance(obj, (list, tuple)):
        return [jsonable(v) for v in obj]
    if isinstance(obj, (bytes, bytearray)):
        return "base64:" + base64.b64encode(bytes(obj)).decode()
    if obj is None or isinstance(obj, (str, int, float, bool)):
        return obj
    return str(obj)


class Registry:
    """Sensors enrolled to this bridge's key (data_dir/sensors.json)."""

    def __init__(self, data_dir: Path):
        self.path = Path(data_dir) / "sensors.json"
        self.sensors: Dict[str, Dict[str, Any]] = {}
        if self.path.exists():
            self.sensors = json.loads(self.path.read_text() or "{}")

    def add(self, sensor_id: str, kind: str, pubkey: str, **extra: Any) -> None:
        self.sensors[sensor_id] = {"kind": kind, "device_pubkey": pubkey,
                                   "enrolled": int(time.time()), **extra}
        self.path.parent.mkdir(parents=True, exist_ok=True)
        self.path.write_text(json.dumps(self.sensors, indent=2, sort_keys=True))

    def __contains__(self, sensor_id: str) -> bool:
        return sensor_id in self.sensors


@dataclass
class CoreConfig:
    owner: str
    chain_id: str
    data_dir: Path
    gateway_account: Optional[str] = None
    # Fixed station position (lat, lon, acc_m) from HONE_FIXED_LAT / HONE_FIXED_LON.
    fixed_fix: Optional[Tuple[float, float, float]] = None


@dataclass
class _Sensor:
    sensor_id: str
    kind: str
    register_type: str
    always: bool
    device: Optional[Dict[str, str]] = None
    readings: List[Dict[str, Any]] = field(default_factory=list)
    values: List[float] = field(default_factory=list)


Send = Callable[[str, Dict[str, Any]], None]


class Core:
    """Thread-safe. `send(path, body)` queues for the node; `hold(path, body)` parks it."""

    def __init__(self, cfg: CoreConfig, signer: Any, registry: Registry, send: Send,
                 hold: Optional[Send] = None, now: Callable[[], float] = time.time):
        self.cfg = cfg
        self.signer = signer
        self.registry = registry
        self.send = send
        self.hold = hold or send
        self.now = now
        self.sensors: Dict[str, _Sensor] = {}
        self.stats = {"readings": 0, "commits": 0, "held": 0, "relayed": 0}
        self._lock = threading.RLock()
        self.last_fix: Optional[Dict[str, Any]] = None  # newest gpsd fix seen by any reader
        (Path(cfg.data_dir) / "batches").mkdir(parents=True, exist_ok=True)

    def sensor_id(self, name: str) -> str:
        return f"{self.cfg.owner}/{name}"

    def declare(self, sensor_id: str, kind: str, register_type: str, always: bool = True,
                device: Optional[Dict[str, str]] = None) -> None:
        """`device`: what relays this sensor's readings (default: this bridge host, over `kind`)."""
        with self._lock:
            s = self.sensors.get(sensor_id)
            if s is None:
                self.sensors[sensor_id] = _Sensor(sensor_id, kind, register_type, always, device)
            else:
                s.always = s.always or always
                s.device = device or s.device

    def _device(self, s: "_Sensor") -> Dict[str, str]:
        if s.device is not None:
            return s.device
        pub = getattr(self.signer, "public_key_hex", "") or ""
        return {"id": pub[:16], "model": "hone-meshtastic", "transport": s.kind}

    def _note_fix(self, r: Dict[str, Any], observed_s: float) -> None:
        if r.get("k") == "tpv" and (r.get("mode") or 0) >= 2 and "lat" in r and "lon" in r:
            acc = max(float(r.get("epx") or 0), float(r.get("epy") or 0)) or None
            self.last_fix = {"lat": r["lat"], "lon": r["lon"], "acc_m": acc, "src": "gpsd",
                             "t": observed_s}

    def observe(self, s: "_Sensor", r: Dict[str, Any]) -> Dict[str, Any]:
        """Add observed_at, device and fix (or no_fix) to a reading; refuse if it cannot."""
        t = r.get("t")
        if not isinstance(t, (int, float)) or isinstance(t, bool) or t <= 0:
            raise MissingObservation("reading refused: no observed_at")
        dev = self._device(s)
        if not all(str(dev.get(k) or "") for k in ("id", "model", "transport")):
            raise MissingObservation("reading refused: no relaying device")
        self._note_fix(r, t)
        r["observed_at"] = int(t * 1000)
        r["device"] = dict(dev)
        if self.cfg.fixed_fix:
            lat, lon, acc = self.cfg.fixed_fix
            blat, blon = blur(lat, lon)
            r["fix"] = {"lat": blat, "lon": blon, "blurred_deg": 0.01, "acc_m": acc, "src": "fixed"}
            return r
        f = self.last_fix
        if f and abs(t - f["t"]) <= FIX_FRESH_S:
            blat, blon = blur(f["lat"], f["lon"])
            r["fix"] = {"lat": blat, "lon": blon, "blurred_deg": 0.01, "acc_m": f["acc_m"], "src": f["src"],
                        "age_s": int(abs(t - f["t"]))}
        else:
            r["no_fix"] = True
            r["last_fix_age_s"] = int(t - f["t"]) if f else None
        return r

    def record(self, sensor_id: str, reading: Dict[str, Any], value: Optional[float] = None) -> None:
        r = jsonable(dict(reading))
        r.setdefault("t", int(self.now()))
        with self._lock:
            s = self.sensors.get(sensor_id)
            if s is None:
                raise KeyError(f"sensor {sensor_id} was not declared")
            s.readings.append(self.observe(s, r))
            if isinstance(value, (int, float)) and not isinstance(value, bool):
                s.values.append(float(value))
            self.stats["readings"] += 1

    def relay(self, body: Dict[str, Any]) -> None:
        """A commit some device already signed: pass it on untouched."""
        with self._lock:
            self.send("/api/sensor/commit", body)
            self.stats["relayed"] += 1

    def flush(self) -> int:
        made = 0
        with self._lock:
            for s in self.sensors.values():
                if not s.readings:
                    if not s.always:
                        continue
                    s.readings.append(self.observe(s, {"t": int(self.now()), "quiet": True}))
                readings, values = s.readings, s.values
                s.readings, s.values = [], []
                batch = {"v": 1, "sensor_id": s.sensor_id, "owner": self.cfg.owner,
                         "kind": s.kind, "readings": readings}
                h = wire.batch_hash(batch)
                (Path(self.cfg.data_dir) / "batches" / f"{h}.json").write_text(
                    json.dumps(batch, sort_keys=True, separators=(",", ":")))
                value = round(sum(values) / len(values), 4) if values else None
                msg = wire.sensor_data_commit_message(self.cfg.chain_id, s.sensor_id,
                                                      self.cfg.owner, h, len(readings),
                                                      COMMIT_SENSOR_TYPE)
                body = wire.commit_body(s.sensor_id, self.cfg.owner, h, len(readings),
                                        COMMIT_SENSOR_TYPE, self.signer.sign_hex(msg), value)
                stamp = self.heard_at(s.sensor_id, h, readings)
                if stamp:
                    body["heard_at"] = stamp
                if s.sensor_id in self.registry:
                    self.send("/api/sensor/commit", body)
                    self.stats["commits"] += 1
                else:
                    self.hold("/api/sensor/commit", body)
                    self.stats["held"] += 1
                made += 1
        return made

    def heard_at(self, sensor_id: str, batch_hash: str, readings: List[Dict[str, Any]]) -> Optional[Dict[str, Any]]:
        """Where and when this bridge heard the batch, signed by the bridge key (node kind "device": the key enrolled
        for the sensor, stamping for its owner). Shown on /live by its res-7 cell. Built from the newest reading's
        (already blurred) fix; no_fix when it has none."""
        if not readings:
            return None
        last = readings[-1]
        p: Dict[str, Any] = {"kind": "heard_at", "sensor_id": sensor_id, "batch_hash": batch_hash,
                             "gw": self.cfg.owner, "observed_at": last.get("observed_at"),
                             "device": last.get("device")}
        f = last.get("fix")
        if f:
            if h3 is None:
                log.warning("h3 not installed: commit sent without heard_at")
                return None
            p["cell"] = h3.latlng_to_cell(f["lat"], f["lon"], HEARD_RES)
            p["loc_src"] = f.get("src")
        else:
            p["no_fix"] = True
            p["last_fix_age_s"] = last.get("last_fix_age_s")
        for k in ("device_time", "received_at", "clock_offset_ms"):
            if last.get(k) is not None:
                p[k] = last[k]
        payload = json.dumps(p, sort_keys=True, separators=(",", ":"))
        return {"payload": payload, "key": "device", "pub": self.signer.public_key_hex,
                "sig": self.signer.sign_hex(payload)}
