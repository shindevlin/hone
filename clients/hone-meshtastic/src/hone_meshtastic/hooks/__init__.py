"""Hone hooks: record what local programs see, one adapter per program.

Built-in adapters live in builtin.py and reticulum.py. Anyone can add one in their
own package and register it under the ``hone.adapters`` entry point group:

    [project.entry-points."hone.adapters"]
    weewx = "hone_weewx:WeeWX"

The class subclasses hooks.base.Adapter. See ADAPTERS.md.
"""

from __future__ import annotations

import logging
from typing import Dict, List, Optional

from .base import NAME_RE, TYPE_RE, Adapter, Found
from .sources import Source, SourceList

log = logging.getLogger("hone-meshtastic.hooks")

ENTRY_POINT_GROUP = "hone.adapters"


def _builtins() -> List[Adapter]:
    from .builtin import Adsb, Gpsd, HomeAssistant, Meshtastic, RtlTcp
    from .reticulum import Reticulum
    return [Meshtastic(), Gpsd(), RtlTcp(), Reticulum(), Adsb(), HomeAssistant()]


def _community() -> List[Adapter]:
    out: List[Adapter] = []
    try:
        from importlib.metadata import entry_points
        eps = entry_points()
        group = eps.select(group=ENTRY_POINT_GROUP) if hasattr(eps, "select") \
            else eps.get(ENTRY_POINT_GROUP, [])
    except Exception as e:  # noqa: BLE001
        log.debug("entry points: %s", e)
        return out
    for ep in group:
        try:
            cls = ep.load()
            a = cls() if isinstance(cls, type) else cls
            check(a)
            out.append(a)
        except Exception as e:  # noqa: BLE001 - one bad plugin must not stop the rest
            log.warning("adapter %s not loaded: %s", ep.name, e)
    return out


def check(a: Adapter) -> None:
    if not isinstance(a, Adapter):
        raise TypeError("an adapter must subclass hone_meshtastic.hooks.base.Adapter")
    if not NAME_RE.match(a.name or ""):
        raise ValueError(f"adapter name {a.name!r}: 2-24 lowercase letters and digits")
    if not TYPE_RE.match(a.register_type or ""):
        raise ValueError(f"adapter {a.name}: register_type {a.register_type!r} is not valid")


def adapters() -> Dict[str, Adapter]:
    """Every adapter, built-in first; a community adapter cannot replace a built-in."""
    found: Dict[str, Adapter] = {}
    for a in _builtins() + _community():
        if a.name in found:
            log.warning("adapter name %s is taken; skipping the second one", a.name)
            continue
        found[a.name] = a
    return found


def scan(sources: SourceList, hosts: Optional[List[str]] = None,
         only: Optional[List[str]] = None) -> List[Source]:
    """Probe for every adapter's program; add what is new to the list as 'found'.

    Endpoints already listed are not probed again (a Meshtastic radio serves one
    client at a time, so poking one the recorder holds would disturb it).
    Returns the newly found sources. Nothing is turned on here.
    """
    hosts = hosts or ["127.0.0.1"]
    new: List[Source] = []
    for name, a in adapters().items():
        if only and name not in only:
            continue
        busy = {s.endpoint for s in sources if s.adapter == name}
        probe_hosts = [h for h in hosts
                       if not any(ep.startswith(h + ":") or ("//" + h) in ep for ep in busy)]
        try:
            hits = a.probe(probe_hosts)
        except Exception as e:  # noqa: BLE001
            log.warning("probe %s failed: %s", name, e)
            continue
        for f in hits:
            s = sources.add_found(f, self_named=a.self_named)
            if s is not None:
                new.append(s)
    if new:
        sources.save()
    return new
