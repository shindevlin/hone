"""The owner's list of sources: what was found, what is on, what is off.

Kept in <data_dir>/sources.json, readable by people. Nothing is recorded from a
source until the owner turns it on, and turning it off stops it within seconds
(the running recorder watches this file). Each source records to its own sensor,
enrolled to the owner like any other.

States: found (seen by a scan, not recording), on (recording), off (the owner said
no or turned it off; a scan never turns it back on).
"""

from __future__ import annotations

import json
import os
import time
from dataclasses import asdict, dataclass, field
from pathlib import Path
from typing import Any, Dict, Iterator, List, Optional

from .base import Found, sensor_name

STATES = ("found", "on", "off")


@dataclass
class Source:
    id: str                    # "<adapter>@<endpoint>"
    adapter: str
    endpoint: str
    title: str
    state: str = "found"
    contents: bool = False     # message contents allowed (chat programs only)
    sensor: str = ""           # sensor name (no owner), empty when the adapter names its own
    found_at: int = 0
    changed_at: int = 0
    detail: Dict[str, Any] = field(default_factory=dict)

    @property
    def on(self) -> bool:
        return self.state == "on"


def source_id(adapter: str, endpoint: str) -> str:
    return f"{adapter}@{endpoint}"


class SourceList:
    def __init__(self, data_dir: Path):
        self.path = Path(data_dir) / "sources.json"
        self.status_path = Path(data_dir) / "sources-status.json"
        self.sources: Dict[str, Source] = {}
        self.load()

    # ── file ────────────────────────────────────────────────────────────
    def load(self) -> None:
        self.sources = {}
        if not self.path.exists():
            return
        raw = json.loads(self.path.read_text() or "{}")
        for sid, rec in (raw.get("sources") or {}).items():
            known = {k: rec[k] for k in Source.__dataclass_fields__ if k in rec}
            self.sources[sid] = Source(**known)

    def save(self) -> None:
        self.path.parent.mkdir(parents=True, exist_ok=True)
        body = {"v": 1, "note": "Hone sources. Only 'on' sources are recorded. "
                                "Change with: hone-meshtastic hooks on|off <id>",
                "sources": {k: asdict(v) for k, v in sorted(self.sources.items())}}
        tmp = self.path.with_suffix(".tmp")
        tmp.write_text(json.dumps(body, indent=2, sort_keys=True))
        os.replace(tmp, self.path)

    def mtime(self) -> float:
        try:
            return self.path.stat().st_mtime
        except OSError:
            return 0.0

    # ── changes ─────────────────────────────────────────────────────────
    def add_found(self, f: Found, self_named: bool = False) -> Optional[Source]:
        """Add a newly found source. Returns it, or None if it was already listed
        (an 'off' source stays off; the owner's no is kept)."""
        sid = source_id(f.adapter, f.endpoint)
        if sid in self.sources:
            return None
        now = int(time.time())
        s = Source(id=sid, adapter=f.adapter, endpoint=f.endpoint, title=f.title,
                   sensor="" if self_named else sensor_name(f.adapter, f.endpoint),
                   found_at=now, changed_at=now, detail=dict(f.detail))
        self.sources[sid] = s
        return s

    def resolve(self, key: str) -> List[Source]:
        """Sources matching an id, a sensor name, an adapter name, or 'all'."""
        if key == "all":
            return list(self.sources.values())
        if key in self.sources:
            return [self.sources[key]]
        hits = [s for s in self.sources.values() if key in (s.sensor, s.adapter)]
        if not hits:
            hits = [s for s in self.sources.values() if s.id.startswith(key)]
        return hits

    def set_state(self, key: str, state: str, contents: Optional[bool] = None) -> List[Source]:
        if state not in STATES:
            raise ValueError(f"state must be one of {STATES}")
        hits = self.resolve(key)
        for s in hits:
            s.state = state
            if contents is not None:
                s.contents = bool(contents)
            if state == "off":
                s.contents = False
            s.changed_at = int(time.time())
        if hits:
            self.save()
        return hits

    def on(self) -> List[Source]:
        return [s for s in self.sources.values() if s.on]

    def __iter__(self) -> Iterator[Source]:
        return iter(sorted(self.sources.values(), key=lambda s: s.id))

    def __len__(self) -> int:
        return len(self.sources)

    # ── what the recorder last saw (written by the runner) ──────────────
    def read_status(self) -> Dict[str, Any]:
        try:
            return json.loads(self.status_path.read_text())
        except (OSError, ValueError):
            return {}

    def write_status(self, status: Dict[str, Any]) -> None:
        tmp = self.status_path.with_suffix(".tmp")
        tmp.write_text(json.dumps(status, indent=2, sort_keys=True))
        os.replace(tmp, self.status_path)
