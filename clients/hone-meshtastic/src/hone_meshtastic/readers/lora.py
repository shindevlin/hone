"""LoRa reader: records every packet the LoRaWAN concentrator logs.

nebra's SX1301 forwarder (hone-lora.service) feeds hone-lora-rxlog.service, which
writes one JSON line per received packet (freq, datr, rssi, lsnr, stat, size, t; no
payloads) to a file. This reader follows that file and records every line whole,
CRC failures included. Where it got to is kept in the data dir, so a restart picks up
the lines written while it was down instead of skipping them.
"""

from __future__ import annotations

import json
import logging
import os
import threading
from pathlib import Path
from typing import Any, Dict, Optional

log = logging.getLogger("hone-meshtastic.lora")

REGISTER_TYPE = "lora"
KIND = "lora"


def add_args(group) -> None:
    group.add_argument("--lora-log", default="/home/pi/lora-live/rxpk.jsonl",
                       help="JSON-lines packet log to follow")
    group.add_argument("--lora-sensor", default="nebra-lora",
                       help="sensor name (id becomes <owner>/<name>)")


def to_reading(line: str) -> Optional[Dict[str, Any]]:
    try:
        pkt = json.loads(line)
    except ValueError:
        return None
    if not isinstance(pkt, dict):
        return None
    r = {"k": "rxpk", **pkt}
    if isinstance(pkt.get("t"), (int, float)):
        r["t"] = int(pkt["t"])
    return r


def value_of(r: Dict[str, Any]) -> Optional[float]:
    v = r.get("rssi")
    return float(v) if isinstance(v, (int, float)) and not isinstance(v, bool) else None


def _load_pos(p: Path) -> Dict[str, int]:
    try:
        return json.loads(p.read_text())
    except (OSError, ValueError):
        return {}


def follow_once(path: Path, pos: Dict[str, int]) -> list:
    """Read the lines added since pos; returns them and updates pos (inode, offset).
    A new file (rotated) or a shorter one (truncated) is read from the start."""
    st = path.stat()
    off = pos.get("off", 0) if pos.get("ino") == st.st_ino and st.st_size >= pos.get("off", 0) else 0
    lines = []
    with path.open("rb") as f:
        f.seek(off)
        data = f.read()
    end = data.rfind(b"\n") + 1  # leave a half-written last line for next time
    for raw in data[:end].splitlines():
        if raw.strip():
            lines.append(raw.decode("utf-8", "replace"))
    pos["ino"], pos["off"] = st.st_ino, off + end
    return lines


def run(core: Any, stop: threading.Event, args: Any) -> None:
    name = args.lora_sensor
    sid = name if "/" in name else core.sensor_id(name)
    core.declare(sid, KIND, REGISTER_TYPE, always=True)
    path = Path(args.lora_log)
    pos_file = Path(core.cfg.data_dir) / f"lora-{name.replace('/', '_')}.pos"
    pos = _load_pos(pos_file)
    if not pos and path.exists():  # first run: start from now, not from old history
        pos = {"ino": path.stat().st_ino, "off": path.stat().st_size}
    missing = False
    while not stop.is_set():
        try:
            for line in follow_once(path, pos):
                r = to_reading(line)
                if r is not None:
                    core.record(sid, r, value=value_of(r))
            tmp = pos_file.with_suffix(".tmp")
            tmp.write_text(json.dumps(pos))
            os.replace(tmp, pos_file)
            missing = False
        except FileNotFoundError:
            if not missing:
                log.warning("lora: %s not found; waiting for it", path)
                core.record(sid, {"k": "down", "error": f"{path} not found"}, value=None)
                missing = True
        stop.wait(2.0)
