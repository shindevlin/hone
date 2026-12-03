"""Turn Meshtastic packets into signed HONE sensor commits."""

from __future__ import annotations

import json
import logging
import time
from collections import OrderedDict
from dataclasses import dataclass, field
from pathlib import Path
from typing import Any, Callable, Dict, List, Optional

from . import wire

log = logging.getLogger("hone-meshtastic")

# kind -> (telemetry key in the packet, metric used as the representative value)
TELEMETRY_KINDS = {
    "env": ("environmentMetrics", "temperature"),
    "air": ("airQualityMetrics", "pm25Standard"),
    "power": ("powerMetrics", "ch1Voltage"),
    "device": ("deviceMetrics", "batteryLevel"),
}
KINDS = tuple(TELEMETRY_KINDS) + ("position",)
REGISTER_TYPES = {"env": "environment", "air": "air_quality", "power": "power",
                  "device": "device_health", "position": "gps"}
COMMIT_SENSOR_TYPE = "sampled"


def node_hex(node_id: str) -> str:
    return node_id.lstrip("!").lower()


def sensor_id_for(owner: str, node_id: str, kind: str) -> str:
    return f"{owner}/mesh-{node_hex(node_id)}-{kind}"


class Registry:
    """Sensors this bridge has enrolled its key for (data_dir/sensors.json)."""

    def __init__(self, data_dir: Path):
        self.path = Path(data_dir) / "sensors.json"
        self.sensors: Dict[str, Dict[str, Any]] = {}
        if self.path.exists():
            self.sensors = json.loads(self.path.read_text() or "{}")

    def add(self, sensor_id: str, node_id: str, kind: str, pubkey: str) -> None:
        self.sensors[sensor_id] = {"node": "!" + node_hex(node_id), "kind": kind,
                                   "device_pubkey": pubkey, "enrolled": int(time.time())}
        self.path.parent.mkdir(parents=True, exist_ok=True)
        self.path.write_text(json.dumps(self.sensors, indent=2, sort_keys=True))

    def __contains__(self, sensor_id: str) -> bool:
        return sensor_id in self.sensors


@dataclass
class Batch:
    sensor_id: str
    node: str
    kind: str
    readings: List[Dict[str, Any]] = field(default_factory=list)


@dataclass
class BridgeConfig:
    owner: str
    chain_id: str
    data_dir: Path
    gateway_account: Optional[str] = None
    channel_index: Optional[int] = None  # signed HONE packets are only taken from this channel
    min_readings: int = 1


class Bridge:
    """Pure packet logic, no radio and no network, so it can be tested directly.

    `enqueue(path, body)` receives every request the bridge wants sent to the node.
    """

    def __init__(self, cfg: BridgeConfig, signer: Any, registry: Registry,
                 enqueue: Callable[[str, Dict[str, Any]], None],
                 now: Callable[[], float] = time.time):
        self.cfg = cfg
        self.signer = signer
        self.registry = registry
        self.enqueue = enqueue
        self.now = now
        self.batches: Dict[str, Batch] = {}
        self.unenrolled_seen: Dict[str, float] = {}
        self._recent: "OrderedDict[Any, None]" = OrderedDict()
        self.stats = {"packets": 0, "relayed": 0, "readings": 0, "commits": 0,
                      "ignored": 0, "bad_hone_packets": 0}
        (Path(cfg.data_dir) / "batches").mkdir(parents=True, exist_ok=True)

    # ── packet intake ────────────────────────────────────────────────────
    def _duplicate(self, packet: Dict[str, Any]) -> bool:
        key = (packet.get("from"), packet.get("id"))
        if key[1] is None:
            return False
        if key in self._recent:
            return True
        self._recent[key] = None
        if len(self._recent) > 512:
            self._recent.popitem(last=False)
        return False

    def on_packet(self, packet: Dict[str, Any]) -> None:
        decoded = packet.get("decoded") or {}
        port = decoded.get("portnum")
        if not port or self._duplicate(packet):
            return
        self.stats["packets"] += 1
        node = packet.get("fromId") or ("!%08x" % int(packet.get("from", 0)))
        if port == "TEXT_MESSAGE_APP":
            self._on_text(decoded.get("text", ""), node, packet.get("channel", 0))
        elif port == "TELEMETRY_APP":
            tel = decoded.get("telemetry") or {}
            for kind, (key, _) in TELEMETRY_KINDS.items():
                if isinstance(tel.get(key), dict) and tel[key]:
                    self._add_reading(node, kind, dict(tel[key]), tel.get("time"))
        elif port == "POSITION_APP":
            pos = decoded.get("position") or {}
            if "latitude" in pos and "longitude" in pos:
                keep = {k: pos[k] for k in ("latitude", "longitude", "altitude", "satsInView",
                                            "precisionBits", "groundSpeed") if k in pos}
                self._add_reading(node, "position", keep, pos.get("time"))
        else:
            self.stats["ignored"] += 1

    def _on_text(self, text: str, node: str, channel: int) -> None:
        if self.cfg.channel_index is not None and channel != self.cfg.channel_index:
            return
        try:
            r = wire.parse_mesh_packet(text)
        except wire.PacketError as e:
            self.stats["bad_hone_packets"] += 1
            log.warning("bad HONE packet from %s: %s", node, e)
            return
        if r is None:
            return
        body = wire.commit_body(r.sensor_id, r.owner, r.batch_hash, r.reading_count,
                                r.sensor_type, r.signature, r.value,
                                gateway_account=self.cfg.gateway_account or self.cfg.owner)
        log.info("relaying signed reading %s from mesh node %s", r.sensor_id, node)
        self.enqueue("/api/sensor/commit", body)
        self.stats["relayed"] += 1

    def _add_reading(self, node: str, kind: str, metrics: Dict[str, Any],
                     t: Optional[int]) -> None:
        sid = sensor_id_for(self.cfg.owner, node, kind)
        if sid not in self.registry:
            last = self.unenrolled_seen.get(sid, 0)
            if self.now() - last > 3600:
                log.info("heard %s from %s; not enrolled, so not committed. "
                         "Enroll it with: hone-meshtastic enroll --node %s --kind %s",
                         kind, node, node, kind)
                self.unenrolled_seen[sid] = self.now()
            return
        b = self.batches.setdefault(sid, Batch(sid, node, kind))
        b.readings.append({"t": int(t) if t else int(self.now()), **metrics})
        self.stats["readings"] += 1

    # ── batching and signing ─────────────────────────────────────────────
    def flush(self) -> int:
        """Sign one commit per sensor with pending readings. Returns how many."""
        made = 0
        for sid in list(self.batches):
            b = self.batches[sid]
            if len(b.readings) < self.cfg.min_readings:
                continue
            del self.batches[sid]
            batch = {"v": 1, "sensor_id": sid, "owner": self.cfg.owner,
                     "mesh_node": b.node, "kind": b.kind, "readings": b.readings}
            h = wire.batch_hash(batch)
            (Path(self.cfg.data_dir) / "batches" / f"{h}.json").write_text(
                json.dumps(batch, sort_keys=True, separators=(",", ":")))
            value = self._value(b)
            msg = wire.sensor_data_commit_message(self.cfg.chain_id, sid, self.cfg.owner, h,
                                                  len(b.readings), COMMIT_SENSOR_TYPE)
            sig = self.signer.sign_hex(msg)
            self.enqueue("/api/sensor/commit", wire.commit_body(
                sid, self.cfg.owner, h, len(b.readings), COMMIT_SENSOR_TYPE, sig, value))
            self.stats["commits"] += 1
            made += 1
        return made

    @staticmethod
    def _value(b: Batch) -> Optional[float]:
        if b.kind == "position":
            return None
        metric = TELEMETRY_KINDS[b.kind][1]
        vals = [r[metric] for r in b.readings
                if isinstance(r.get(metric), (int, float)) and not isinstance(r.get(metric), bool)]
        return round(sum(vals) / len(vals), 4) if vals else None
