"""`hone-meshtastic hooks ...`: find local programs, choose what Hone records.

    hooks scan [--ask] [--host H]   look for programs; --ask asks yes/no for each
    hooks list [--json]             everything found, what is on, what it last recorded
    hooks on <id> [--contents]      record this source (contents: chat words too)
    hooks off <id|all>              stop recording it, at once
    hooks add <adapter> <endpoint>  add one by hand (a radio on WiFi, say)
    hooks adapters                  the adapters installed here
"""

from __future__ import annotations

import json
import sys
import time
from pathlib import Path
from typing import Any, Callable, List, Optional

from . import adapters, scan
from .base import Found
from .sources import Source, SourceList

CONTENTS_WARNING = ("This program carries messages people write. By default Hone records "
                    "only counts, sizes and signal data from it, never the words.")


def add_parser(sub) -> None:
    h = sub.add_parser("hooks", help="find local programs (gpsd, Meshtastic, rnsd, ...) and "
                                     "choose which ones Hone records")
    hs = h.add_subparsers(dest="hooks_cmd", required=True)
    s = hs.add_parser("scan", help="look for programs on this machine (nothing is recorded "
                                   "until you turn a source on)")
    s.add_argument("--host", action="append", default=None,
                   help="also look on this host (default only this machine); repeatable")
    s.add_argument("--only", help="comma-separated adapter names")
    s.add_argument("--ask", action="store_true", help="ask yes or no for each source found")
    lst = hs.add_parser("list", help="what was found, what is on, what it last recorded")
    lst.add_argument("--json", action="store_true")
    lst.add_argument("--adapters-on", action="store_true",
                     help="only print the adapter names of sources that are on")
    on = hs.add_parser("on", help="record a source (id, sensor name, adapter, or all)")
    on.add_argument("source")
    on.add_argument("--contents", action="store_true",
                    help="chat programs only: record message words too (off by default)")
    off = hs.add_parser("off", help="stop recording a source at once (id, adapter, or all)")
    off.add_argument("source")
    add = hs.add_parser("add", help="add a source by hand, like: add meshtastic 192.168.1.50:4403")
    add.add_argument("adapter")
    add.add_argument("endpoint")
    add.add_argument("--on", action="store_true", help="and turn it on")
    hs.add_parser("adapters", help="adapters installed here")


def _ask(question: str, default: bool = False) -> Optional[bool]:
    """Yes or no from the person at the terminal; None when there is no one to ask."""
    try:
        with open("/dev/tty", "w") as w, open("/dev/tty") as r:
            w.write(question + (" [Y/n] " if default else " [y/N] "))
            w.flush()
            ans = r.readline().strip().lower()
    except OSError:
        return None
    return default if not ans else ans.startswith("y")


def _sensor_label(s: Source, owner: Optional[str]) -> str:
    if not s.sensor:
        return "one sensor per radio (mesh-<node>-heard)"
    return f"{owner}/{s.sensor}" if owner else s.sensor


def _ago(t: Optional[int]) -> str:
    if not t:
        return "never"
    d = int(time.time()) - int(t)
    return f"{d}s ago" if d < 120 else f"{d // 60}m ago" if d < 7200 else f"{d // 3600}h ago"


def show(sl: SourceList, owner: Optional[str], out: Callable[[str], None] = print) -> None:
    status = (sl.read_status().get("sources") or {})
    if not len(sl):
        out("No sources yet. Run: hone-meshtastic hooks scan")
        return
    marks = {"on": "ON ", "off": "off", "found": "new"}
    for s in sl:
        st = status.get(s.id, {})
        line = f"[{marks.get(s.state, s.state)}] {s.id}\n      {s.title}\n      sensor: " \
               f"{_sensor_label(s, owner)}"
        if s.state == "on":
            line += f"\n      recording: {st.get('state', 'starting')}, {st.get('readings', 0)} " \
                    f"readings, last {_ago(st.get('last_reading'))}"
            if st.get("error"):
                line += f"\n      problem: {st['error']}"
            line += "\n      contents: " + ("message words recorded (you allowed it)"
                                            if s.contents else "counts and metadata only")
        out(line)
    out("\nTurn one off at once:  hone-meshtastic hooks off <id>   (or: hooks off all)")


def cmd_hooks(args: Any, out: Optional[Callable[[str], None]] = None) -> int:
    out = out or print
    sl = SourceList(Path(args.data_dir))
    owner = getattr(args, "owner", None)
    c = args.hooks_cmd
    if c == "adapters":
        for name, a in adapters().items():
            miss = a.missing()
            out(f"{name:14} {a.title}" + (f"  (needs: {', '.join(miss)})" if miss else "")
                + ("  [chat: metadata only by default]" if a.contents else ""))
        return 0
    if c == "list":
        if getattr(args, "adapters_on", False):
            for name in sorted({s.adapter for s in sl.on()}):
                out(name)
        elif args.json:
            out(json.dumps({"sources": [vars(s) for s in sl],
                            "status": sl.read_status()}, indent=2, default=str))
        else:
            show(sl, owner, out)
        return 0
    if c == "scan":
        only = [x.strip() for x in args.only.split(",")] if args.only else None
        new = scan(sl, ["127.0.0.1"] + (args.host or []), only)
        waiting = [s for s in sl if s.state == "found"]
        if not new and not waiting:
            out("Nothing new found.")
            return 0
        for s in new:
            out(f"found: {s.id}  ({s.title})")
        if args.ask:
            ads = adapters()
            for s in waiting:
                yes = _ask(f"Record {s.title} on the HONE chain?")
                if yes is None:
                    out("No terminal to ask on; nothing changed. Use: hone-meshtastic hooks on <id>")
                    break
                if not yes:
                    sl.set_state(s.id, "off")
                    out(f"  {s.id}: off (scan will not ask again; turn on with hooks on)")
                    continue
                contents = False
                if getattr(ads.get(s.adapter), "contents", False):
                    out("  " + CONTENTS_WARNING)
                    contents = bool(_ask("  Also record the message words?", default=False))
                sl.set_state(s.id, "on", contents=contents)
                out(f"  {s.id}: on")
        else:
            out("Nothing is recorded until you say so: hone-meshtastic hooks on <id>")
        return 0
    if c in ("on", "off"):
        if c == "on" and args.source == "all":
            out("Turn sources on one at a time, so each one is your choice.")
            return 2
        hits = sl.set_state(args.source, c, contents=(args.contents if c == "on" else False))
        if not hits:
            out(f"No source matches {args.source!r}. See: hone-meshtastic hooks list")
            return 1
        for s in hits:
            out(f"{s.id}: {c}" + (" (message words too)" if s.contents else ""))
        if c == "on":
            out("Readings wait on this machine until the sensor is enrolled: run hone-join "
                "request to add it to your account.")
        return 0
    if c == "add":
        ads = adapters()
        a = ads.get(args.adapter)
        if a is None:
            out(f"No adapter named {args.adapter}. Installed: {', '.join(ads)}")
            return 1
        s = sl.add_found(Found(a.name, args.endpoint, f"{a.title} at {args.endpoint}"),
                         self_named=a.self_named)
        if s is None:
            out(f"{args.adapter}@{args.endpoint} is already listed")
        else:
            sl.save()
            out(f"added {s.id}")
        if args.on:
            sl.set_state(f"{a.name}@{args.endpoint}", "on")
            out(f"{a.name}@{args.endpoint}: on")
        return 0
    return 2


def join_extras(data_dir: Path, owner: str) -> List[dict]:
    """Sensors for the join request: each non-radio source that is on."""
    from . import adapters as ads_fn
    ads = ads_fn()
    out = []
    for s in SourceList(Path(data_dir)).on():
        a = ads.get(s.adapter)
        if a is None or a.self_named or not s.sensor:
            continue
        out.append({"sensor_id": f"{owner}/{s.sensor}", "sensor_type": a.register_type,
                    "kind": a.kind, "hook": a.name, "label": s.title})
    return out


def join_radio_targets(data_dir: Path) -> List[str]:
    """Meshtastic endpoints the owner turned on (for the join request's radio probe)."""
    return [s.endpoint for s in SourceList(Path(data_dir)).on() if s.adapter == "meshtastic"]


if __name__ == "__main__":  # pragma: no cover
    sys.exit(2)
