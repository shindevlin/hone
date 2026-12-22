"""Talk to a hone-node's HTTP API, and keep commits safe while it is unreachable."""

from __future__ import annotations

import json
import logging
import os
import threading
import time
import urllib.error
import urllib.request
from pathlib import Path
from typing import Any, Dict, List, Optional, Tuple

log = logging.getLogger("hone-meshtastic")

# Node answers that mean "try again later", not "this commit is bad".
# The zero-peer rejection is the node's hardline against local forks: we wait for
# peers and resubmit; we never treat a commit as confirmed before the node accepts it.
TRANSIENT_HINTS = ("not connected to network", "retry", "state healer", "rebasing",
                   "timeout", "temporarily", "busy")


class NodeClient:
    def __init__(self, base_url: str, timeout: float = 15.0):
        self.base_url = base_url.rstrip("/")
        self.timeout = timeout

    def _request(self, method: str, path: str, body: Optional[dict] = None) -> Tuple[int, Any]:
        data = None if body is None else json.dumps(body).encode()
        req = urllib.request.Request(self.base_url + path, data=data, method=method,
                                     headers={"Content-Type": "application/json",
                                              "Accept": "application/json"})
        try:
            with urllib.request.urlopen(req, timeout=self.timeout) as resp:
                status, raw = resp.status, resp.read()
        except urllib.error.HTTPError as e:
            status, raw = e.code, e.read()
        try:
            return status, json.loads(raw.decode() or "null")
        except ValueError:
            return status, raw.decode(errors="replace")

    def get(self, path: str) -> Tuple[int, Any]:
        return self._request("GET", path)

    def post(self, path: str, body: dict) -> Tuple[int, Any]:
        return self._request("POST", path, body)

    def account(self) -> Optional[str]:
        status, body = self.get("/api/node/info")
        if status == 200 and isinstance(body, dict) and body.get("account"):
            return str(body["account"])
        return None

    def chain_id(self) -> Optional[str]:
        status, body = self.get("/api/node/info")
        if status == 200 and isinstance(body, dict) and body.get("chain_id"):
            return str(body["chain_id"])
        return None


def classify(status: int, body: Any) -> str:
    """'accepted', 'retry' or 'rejected'."""
    if isinstance(body, dict) and body.get("accepted") is True and 200 <= status < 300:
        return "accepted"
    if status == 0 or status >= 500 or status == 429:
        return "retry"
    text = json.dumps(body).lower() if not isinstance(body, str) else body.lower()
    if any(h in text for h in TRANSIENT_HINTS):
        return "retry"
    return "rejected"


class Spool:
    """Commits waiting for the node, kept in a JSON-lines file so a restart loses nothing."""

    def __init__(self, data_dir: Path):
        self.dir = Path(data_dir)
        self.dir.mkdir(parents=True, exist_ok=True)
        self.path = self.dir / "pending.jsonl"
        self.rejected_path = self.dir / "rejected.jsonl"
        self.accepted_path = self.dir / "accepted.jsonl"
        self.held_path = self.dir / "held.jsonl"
        self._lock = threading.Lock()
        self._items: List[Dict[str, Any]] = []
        if self.path.exists():
            for line in self.path.read_text().splitlines():
                if line.strip():
                    try:
                        self._items.append(json.loads(line))
                    except ValueError:
                        log.warning("skipping a damaged line in %s", self.path)

    def __len__(self) -> int:
        return len(self._items)

    def _save(self) -> None:
        tmp = self.path.with_suffix(".tmp")
        tmp.write_text("".join(json.dumps(i) + "\n" for i in self._items))
        os.replace(tmp, self.path)

    def add(self, path: str, body: Dict[str, Any]) -> None:
        with self._lock:
            self._items.append({"path": path, "body": body, "queued": int(time.time()),
                                "tries": 0})
            self._save()

    def hold(self, path: str, body: Dict[str, Any]) -> None:
        """Park a commit for a sensor that is not enrolled yet (see release)."""
        with self._lock:
            self._append(self.held_path, {"path": path, "body": body,
                                          "queued": int(time.time()), "tries": 0})

    def held(self) -> List[Dict[str, Any]]:
        if not self.held_path.exists():
            return []
        return [json.loads(l) for l in self.held_path.read_text().splitlines() if l.strip()]

    def release(self, sensor_id: str) -> int:
        """Move a newly enrolled sensor's held commits into the send queue."""
        with self._lock:
            keep, moved = [], 0
            for item in self.held():
                if item["body"].get("sensor_id") == sensor_id:
                    self._items.append(item)
                    moved += 1
                else:
                    keep.append(item)
            if moved:
                self._save()
                tmp = self.held_path.with_suffix(".tmp")
                tmp.write_text("".join(json.dumps(i) + "\n" for i in keep))
                os.replace(tmp, self.held_path)
            return moved

    @staticmethod
    def _append(p: Path, rec: Dict[str, Any]) -> None:
        with p.open("a") as f:
            f.write(json.dumps(rec) + "\n")

    def flush(self, client: NodeClient, max_items: int = 500) -> Dict[str, int]:
        counts = {"accepted": 0, "retry": 0, "rejected": 0}
        with self._lock:
            keep: List[Dict[str, Any]] = []
            for i, item in enumerate(self._items):
                if i >= max_items:
                    keep.append(item)
                    continue
                try:
                    status, resp = client.post(item["path"], item["body"])
                except (urllib.error.URLError, OSError, TimeoutError) as e:
                    status, resp = 0, str(e)
                verdict = classify(status, resp)
                counts[verdict] += 1
                item["tries"] += 1
                sid = item["body"].get("sensor_id")
                if verdict == "accepted":
                    log.info("node accepted %s for %s (pending until sealed in an epoch)",
                             item["path"], sid)
                    self._append(self.accepted_path, {"at": int(time.time()), "item": item,
                                                      "response": resp})
                elif verdict == "retry":
                    keep.append(item)
                    if status == 429:  # node says slow down: keep the rest for the next flush
                        keep.extend(self._items[i + 1:])
                        break
                else:
                    log.warning("node rejected %s for %s: %s", item["path"], sid,
                                resp if isinstance(resp, str) else resp.get("error", resp))
                    self._append(self.rejected_path, {"at": int(time.time()), "item": item,
                                                      "status": status, "response": resp})
            self._items = keep
            self._save()
        return counts
