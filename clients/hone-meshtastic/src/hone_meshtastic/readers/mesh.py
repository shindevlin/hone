"""Meshtastic reader: radios on USB serial or on a TCP bridge (meshtastic --host).

For each board it records, on the board's own sensor <owner>/mesh-<board>-heard:
every packet the board receives (all port types, other people's nodes too) and a
node-list snapshot each interval. A quiet interval is recorded as quiet.

It also relays device-signed HONE packets from the hone channel, and gives
enrolled mesh nodes (a SenseCAP, say) their own sensors per kind:
<owner>/mesh-<node>-env|air|power|device|position.
"""

from __future__ import annotations

import logging
import re
import threading
import time
from collections import OrderedDict
from typing import Any, Dict, List, Optional, Tuple

from .. import wire
from ..channel import DEFAULT_CHANNEL, DEFAULT_PSK, ensure_channel
from ..ports import detect_ports

log = logging.getLogger("hone-meshtastic")

TELEMETRY_KINDS = {
    "env": ("environmentMetrics", "temperature"),
    "air": ("airQualityMetrics", "pm25Standard"),
    "power": ("powerMetrics", "ch1Voltage"),
    "device": ("deviceMetrics", "batteryLevel"),
}
KINDS = tuple(TELEMETRY_KINDS) + ("position", "heard")
REGISTER_TYPES = {"env": "environment", "air": "air_quality", "power": "power",
                  "device": "device_health", "position": "gps", "heard": "mesh_radio"}

# Ports that carry what people write to each other. With contents off, a packet on
# one of these (or one we could not decrypt) is recorded with its sizes, not its words.
MESSAGE_PORTS = {"TEXT_MESSAGE_APP", "TEXT_MESSAGE_COMPRESSED_APP", "ALERT_APP",
                 "STORE_FORWARD_APP", "RANGE_TEST_APP", "SIMULATOR_APP"}


def without_contents(packet: Dict[str, Any]) -> Dict[str, Any]:
    """A copy of the packet with message words and ciphertext replaced by their sizes.
    Everything else (who, when, signal, hops, channel, port) is kept."""
    p = dict(packet)
    if "encrypted" in p:
        enc = p.pop("encrypted")
        p["encrypted_len"] = len(enc) if isinstance(enc, (str, bytes, bytearray)) else None
    d = p.get("decoded")
    if isinstance(d, dict) and d.get("portnum") in MESSAGE_PORTS:
        d = dict(d)
        for k in ("text", "payload", "storeAndForward"):
            if k in d:
                v = d.pop(k)
                d[k + "_len"] = len(v) if isinstance(v, (str, bytes, bytearray)) else None
        p["decoded"] = d
    p["contents"] = "withheld"
    return p


def node_hex(node_id: str) -> str:
    return node_id.lstrip("!").lower()


def sensor_name(node_id: str, kind: str) -> str:
    return f"mesh-{node_hex(node_id)}-{kind}"


def node_summary(nodes: Optional[Dict[str, Any]]) -> List[Dict[str, Any]]:
    out = []
    for n in (nodes or {}).values():
        user = n.get("user") or {}
        rec = {"num": n.get("num"), "id": user.get("id"), "longName": user.get("longName"),
               "shortName": user.get("shortName"), "hwModel": user.get("hwModel"),
               "lastHeard": n.get("lastHeard"), "snr": n.get("snr"),
               "hopsAway": n.get("hopsAway")}
        if n.get("position"):
            rec["position"] = {k: n["position"].get(k) for k in ("latitude", "longitude", "altitude", "time")
                               if k in n["position"]}
        if n.get("deviceMetrics"):
            rec["deviceMetrics"] = n["deviceMetrics"]
        out.append({k: v for k, v in rec.items() if v is not None})
    return out


class MeshHandler:
    """Packet logic for one board. No radio, no network: tested directly."""

    def __init__(self, core: Any, board_id: str, channel_index: Optional[int] = None,
                 now=time.time, contents: bool = True):
        self.core = core
        self.contents = contents  # False: record message sizes, not words (hooks default)
        self.board_id = "!" + node_hex(board_id)
        self.channel_index = channel_index
        self.now = now
        self.heard_sensor = core.sensor_id(sensor_name(self.board_id, "heard"))
        core.declare(self.heard_sensor, "heard", REGISTER_TYPES["heard"], always=True)
        self._recent: "OrderedDict[Tuple[Any, Any], None]" = OrderedDict()
        self._hinted: Dict[str, float] = {}
        self.stats = {"packets": 0, "bad_hone_packets": 0}

    def _duplicate(self, packet: Dict[str, Any]) -> bool:
        key = (packet.get("from"), packet.get("id"))
        if key[1] is None:
            return False
        if key in self._recent:
            return True
        self._recent[key] = None
        if len(self._recent) > 1024:
            self._recent.popitem(last=False)
        return False

    def on_packet(self, packet: Dict[str, Any]) -> None:
        if self._duplicate(packet):
            return
        self.stats["packets"] += 1
        kept = packet if self.contents else without_contents(packet)
        self.core.record(self.heard_sensor, {"packet": kept,
                                             "t": packet.get("rxTime") or int(self.now())})
        decoded = packet.get("decoded") or {}
        port = decoded.get("portnum")
        node = packet.get("fromId") or ("!%08x" % int(packet.get("from", 0)))
        if port == "TEXT_MESSAGE_APP":
            self._on_text(decoded.get("text", ""), node, packet.get("channel", 0))
        elif port == "TELEMETRY_APP":
            tel = decoded.get("telemetry") or {}
            # Nothing is filtered for usefulness: an empty metrics block is still a reading.
            for kind, (key, metric) in TELEMETRY_KINDS.items():
                if isinstance(tel.get(key), dict):
                    self._node_reading(node, kind, dict(tel[key]), tel.get("time"),
                                       tel[key].get(metric))
        elif port == "POSITION_APP":
            # A position with no fix (no latitude) is recorded as it came.
            pos = {k: v for k, v in (decoded.get("position") or {}).items() if k != "raw"}
            self._node_reading(node, "position", pos, pos.get("time"), None)

    def snapshot(self, nodes: Optional[Dict[str, Any]]) -> None:
        self.core.record(self.heard_sensor, {"nodes": node_summary(nodes)})

    def _on_text(self, text: str, node: str, channel: int) -> None:
        if self.channel_index is not None and channel != self.channel_index:
            return
        try:
            r = wire.parse_mesh_packet(text)
        except wire.PacketError as e:
            self.stats["bad_hone_packets"] += 1
            log.warning("bad HONE packet from %s: %s", node, e)
            return
        if r is None:
            return
        log.info("relaying signed reading %s from mesh node %s", r.sensor_id, node)
        self.core.relay(wire.commit_body(
            r.sensor_id, r.owner, r.batch_hash, r.reading_count, r.sensor_type, r.signature,
            r.value, gateway_account=self.core.cfg.gateway_account or self.core.cfg.owner))

    def _node_reading(self, node: str, kind: str, metrics: Dict[str, Any], t: Optional[int],
                      value: Any) -> None:
        sid = self.core.sensor_id(sensor_name(node, kind))
        if sid not in self.core.registry:
            if self.now() - self._hinted.get(sid, 0) > 3600:
                log.info("heard %s from %s (kept on %s). To give it its own sensor: "
                         "hone-meshtastic enroll --node %s --kind %s",
                         kind, node, self.heard_sensor, node, kind)
                self._hinted[sid] = self.now()
            return
        self.core.declare(sid, kind, REGISTER_TYPES[kind], always=False)
        reading = dict(metrics)
        reading["t"] = int(t) if t else int(self.now())
        reading["via"] = self.board_id
        self.core.record(sid, reading, value if isinstance(value, (int, float)) else None)


# ── running against real radios ───────────────────────────────────────────

def add_args(g) -> None:
    import os
    g.add_argument("--mesh-host", default=os.environ.get("HONE_MESH_HOST"),
                   help="comma-separated radios: host:port (WiFi/TCP, e.g. 192.168.1.50:4403), "
                        "serial:/dev/ttyACM0, serial:all (every radio on USB) or "
                        "ble:<address>; default: the first radio on USB")
    g.add_argument("--port", default=os.environ.get("HONE_MESH_PORT", "auto"),
                   help="serial port when not using --mesh-host (default: auto-detect)")
    g.add_argument("--channel", default=os.environ.get("HONE_MESH_CHANNEL", DEFAULT_CHANNEL))
    g.add_argument("--psk", default=os.environ.get("HONE_MESH_PSK", DEFAULT_PSK))
    g.add_argument("--manage-channel", action="store_true",
                   default=os.environ.get("HONE_MESH_MANAGE_CHANNEL") == "1",
                   help="add or fix the hone channel on the board (changes board settings)")


def parse_target(t: str) -> Tuple[str, Optional[str], int]:
    """'host:port' -> ('tcp', host, port); 'serial:auto' / a device path -> ('serial', dev, 0);
    'ble:<address or name>' -> ('ble', addr, 0)."""
    t = t.strip()
    if t.startswith("serial:"):
        return "serial", t[7:] or "auto", 0
    if t.startswith("/dev/") or re.match(r"^COM\d+$", t, re.I):
        return "serial", t, 0
    if t.startswith("ble:"):
        return "ble", t[4:] or None, 0
    host, _, port = t.rpartition(":")
    if host and port.isdigit():
        return "tcp", host, int(port)
    return "tcp", t, 4403


def stable_path(dev: str) -> str:
    """/dev/ttyACM0 -> its /dev/serial/by-id/... name, which survives replugs and reboots."""
    import glob
    import os
    for link in sorted(glob.glob("/dev/serial/by-id/*")):
        try:
            if os.path.realpath(link) == os.path.realpath(dev):
                return link
        except OSError:
            pass
    return dev


def expand_targets(spec: Optional[str], port: str = "auto") -> List[Tuple[str, Optional[str], int]]:
    """Targets from --mesh-host (or USB when unset). 'serial:all' means every radio on USB."""
    if not spec:
        return [("serial", port or "auto", 0)]
    out: List[Tuple[str, Optional[str], int]] = []
    for part in spec.split(","):
        if not part.strip():
            continue
        if part.strip() == "serial:all":
            found = [p for p in detect_ports() if p.score > 0] or detect_ports()
            out.extend(("serial", stable_path(p.device), 0) for p in found)
        else:
            out.append(parse_target(part))
    return out


def open_interface(kind: str, where: Optional[str], port: int):
    if kind == "tcp":
        from meshtastic.tcp_interface import TCPInterface
        return TCPInterface(hostname=where, portNumber=port, timeout=60)
    if kind == "ble":
        # Bluetooth LE (for a radio with no WiFi and no cable, like a ThinkNode M6 on a
        # roof). Pair it once first (bluetoothctl); radios without a screen use PIN 123456.
        from meshtastic.ble_interface import BLEInterface
        return BLEInterface(address=where)
    from meshtastic.serial_interface import SerialInterface
    dev = where
    if not dev or dev == "auto":
        found = detect_ports()
        if not found:
            raise ConnectionError("no Meshtastic radio found on USB")
        dev = found[0].device
    return SerialInterface(devPath=dev, timeout=60)


def board_loop(core: Any, stop: threading.Event, target: Tuple[str, Optional[str], int],
               args: Any) -> None:
    from pubsub import pub

    label = f"{target[1]}:{target[2]}" if target[0] == "tcp" else f"{target[0]} {target[1]}"
    handler: Optional[MeshHandler] = None
    while not stop.is_set():
        try:
            iface = open_interface(*target)
        except Exception as e:  # noqa: BLE001
            log.warning("mesh %s: cannot connect (%s); retrying in 30s", label, e)
            stop.wait(30)
            continue
        lost = threading.Event()
        try:
            my = iface.myInfo.my_node_num if iface.myInfo else None
            board = "!%08x" % my if my is not None else None
            if board is None:
                raise ConnectionError("board did not report its node number")
            idx = None
            try:
                idx, what = ensure_channel(iface.localNode, args.channel, args.psk,
                                           dry_run=not args.manage_channel)
                log.info("mesh %s: board %s, channel '%s' slot %d (%s)", label, board,
                         args.channel, idx, what)
                if what.startswith("would add") or what.startswith("key differs"):
                    idx = None  # not usable yet; accept signed packets on any channel
            except Exception as e:  # noqa: BLE001
                log.warning("mesh %s: channel check failed: %s", label, e)
            if handler is None or handler.board_id != board:
                handler = MeshHandler(core, board, idx,
                                      contents=getattr(args, "mesh_contents", True))
            handler.channel_index = idx

            def on_receive(packet, interface, _h=handler, _i=iface):
                if interface is _i:
                    try:
                        _h.on_packet(packet)
                    except Exception:  # noqa: BLE001
                        log.exception("mesh %s: packet handling failed", label)

            def on_lost(interface, _i=iface):
                if interface is _i:
                    lost.set()

            pub.subscribe(on_receive, "meshtastic.receive")
            pub.subscribe(on_lost, "meshtastic.connection.lost")
            handler.snapshot(iface.nodes)
            next_snap = time.time() + args.interval
            while not stop.is_set() and not lost.is_set():
                stop.wait(1)
                if time.time() >= next_snap:
                    handler.snapshot(iface.nodes)
                    next_snap = time.time() + args.interval
            pub.unsubscribe(on_receive, "meshtastic.receive")
            pub.unsubscribe(on_lost, "meshtastic.connection.lost")
        except Exception as e:  # noqa: BLE001
            log.warning("mesh %s: %s", label, e)
        finally:
            try:
                iface.close()
            except Exception:  # noqa: BLE001
                pass
        if not stop.is_set():
            log.warning("mesh %s: disconnected; reconnecting in 10s", label)
            stop.wait(10)


def run(core: Any, stop: threading.Event, args: Any) -> None:
    targets = expand_targets(args.mesh_host, args.port)
    if not targets:
        log.warning("mesh: no radio found for %s; waiting for one on USB", args.mesh_host)
        targets = [("serial", "auto", 0)]
    threads = [threading.Thread(target=board_loop, args=(core, stop, t, args),
                                name=f"mesh-{i}", daemon=True) for i, t in enumerate(targets)]
    for t in threads:
        t.start()
    for t in threads:
        t.join()
