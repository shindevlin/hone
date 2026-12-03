"""Recorder core: readers hand it readings; it batches, signs and queues commits.

Every declared sensor gets one SensorDataCommit per interval: the batch of readings
is kept on disk (batches/<sha256>.json) and only its hash goes on chain, signed by
this host's bridge key. A sensor declared with always=True commits a quiet reading
when nothing arrived, so silence is recorded too.

Commits for sensors not yet enrolled to the bridge key are held on disk and
released by `enroll`, so nothing recorded before the owner signs is lost.
"""

from __future__ import annotations

import base64
import json
import logging
import threading
import time
from dataclasses import dataclass, field
from pathlib import Path
from typing import Any, Callable, Dict, List, Optional

from . import wire

log = logging.getLogger("hone-meshtastic")

COMMIT_SENSOR_TYPE = "sampled"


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


@dataclass
class _Sensor:
    sensor_id: str
    kind: str
    register_type: str
    always: bool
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
        (Path(cfg.data_dir) / "batches").mkdir(parents=True, exist_ok=True)

    def sensor_id(self, name: str) -> str:
        return f"{self.cfg.owner}/{name}"

    def declare(self, sensor_id: str, kind: str, register_type: str, always: bool = True) -> None:
        with self._lock:
            s = self.sensors.get(sensor_id)
            if s is None:
                self.sensors[sensor_id] = _Sensor(sensor_id, kind, register_type, always)
            elif always:
                s.always = True

    def record(self, sensor_id: str, reading: Dict[str, Any], value: Optional[float] = None) -> None:
        r = jsonable(dict(reading))
        r.setdefault("t", int(self.now()))
        with self._lock:
            s = self.sensors.get(sensor_id)
            if s is None:
                raise KeyError(f"sensor {sensor_id} was not declared")
            s.readings.append(r)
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
                    s.readings.append({"t": int(self.now()), "quiet": True})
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
                if s.sensor_id in self.registry:
                    self.send("/api/sensor/commit", body)
                    self.stats["commits"] += 1
                else:
                    self.hold("/api/sensor/commit", body)
                    self.stats["held"] += 1
                made += 1
        return made
