"""Who provides what, where: live snapshot, provider view, friends (16 Nov 2026).

Josh: providers see in the real world what they provide; friends can ask to see each other's data (to coordinate
and provide better data); live snapshots show everyone where data is being provided. Hone decides the level.

Sources (every row has an area, an account and a time): bird sightings, listening windows, insect sessions, coverage
summaries, Flipper frames heard by a gateway (the relaying phone's cell). Chain sensors without a location are
counted from the node's registry.

Levels (OURS):
  public live snapshot   res 5 (~250 km2). Keyless and free.
  API key, live          res 7 (~5 km2), only cells with >= K_ANON (3) distinct providers.
  friends                res 7, totals and kinds; no device ids, no exact spots.
  yourself               res 9 (~0.1 km2), your devices, and your chain sensors with usefulness.
"""
import json, math, re, sqlite3, time, urllib.request

import h3

import hone_accounts as accounts

K_ANON = 3
HOURS = (1, 24, 168, 720)
_db = _lock = _scope = _node = None


def init(db, lock, scope, node_url):
    global _db, _lock, _scope, _node
    _db, _lock, _scope, _node = db, lock, scope, node_url
    db.executescript("""
    CREATE TABLE IF NOT EXISTS friends(requester TEXT, target TEXT, status TEXT, created INTEGER, answered INTEGER,
      PRIMARY KEY(requester, target));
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
    """(kind, cell, account, t, amount) since unix time `since`, optionally only these accounts."""
    q = []
    w = int(since // 900)
    acc = ""
    args_a = ()
    if accts is not None:
        acc = f" AND {{col}} IN ({','.join('?' * len(accts))})"
        args_a = tuple(accts)
    with _lock:
        q += [("birds",) + r + (1,) for r in _q(
            "SELECT cell, account, window*900 FROM sightings WHERE window>=? AND verified IN (1,3,4,6)" + acc.format(col="account"),
            (w,) + args_a)]
        q += [("listening", r[0], r[1], r[2], r[3] * 5 / 3600.0) for r in _q(
            "SELECT cell7, account, window*900, frames FROM occ_windows WHERE window>=?" + acc.format(col="account"), (w,) + args_a)]
        q += [("insects", r[0], r[1], r[2], (r[3] or 0) / 60.0) for r in _q(
            "SELECT cell7, account, end, minutes FROM insect_sessions WHERE end>=?" + acc.format(col="account"), (int(since),) + args_a)]
        q += [("coverage",) + r + (1,) for r in _q(
            "SELECT cell, account, window*900 FROM coverage WHERE window>=?" + acc.format(col="account"), (w,) + args_a)]
        q += [("flipper",) + r + (1,) for r in _q(
            "SELECT cell, gw_account, t_min*60 FROM flipper_heard WHERE t_min>=? AND cell IS NOT NULL" + acc.format(col="gw_account"),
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


def live(res=5, hours=24, keyed=False):
    res, hours = int(res), int(hours)
    if res not in ((5, 7) if keyed else (5,)):
        raise ValueError("res 5 for everyone; res 7 needs an API key")
    if hours not in HOURS:
        raise ValueError(f"hours must be one of {HOURS}")
    cells = {}
    for kind, cell, acct, _t, amt in _rows(time.time() - hours * 3600):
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


def provider(handle, res=9, devices=True):
    accts, _seats, labels = _scope(handle)
    now = time.time()
    rows = _rows(now - 30 * 86400, accts)
    span = {"24h": now - 86400, "7d": now - 7 * 86400, "30d": now - 30 * 86400}
    totals = {k: {} for k in span}
    cells = {}
    for kind, cell, _a, t, amt in rows:
        for k, since in span.items():
            if t >= since:
                totals[k][kind] = round(totals[k].get(kind, 0) + amt, 2)
        c = _coarse(cell, res)
        if c:
            e = cells.setdefault(c, {})
            e[kind] = round(e.get(kind, 0) + amt, 2)
    out = {"accounts": accts, "res": res, "totals": totals,
           "cells": [{"cell": c, "kinds": k} for c, k in cells.items()]}
    if devices:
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


def friend_view(handle, other):
    if other not in _friends_of(handle):
        raise LookupError("not friends")
    v = provider(other, res=7, devices=False)
    v.pop("accounts", None)
    v["name"] = _name(other)
    return v


def circle(handle):
    """My cells and my friends' cells at res 7, to see where the group covers and where it doesn't."""
    out = {}
    for who in [handle] + _friends_of(handle):
        for c in provider(who, res=7, devices=False)["cells"]:
            e = out.setdefault(c["cell"], {"me": False, "friends": 0, "kinds": {}})
            if who == handle:
                e["me"] = True
            else:
                e["friends"] += 1
            for k, v in c["kinds"].items():
                e["kinds"][k] = round(e["kinds"].get(k, 0) + v, 2)
    return {"res": 7, "cells": [dict(cell=c, **e) for c, e in out.items()]}
