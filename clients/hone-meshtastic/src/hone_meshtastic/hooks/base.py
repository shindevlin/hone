"""What an adapter is, and the small helpers adapters share.

An adapter connects Hone to one kind of local program (gpsd, Meshtastic, rnsd ...).
It does three things, and nothing else:

* ``probe(hosts)`` looks for the program, read-only and quickly, and returns what it
  found as ``Found`` items. It never changes the program and never records anything.
* ``run(core, stop, source, ctx)`` records from one source the owner turned on. It
  calls ``core.record(sensor_id, reading, value)`` for everything it sees (quiet
  periods too), and returns soon after ``stop`` is set. It reconnects by itself.
* ``contents`` says whether the program carries people's messages. Adapters that do
  record counts and metadata only, unless the owner turned contents on for that
  source (``source.contents``).

Every reading goes through the same core: batched per sensor, hashed, signed by this
host's bridge key, and committed with SENSOR_DATA_COMMIT. So an adapter never signs,
never talks to the chain, and never sees a key.

Community adapters are plain Python classes registered under the ``hone.adapters``
entry point group (see hooks/__init__.py and ADAPTERS.md).
"""

from __future__ import annotations

import hashlib
import re
import socket
import threading
from dataclasses import dataclass, field
from typing import Any, Dict, Iterable, List, Optional

NAME_RE = re.compile(r"^[a-z][a-z0-9]{1,23}$")
TYPE_RE = re.compile(r"^[a-z][a-z_]{1,23}$")


@dataclass
class Found:
    """One thing a probe found: an adapter name plus where it answers."""
    adapter: str
    endpoint: str              # "host:port", "serial:/dev/...", "file:/run/...", "rns:default"
    title: str                 # what a person sees, like "gpsd 3.25 on this Pi"
    detail: Dict[str, Any] = field(default_factory=dict)


class Adapter:
    """Base class. Subclasses set the class attributes and implement probe and run."""

    name: str = ""             # short, lowercase: part of the sensor id (hook-<name>-<6 hex>)
    title: str = ""            # one line for people
    register_type: str = ""    # SENSOR_REGISTER sensor_type
    kind: str = ""             # batch "kind"
    contents: bool = False     # True when the program carries people's messages
    self_named: bool = False   # True when run() picks its own sensor ids (Meshtastic boards)
    needs: Iterable[str] = ()  # python modules the adapter imports (for `hooks list`)

    def probe(self, hosts: List[str]) -> List[Found]:
        return []

    def run(self, core: Any, stop: threading.Event, source: Any, ctx: Any) -> None:
        raise NotImplementedError

    def missing(self) -> List[str]:
        """Python modules this adapter needs that are not installed."""
        import importlib.util
        return [m for m in self.needs if importlib.util.find_spec(m) is None]


def sensor_name(adapter: str, endpoint: str) -> str:
    """Stable sensor name for a source: hook-<adapter>-<first 6 hex of sha256(endpoint)>."""
    return f"hook-{adapter}-{hashlib.sha256(endpoint.encode()).hexdigest()[:6]}"


def split_hostport(endpoint: str, default_port: int) -> tuple:
    host, _, port = endpoint.rpartition(":")
    if host and port.isdigit():
        return host, int(port)
    return endpoint, default_port


def tcp_banner(host: str, port: int, send: Optional[bytes] = None, timeout: float = 0.6,
               want: int = 512) -> Optional[bytes]:
    """Connect, optionally send, read what comes back. None when nothing listens."""
    try:
        with socket.create_connection((host, port), timeout=timeout) as s:
            s.settimeout(timeout)
            if send:
                s.sendall(send)
            try:
                return s.recv(want)
            except socket.timeout:
                return b""
    except OSError:
        return None


def http_get(url: str, timeout: float = 1.0, headers: Optional[Dict[str, str]] = None):
    """(status, body bytes) or (None, None) when nothing answers. Local use only."""
    import urllib.error
    import urllib.request
    req = urllib.request.Request(url, headers=headers or {})
    opener = urllib.request.build_opener(urllib.request.ProxyHandler({}))
    try:
        with opener.open(req, timeout=timeout) as r:
            return r.status, r.read()
    except urllib.error.HTTPError as e:
        return e.code, e.read() if hasattr(e, "read") else b""
    except (OSError, ValueError):
        return None, None
