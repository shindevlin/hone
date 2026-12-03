"""Reticulum adapter: what a local rnsd sees, recorded on the HONE chain.

It joins the machine's running rnsd as an ordinary local client (the same way
Sideband, NomadNet or rnstatus do) and never starts interfaces of its own: if no
rnsd is running it waits. It never sends, never announces, never opens links.

Recorded on the source's sensor <owner>/hook-reticulum-<6 hex>:

* every announce heard: destination hash, hops, and the size of its app data.
  App data (often a display name) is kept only if the owner turned contents on.
* every --rns-stats seconds (default 300): each interface's status and counters
  (rx/tx bytes, bitrate, clients, and for LoRa radios RSSI, SNR, airtime and channel
  load), plus the path table (each known destination's hops, next hop, interface).
  A quiet network is recorded too: zero announces is a reading.

Message contents (LXMF and the like) are never read: this adapter only sees what
Transport sees, and it never decrypts anything.
"""

from __future__ import annotations

import logging
import os
import queue
import threading
import time
from pathlib import Path
from typing import Any, Dict, List, Optional

from .base import Adapter, Found, tcp_banner

log = logging.getLogger("hone-meshtastic.hooks.rns")

RNS_TCP_PORT = 37428


def _unix_instances(proc_net_unix: str = "/proc/net/unix") -> List[str]:
    """Names of shared instances listening on abstract unix sockets (@rns/<name>)."""
    names = []
    try:
        for line in Path(proc_net_unix).read_text().splitlines()[1:]:
            path = line.split()[-1] if len(line.split()) >= 8 else ""
            if path.startswith("@rns/") and not path.endswith("/rpc"):
                names.append(path[5:])
    except OSError:
        pass
    return sorted(set(names))


def _rnsd_running(proc: str = "/proc") -> bool:
    try:
        for pid in os.listdir(proc):
            if pid.isdigit():
                try:
                    cmd = Path(proc, pid, "cmdline").read_bytes()
                except OSError:
                    continue
                if b"rnsd" in cmd:
                    return True
    except OSError:
        pass
    return False


def interface_record(ifs: Dict[str, Any]) -> Dict[str, Any]:
    """Keep plain values; hashes become hex."""
    out = {}
    for k, v in (ifs or {}).items():
        if isinstance(v, (bytes, bytearray)):
            out[k] = bytes(v).hex()
        elif v is None or isinstance(v, (str, int, float, bool)):
            out[k] = v
    return out


def path_record(p: Dict[str, Any]) -> Dict[str, Any]:
    def hx(v):
        return bytes(v).hex() if isinstance(v, (bytes, bytearray)) else v
    return {"dest": hx(p.get("hash")), "hops": p.get("hops"), "via": hx(p.get("via")),
            "interface": p.get("interface"), "expires": p.get("expires"),
            "state": p.get("state")}


class _AnnounceTap:
    """Registered with RNS Transport; hands every announce to a queue."""
    aspect_filter = None
    receive_path_responses = False

    def __init__(self, q: "queue.Queue"):
        self.q = q

    def received_announce(self, destination_hash, announced_identity, app_data,
                          announce_packet_hash=None):
        try:
            self.q.put_nowait((time.time(), destination_hash, app_data, announce_packet_hash))
        except queue.Full:
            pass


def announce_reading(t: float, dest: bytes, app_data: Optional[bytes], hops: Any,
                     contents: bool, packet_hash: Optional[bytes] = None) -> Dict[str, Any]:
    r: Dict[str, Any] = {"k": "announce", "t": int(t), "dest": bytes(dest).hex(),
                         "hops": hops, "app_data_len": len(app_data or b"")}
    if packet_hash:
        r["packet"] = bytes(packet_hash).hex()  # the same announce can arrive twice
    if contents and app_data:
        r["app_data"] = bytes(app_data)
    return r


class Reticulum(Adapter):
    name = "reticulum"
    title = "Reticulum network (local rnsd)"
    register_type = "mesh_network"
    kind = "reticulum"
    contents = True          # announce app data (display names) only when allowed
    needs = ("RNS",)

    _lock = threading.Lock()
    _rns = None              # one RNS client per process

    def probe(self, hosts: List[str]) -> List[Found]:
        out = []
        for name in _unix_instances():
            out.append(Found(self.name, f"rns:{name}",
                             f"Reticulum (rnsd, shared instance '{name}')"))
        if not out and tcp_banner("127.0.0.1", RNS_TCP_PORT, timeout=0.4, want=0) is not None:
            out.append(Found(self.name, f"rns:tcp:{RNS_TCP_PORT}",
                             "Reticulum (rnsd, shared instance on TCP)"))
        if not out and _rnsd_running():
            out.append(Found(self.name, "rns:default", "Reticulum (rnsd is running)"))
        return out

    def _connect(self, ctx: Any):
        import RNS
        with Reticulum._lock:
            if Reticulum._rns is not None:
                return Reticulum._rns
            cfg = getattr(ctx, "rns_config", None) or os.environ.get("HONE_RNS_CONFIG") or None
            # RNS installs SIGINT/SIGTERM handlers that end the process, and that only works
            # on the main thread. The recorder owns its signals, so RNS gets a no-op here.
            import sys
            import types
            mod = sys.modules.get("RNS.Reticulum")
            real = getattr(mod, "signal", None)
            if real is not None:
                mod.signal = types.SimpleNamespace(signal=lambda *a, **k: None,
                                                   SIGINT=real.SIGINT, SIGTERM=real.SIGTERM)
            try:
                r = RNS.Reticulum(configdir=cfg, loglevel=RNS.LOG_WARNING,
                                  require_shared_instance=True)
            finally:
                if real is not None:
                    mod.signal = real
            if not getattr(r, "is_connected_to_shared_instance", False):
                raise ConnectionError("not attached to rnsd's shared instance")
            Reticulum._rns = r
            return r

    def run(self, core: Any, stop: threading.Event, source: Any, ctx: Any) -> None:
        sid = core.sensor_id(source.sensor)
        core.declare(sid, self.kind, self.register_type, always=True)
        every = float(getattr(ctx, "rns_stats", None) or 300.0)
        backoff = 10.0
        while not stop.is_set():
            if not (self.probe([]) or _rnsd_running()):
                core.record(sid, {"k": "down", "error": "rnsd is not running"})
                stop.wait(min(backoff, every))
                backoff = min(backoff * 2, 300.0)
                continue
            try:
                r = self._connect(ctx)
            except Exception as e:  # noqa: BLE001 - SystemError when no shared instance
                core.record(sid, {"k": "down", "error": str(e)[:200]})
                stop.wait(backoff)
                backoff = min(backoff * 2, 300.0)
                continue
            backoff = 10.0
            self._follow(core, stop, sid, source, r, every)

    def _follow(self, core: Any, stop: threading.Event, sid: str, source: Any, r: Any,
                every: float) -> None:
        import RNS
        q: "queue.Queue" = queue.Queue(maxsize=10000)
        tap = _AnnounceTap(q)
        RNS.Transport.register_announce_handler(tap)
        try:
            next_stats = 0.0
            while not stop.is_set():
                try:
                    t, dest, app_data, pkt = q.get(timeout=1.0)
                    try:
                        hops = RNS.Transport.hops_to(dest)
                    except Exception:  # noqa: BLE001
                        hops = None
                    core.record(sid, announce_reading(t, dest, app_data, hops,
                                                      bool(source.contents), pkt))
                except queue.Empty:
                    pass
                if time.time() >= next_stats:
                    try:
                        self.record_stats(core, sid, r)
                    except Exception as e:  # noqa: BLE001 - rnsd restarting, RPC refused
                        core.record(sid, {"k": "down", "error": str(e)[:200]})
                    next_stats = time.time() + every
        finally:
            try:
                RNS.Transport.deregister_announce_handler(tap)
            except Exception:  # noqa: BLE001
                pass

    @staticmethod
    def record_stats(core: Any, sid: str, r: Any) -> None:
        stats = r.get_interface_stats() or {}
        ifaces = [interface_record(i) for i in (stats.get("interfaces") or [])]
        paths = [path_record(p) for p in (r.get_path_table() or [])]
        core.record(sid, {"k": "stats", "interfaces": ifaces,
                          "rxb": stats.get("rxb"), "txb": stats.get("txb"),
                          "paths": paths, "n_paths": len(paths)},
                    value=float(len(paths)))
