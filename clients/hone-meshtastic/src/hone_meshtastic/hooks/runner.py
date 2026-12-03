"""Runs every source the owner turned on, and follows the list as it changes.

The list (sources.json) is checked every few seconds: a source turned off stops
within seconds and records nothing more; a source turned on starts. What each
source last did goes to sources-status.json, which `hooks list` shows.
"""

from __future__ import annotations

import logging
import threading
import time
from typing import Any, Dict, Optional

from . import adapters as all_adapters
from .sources import Source, SourceList

log = logging.getLogger("hone-meshtastic.hooks")


class _Counted:
    """The core as one source sees it: counts readings and stops recording once off."""

    def __init__(self, core: Any, stat: Dict[str, Any], stop: threading.Event):
        self._core, self._stat, self._stop = core, stat, stop

    def record(self, sensor_id: str, reading: Dict[str, Any], value: Optional[float] = None):
        if self._stop.is_set():
            return  # turned off: nothing more, even from a reading already in flight
        self._core.record(sensor_id, reading, value)
        self._stat["readings"] = self._stat.get("readings", 0) + 1
        self._stat["last_reading"] = int(time.time())
        sids = self._stat.setdefault("sensors", [])
        if sensor_id not in sids:
            sids.append(sensor_id)

    def __getattr__(self, name: str):
        return getattr(self._core, name)


class Runner:
    def __init__(self, core: Any, sources: SourceList, ctx: Any, poll: float = 3.0,
                 adapters: Optional[Dict[str, Any]] = None):
        self.core, self.sources, self.ctx, self.poll = core, sources, ctx, poll
        self.adapters = adapters if adapters is not None else all_adapters()
        self.running: Dict[str, Dict[str, Any]] = {}   # id -> {stop, thread}
        self.status: Dict[str, Dict[str, Any]] = {}
        self._mtime = -1.0

    def _start(self, s: Source) -> None:
        a = self.adapters.get(s.adapter)
        st = self.status.setdefault(s.id, {})
        if a is None:
            st.update(state="error", error=f"no adapter named {s.adapter} is installed")
            return
        missing = a.missing()
        if missing:
            st.update(state="error", error="needs python modules: " + ", ".join(missing))
            return
        stop = threading.Event()
        counted = _Counted(self.core, st, stop)

        def body():
            try:
                a.run(counted, stop, s, self.ctx)
            except Exception as e:  # noqa: BLE001
                log.exception("source %s stopped", s.id)
                st.update(state="error", error=str(e)[:200])

        t = threading.Thread(target=body, name=f"hook:{s.id}", daemon=True)
        st.update(state="running", started=int(time.time()), error=None)
        self.running[s.id] = {"stop": stop, "thread": t, "contents": s.contents}
        t.start()
        log.info("recording %s (%s)%s", s.id, s.title,
                 " with message contents" if s.contents else "")

    def _stop(self, sid: str, why: str) -> None:
        r = self.running.pop(sid, None)
        if r:
            r["stop"].set()
            self.status.setdefault(sid, {}).update(state=why, stopped=int(time.time()))
            log.info("stopped %s (%s)", sid, why)

    def sync(self) -> None:
        """Bring the running set in line with the list."""
        m = self.sources.mtime()
        if m == self._mtime:
            return
        self._mtime = m
        self.sources.load()
        want = {s.id: s for s in self.sources.on()}
        for sid in list(self.running):
            s = want.get(sid)
            if s is None:
                self._stop(sid, "off")
            elif s.contents != self.running[sid]["contents"]:
                self._stop(sid, "restarting")  # contents choice changed: restart with it
        for sid, s in want.items():
            if sid not in self.running:
                self._start(s)

    def write_status(self) -> None:
        try:
            self.sources.write_status({"at": int(time.time()), "sources": self.status})
        except OSError as e:
            log.debug("status not written: %s", e)

    def run(self, stop: threading.Event) -> None:
        next_status = 0.0
        while not stop.is_set():
            self.sync()
            if time.time() >= next_status:
                self.write_status()
                next_status = time.time() + 30
            stop.wait(self.poll)
        for sid in list(self.running):
            self._stop(sid, "stopped")
        self.write_status()
