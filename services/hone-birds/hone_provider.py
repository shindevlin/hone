"""Who provides what, where: live snapshot, provider view, friends (16 Nov 2026).

Josh: providers see in the real world what they provide; friends can ask to see each other's data (to coordinate
and provide better data); live snapshots show everyone where data is being provided. Hone decides the level.

Sources (every row has an area, an account and a time): bird sightings, listening windows, insect sessions, coverage
summaries, Flipper frames heard by a gateway (the relaying phone's cell). Chain sensors without a location are
counted from the node's registry.

Levels (OURS):
  public live snapshot   res 5 (~250 km2). Keyless and free.
  API key, live          res 7 (~5 km2), only cells with >= K_ANON (3) distinct providers.
  friends                what each owner shares with that friend (below). Default: res 7 areas and totals.
  yourself               res 9 (~0.1 km2), your devices, and your chain sensors with usefulness.

Sharing (Josh: friends choose as much or as little access to their devices as they want, per device and per
person): an owner sets a level for one friend, either for all their devices ("*") or for one device, and a
device setting wins over the all-devices one. Levels:
  off    that friend sees nothing from it
  area   res 7 areas and totals (the default)
  spots  res 9 spots and totals
  live   res 9 spots, plus the device itself: its name and whether it is online now
"""
import json, math, re, sqlite3, time, urllib.request

import h3

import hone_accounts as accounts

K_ANON = 3
LEVELS = ("off", "area", "spots", "live")
DEFAULT_LEVEL = "area"
DEV_RE = re.compile(r"^[0-9A-Za-z:._/-]{1,128}$")
HOURS = (1, 24, 168, 720)
_db = _lock = _scope = _node = None


def init(db, lock, scope, node_url):
    global _db, _lock, _scope, _node
    _db, _lock, _scope, _node = db, lock, scope, node_url
    db.executescript("""
    CREATE TABLE IF NOT EXISTS friends(requester TEXT, target TEXT, status TEXT, created INTEGER, answered INTEGER,
      PRIMARY KEY(requester, target));
    CREATE TABLE IF NOT EXISTS friend_shares(owner TEXT, friend TEXT, device TEXT, level TEXT, updated INTEGER,
      PRIMARY KEY(owner, friend, device));
    """)
    db.commit()


def _coarse(cell, res):
    try:
        r = h3.get_resolution(cell)
    except Exception:
        return None
    return h3.cell_to_parent(cell, res) if r > res else cell   # coarser data stays at its own level


def _q(sql, args):
    """One source's rows; a source whose table doesn't exist yet (no data of that kind so far) gives none."""
    try:
        return _db.execute(sql, args).fetchall()
    except sqlite3.OperationalError as e:
        if "no such table" in str(e):
            return []
        raise


def _rows(since, accts=None):
    """(kind, cell, account, t, amount, device) since unix time `since`, optionally only these accounts."""
    q = []
    w = int(since // 900)
    acc = ""
    args_a = ()
    if accts is not None:
        acc = f" AND {{col}} IN ({','.join('?' * len(accts))})"
        args_a = tuple(accts)
    with _lock:
        q += [("birds",) + r[:3] + (1, r[3]) for r in _q(
            "SELECT cell, account, window*900, pub FROM sightings WHERE window>=? AND verified IN (1,3,4,6)" + acc.format(col="account"),
            (w,) + args_a)]
        q += [("listening", r[0], r[1], r[2], r[3] * 5 / 3600.0, r[4]) for r in _q(
            "SELECT cell7, account, window*900, frames, listener FROM occ_windows WHERE window>=?" + acc.format(col="account"), (w,) + args_a)]
        q += [("insects", r[0], r[1], r[2], (r[3] or 0) / 60.0, r[4]) for r in _q(
            "SELECT cell7, account, end, minutes, pub FROM insect_sessions WHERE end>=?" + acc.format(col="account"), (int(since),) + args_a)]
        q += [("coverage",) + r[:3] + (1, r[3]) for r in _q(
            "SELECT cell, account, window*900, device FROM coverage WHERE window>=?" + acc.format(col="account"), (w,) + args_a)]
        q += [("flipper",) + r[:3] + (1, r[3]) for r in _q(
            "SELECT cell, gw_account, t_min*60, gw_device FROM flipper_heard WHERE t_min>=? AND cell IS NOT NULL" + acc.format(col="gw_account"),
            (int(since // 60),) + args_a)]
    return q


def _node_get(path):
    with urllib.request.urlopen(_node + path, timeout=5) as r:
        return json.loads(r.read())


def chain_sensors(owners=None):
    try:
        s = _node_get("/api/sensors").get("sensors", [])
    except Exception:
        return None
    return [x for x in s if owners is None or x.get("owner") in owners]


def _kind(sensor_id):
    sid = (sensor_id or "").split("/")[-1]
    return "flipper" if sid.startswith("flipper-") else "mesh" if sid.startswith("mesh-") else "sensor"


def _heard_rows(since):
    """Relayer stamps the node holds (GET /api/sensor/heard/recent): every phone, home bridge and second relayer
    that heard a device-signed reading, at its public cell and taken time. Rows a phone also posted to
    /api/flipper/frames (same batch and relayer) are counted once."""
    try:
        heard = _node_get(f"/api/sensor/heard/recent?since={int(since * 1000)}").get("heard", [])
    except Exception:
        return []
    with _lock:
        seen = {(b, g) for b, g in _q("SELECT batch_hash, gw_account FROM flipper_heard WHERE t_min>=?", (int(since // 60),))}
    out = []
    for h in heard:
        if not h.get("cell") or (h.get("batch_hash"), h.get("gw")) in seen:
            continue
        t = (h.get("observed_at") or h.get("posted_at") or 0) / 1000
        if t >= since:
            out.append((_kind(h.get("sensor_id")), h["cell"], h.get("gw"), t, 1, (h.get("device") or {}).get("id")))
    return out


def live(res=5, hours=24, keyed=False):
    res, hours = int(res), int(hours)
    if res not in ((5, 7) if keyed else (5,)):
        raise ValueError("res 5 for everyone; res 7 needs an API key")
    if hours not in HOURS:
        raise ValueError(f"hours must be one of {HOURS}")
    cells = {}
    since = time.time() - hours * 3600
    for kind, cell, acct, _t, amt, _d in _rows(since) + _heard_rows(since):
        c = _coarse(cell, res)
        if not c:
            continue
        e = cells.setdefault(c, {"kinds": {}, "accts": set()})
        e["kinds"][kind] = round(e["kinds"].get(kind, 0) + amt, 2)
        e["accts"].add(acct)
    out, hidden = [], 0
    for c, e in cells.items():
        if res == 7 and len(e["accts"]) < K_ANON:
            hidden += 1
            continue
        out.append({"cell": c, "kinds": e["kinds"], "providers": len(e["accts"]) if len(e["accts"]) >= K_ANON else None})
    totals = {}
    for c in out:
        for k, v in c["kinds"].items():
            totals[k] = round(totals.get(k, 0) + v, 2)
    sensors = chain_sensors()
    return {"res": res, "hours": hours, "generated": int(time.time()), "cells": out, "cells_hidden_for_privacy": hidden,
            "totals": totals, "units": {"listening": "hours", "insects": "hours", "others": "records"},
            "chain_sensors": None if sensors is None else len(sensors)}


def provider(handle, res=9, devices=True, share=None):
    """The owner's own view; with `share` (device -> level, from _share_map), what one friend may see."""
    accts, _seats, labels = _scope(handle)
    now = time.time()
    rows = _rows(now - 30 * 86400, accts)
    span = {"24h": now - 86400, "7d": now - 7 * 86400, "30d": now - 30 * 86400}
    totals = {k: {} for k in span}
    cells = {}
    for kind, cell, _a, t, amt, dev in rows:
        r = res
        if share is not None:
            lv = share(dev)
            if lv == "off":
                continue
            r = 7 if lv == "area" else 9
        for k, since in span.items():
            if t >= since:
                totals[k][kind] = round(totals[k].get(kind, 0) + amt, 2)
        c = _coarse(cell, r)
        if c:
            e = cells.setdefault(c, {})
            e[kind] = round(e.get(kind, 0) + amt, 2)
    out = {"accounts": accts, "res": res, "totals": totals,
           "cells": [{"cell": c, "kinds": k} for c, k in cells.items()]}
    if share is not None:
        with _lock:
            dl = _db.execute(f"SELECT device, received FROM device_latest WHERE account IN ({','.join('?' * len(accts))})",
                             tuple(accts)).fetchall()
        out["devices"] = [{"device": d, "label": labels.get(d[:16]), "last_seen": r, "online": now - r < 35 * 60}
                          for d, r in dl if share(d) == "live"]
    elif devices:
        with _lock:
            dl = _db.execute(f"SELECT account, device, received FROM device_latest WHERE account IN ({','.join('?' * len(accts))})",
                             tuple(accts)).fetchall()
        out["devices"] = [{"device": d, "label": labels.get(d[:16]), "account": a, "last_seen": r,
                           "online": now - r < 35 * 60} for a, d, r in dl]
        out["chain_sensors"] = chain_sensors(set(accts))
    else:
        out["devices_count"] = None
    return out


def _uid_by_email(email):
    with _lock:
        r = _db.execute("SELECT handle FROM users WHERE email=?", (accounts._norm_email(email),)).fetchone()
    return r[0] if r else None


def _name(h):
    u = accounts._user(h)
    return (u or {}).get("name") or "a Hone friend"


def friend_request(handle, b):
    target = _uid_by_email(b.get("email"))
    if target and target != handle:
        with _lock:
            back = _db.execute("SELECT status FROM friends WHERE requester=? AND target=?", (target, handle)).fetchone()
            if back and back[0] == "pending":   # they already asked me: accept both ways
                _db.execute("UPDATE friends SET status='accepted', answered=? WHERE requester=? AND target=?", (int(time.time()), target, handle))
            else:
                _db.execute("INSERT OR IGNORE INTO friends VALUES(?,?,?,?,NULL)", (handle, target, "pending", int(time.time())))
            _db.commit()
    return {"ok": True, "note": "If that email has a Hone account, they'll see your request."}


def friend_answer(handle, b):
    other, accept = str(b.get("handle", "")), b.get("accept") is True
    with _lock:
        n = _db.execute("UPDATE friends SET status=?, answered=? WHERE requester=? AND target=? AND status='pending'",
                        ("accepted" if accept else "declined", int(time.time()), other, handle)).rowcount
        _db.commit()
    if not n:
        raise LookupError("no such request")
    return {"ok": True, "status": "accepted" if accept else "declined"}


def friend_remove(handle, b):
    other = str(b.get("handle", ""))
    with _lock:
        _db.execute("DELETE FROM friends WHERE (requester=? AND target=?) OR (requester=? AND target=?)", (handle, other, other, handle))
        _db.execute("DELETE FROM friend_shares WHERE (owner=? AND friend=?) OR (owner=? AND friend=?)", (handle, other, other, handle))
        _db.commit()
    return {"ok": True}


def _friends_of(handle):
    with _lock:
        rows = _db.execute("SELECT requester, target FROM friends WHERE status='accepted' AND (requester=? OR target=?)",
                           (handle, handle)).fetchall()
    return sorted({b if a == handle else a for a, b in rows})


def friends(handle):
    with _lock:
        inc = _db.execute("SELECT requester, created FROM friends WHERE target=? AND status='pending'", (handle,)).fetchall()
        outg = _db.execute("SELECT target, created FROM friends WHERE requester=? AND status='pending'", (handle,)).fetchall()
    return {"friends": [{"handle": f, "name": _name(f)} for f in _friends_of(handle)],
            "incoming": [{"handle": h, "name": _name(h), "since": t} for h, t in inc],
            "outgoing": [{"handle": h, "name": _name(h), "since": t} for h, t in outg]}


def _share_map(owner, friend):
    """device -> level that `owner` gives `friend`: the device's own setting, else the all-devices one, else area."""
    with _lock:
        rows = dict(_db.execute("SELECT device, level FROM friend_shares WHERE owner=? AND friend=?", (owner, friend)).fetchall())
    base = rows.pop("*", DEFAULT_LEVEL)
    return lambda dev: rows.get(dev, base)


def friend_view(handle, other):
    if other not in _friends_of(handle):
        raise LookupError("not friends")
    v = provider(other, share=_share_map(other, handle))
    v.pop("accounts", None)
    v["name"] = _name(other)
    return v


def my_devices(handle):
    """Every device that sent me data in the last 30 days or reports status, with its name if I gave it one."""
    accts, _seats, labels = _scope(handle)
    seen = {}
    for _k, _c, _a, t, _amt, dev in _rows(time.time() - 30 * 86400, accts):
        if dev:
            seen[dev] = max(seen.get(dev, 0), t)
    with _lock:
        for d, r in _db.execute(f"SELECT device, received FROM device_latest WHERE account IN ({','.join('?' * len(accts))})",
                                tuple(accts)).fetchall():
            seen[d] = max(seen.get(d, 0), r)
    return [{"device": d, "label": labels.get(d[:16]), "last_seen": t} for d, t in sorted(seen.items(), key=lambda x: -x[1])]


def shares(handle):
    """What each friend can see of each of my devices."""
    with _lock:
        rows = _db.execute("SELECT friend, device, level FROM friend_shares WHERE owner=?", (handle,)).fetchall()
    per = {}
    for f, d, lv in rows:
        per.setdefault(f, {})[d] = lv
    out = []
    for f in _friends_of(handle):
        s = per.get(f, {})
        out.append({"handle": f, "name": _name(f), "all": s.pop("*", DEFAULT_LEVEL), "devices": s})
    return {"levels": list(LEVELS), "default": DEFAULT_LEVEL, "devices": my_devices(handle), "friends": out}


def share_set(handle, b):
    """{friend, device: "*" or a device id, level: one of LEVELS, or null to go back to the all-devices setting}"""
    friend, dev, lv = str(b.get("friend", "")), str(b.get("device", "*")), b.get("level")
    if friend not in _friends_of(handle):
        raise LookupError("not friends")
    if dev != "*" and not DEV_RE.match(dev):
        raise ValueError("Unknown device.")
    if lv is not None and lv not in LEVELS:
        raise ValueError(f"level must be one of {', '.join(LEVELS)}")
    with _lock:
        if lv is None or (dev == "*" and lv == DEFAULT_LEVEL):
            _db.execute("DELETE FROM friend_shares WHERE owner=? AND friend=? AND device=?", (handle, friend, dev))
        else:
            _db.execute("INSERT OR REPLACE INTO friend_shares VALUES(?,?,?,?,?)", (handle, friend, dev, lv, int(time.time())))
        _db.commit()
    return {"ok": True}


def circle(handle):
    """My cells and my friends' cells at res 7, to see where the group covers and where it doesn't."""
    out = {}
    for who in [handle] + _friends_of(handle):
        view = provider(handle, res=7, devices=False) if who == handle else provider(who, share=_share_map(who, handle))
        for c in view["cells"]:
            cell = _coarse(c["cell"], 7)
            e = out.setdefault(cell, {"me": False, "who": set(), "kinds": {}})
            if who == handle:
                e["me"] = True
            else:
                e["who"].add(who)
            for k, v in c["kinds"].items():
                e["kinds"][k] = round(e["kinds"].get(k, 0) + v, 2)
    return {"res": 7, "cells": [{"cell": c, "me": e["me"], "friends": len(e["who"]), "kinds": e["kinds"]} for c, e in out.items()]}
