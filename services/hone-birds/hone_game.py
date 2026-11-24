"""Game-facing reads (Birderlands' answer to `birderlands-use-hone-1115`, 15 Nov 2026).

Hone is the head of the data; the game reads Hone's answers instead of keeping its own. Nothing here needs the
HONE app on the phone: the game signs with the player's own key (posting key, or a device seat key linked through
the email account), and every read is either public or signed by that key. When Hone is unreachable the game keeps
working from its cache and queue (Josh, 16 Nov: "the game should work, even if hone is not installed").

N1 GET  /api/birds/range?country=SV          species recorded in a country (GBIF), with group and season months.
                                             Built in the background (status "building") and cached 30 days.
                                             Each species has "regions": the GADM level-1 ids (GBIF gadmLevel1Gid,
                                             e.g. "SLV.14_1") where it has REGION_MIN+ records; "regions_all" on top
                                             lists every first-level region of the country (Birderlands' live overlay
                                             uses it to keep a streamer's region private).
N2 GET  /api/birds/range?cell=<any>&counts=1 the area's list with GBIF record counts, a 0-1 rank and the group key,
                                             for card tiers and "still to find here".
N3 POST /api/birds/sightings/mine            signed {"kind":"sightings_mine","account","since","ts"} -> this account's
                                             rows with Hone's verdict: accepted | checking | held | rejected.
   POST /api/birds/sightings now also returns each row's id and status.
"""
import json, threading, time

_db = _lock = _gbif = _gbif_name = _groups = None
COUNTRY_TTL = 30 * 86400
REGION_MIN = 3   # records a species needs inside a first-level region to count as living there (one stray record
                 # would make a local bird look widespread, and the overlay would name it where it gives a place away)
_building = set()

# verified -> what the game shows. 3 = rare, waiting for a second account or a photo.
STATUS = {1: "accepted", 4: "accepted", 6: "accepted", 3: "checking", 0: "held", 2: "held", 5: "held"}


def init(db, lock, gbif, gbif_name, gbif_groups, groups):
    global _db, _lock, _gbif, _gbif_name, _groups_q, _groups
    _db, _lock, _gbif, _gbif_name, _groups_q = db, lock, gbif, gbif_name, gbif_groups
    _groups = {g: k for k, (_pub, genera) in groups.items() for g in (genera.split() if isinstance(genera, str) else genera)}
    db.executescript("""
    CREATE TABLE IF NOT EXISTS country_ranges(cc TEXT PRIMARY KEY, body TEXT, updated INTEGER);
    CREATE TABLE IF NOT EXISTS range_counts(cell TEXT, latin TEXT, records INTEGER, PRIMARY KEY(cell, latin));
    """)
    db.commit()


def group_of(latin):
    return _groups.get(latin.split(" ")[0]) if latin else None


def status_of(verified):
    return STATUS.get(verified, "held")


# ── N1: country ranges ─────────────────────────────────────────────────────────────────
def _build_country(cc):
    try:
        total, monthly = {}, {}

        def facet(url, into):
            d = _gbif(url)
            for c in d["facets"][0]["counts"] if d.get("facets") else []:
                into[int(c["name"])] = into.get(int(c["name"]), 0) + c["count"]
        for field, vals in _groups_q.items():
            for v in vals:
                base = f"https://api.gbif.org/v1/occurrence/search?{field}={v}&country={cc}&facet=speciesKey&facetLimit=5000&limit=0"
                facet(base, total)
                for m in range(1, 13):
                    facet(base + f"&month={m}", monthly.setdefault(m, {}))
        # first-level regions: GADM level 1 ids, as GBIF's gadmLevel1Gid facet gives them
        rd = _gbif(f"https://api.gbif.org/v1/occurrence/search?country={cc}&facet=gadmLevel1Gid&facetLimit=500&limit=0")
        rc = rd["facets"][0]["counts"] if rd.get("facets") else []
        # Records near a border land in the neighbours' regions too (SV gives HND.14_1, GTM.11_1, ...). Keep the
        # country's own: the GADM prefix of its biggest region (SLV for SV).
        own = max(rc, key=lambda c: c["count"])["name"].split(".")[0] if rc else ""
        regions_all = sorted(c["name"] for c in rc if c["name"].split(".")[0] == own)
        by_region = {}
        for rg in regions_all:
            seen = {}
            for field, vals in _groups_q.items():
                for v in vals:
                    facet(f"https://api.gbif.org/v1/occurrence/search?{field}={v}&country={cc}&gadmLevel1Gid={rg}"
                          f"&facet=speciesKey&facetLimit=5000&limit=0", seen)
            for k, n in seen.items():
                if n >= REGION_MIN:
                    by_region.setdefault(k, []).append(rg)
        keep = {k: n for k, n in total.items() if n >= 20}          # same bar as a 250 km area range (IN_WIDE)
        out = []
        for k, n in keep.items():
            name = _gbif_name(k)
            if not name:
                continue
            counts = {m: monthly[m].get(k, 0) for m in range(1, 13)}
            top = max(counts.values()) or 1
            months = sorted(m for m, c in counts.items() if c >= 0.1 * top) if sum(counts.values()) >= 20 else None
            out.append({"latin": name, "group": group_of(name), "records": n, "months": months,
                        "regions": sorted(by_region.get(k, []))})
        out.sort(key=lambda s: s["latin"])
        body = {"country": cc, "source": "GBIF.org occurrences", "region_scheme": "GADM level 1 (GBIF gadmLevel1Gid)",
                "region_min_records": REGION_MIN, "regions_all": regions_all, "species": out}
        with _lock:
            _db.execute("INSERT OR REPLACE INTO country_ranges VALUES(?,?,?)", (cc, json.dumps(body), int(time.time())))
            _db.commit()
    finally:
        _building.discard(cc)


def country_range(cc):
    cc = str(cc or "").upper()
    if len(cc) != 2 or not cc.isalpha():
        raise ValueError("country must be an ISO-3166 two-letter code")
    with _lock:
        r = _db.execute("SELECT body, updated FROM country_ranges WHERE cc=?", (cc,)).fetchone()
    fresh = r and time.time() - r[1] < COUNTRY_TTL and '"regions_all"' in r[0]   # built before regions: rebuild
    if not fresh and cc not in _building:
        _building.add(cc)
        threading.Thread(target=_build_country, args=(cc,), daemon=True).start()
    if r:
        body = json.loads(r[0]); body["status"] = "ready" if fresh else "refreshing"; body["updated"] = r[1]
        return body
    return {"country": cc, "status": "building", "species": [], "retry_after_s": 300}


# ── N2: area range with counts ─────────────────────────────────────────────────────────
def save_counts(cell, named_counts):
    """Called by species_range after a GBIF pass: {latin: records within the range radius}."""
    with _lock:
        _db.execute("DELETE FROM range_counts WHERE cell=?", (cell,))
        _db.executemany("INSERT OR REPLACE INTO range_counts VALUES(?,?,?)", [(cell, n, c) for n, c in named_counts.items()])
        _db.commit()


def with_counts(c3, names):
    with _lock:
        rc = dict(_db.execute("SELECT latin, records FROM range_counts WHERE cell=?", (c3,)).fetchall())
    if not rc:
        return None
    ordered = sorted(rc.values())
    n = len(ordered)

    def rank(v):  # share of the area's species with fewer records: 0 = rarest here, 1 = commonest
        lo = sum(1 for x in ordered if x < v)
        return round(lo / (n - 1), 3) if n > 1 else 1.0
    return [{"latin": s, "group": group_of(s), "records": rc.get(s), "rank": rank(rc[s]) if s in rc else None}
            for s in names]


# ── N3: my sightings with Hone's verdict ───────────────────────────────────────────────
def sightings_mine(p, verified):
    if p.get("kind") != "sightings_mine" or not verified:
        raise ValueError('kind "sightings_mine", signed by the account\'s posting key or a linked seat')
    if abs(int(p.get("ts", 0)) - time.time()) > 600:
        raise ValueError("stale request")
    since = int(p.get("since", 0))
    with _lock:
        rows = _db.execute(
            "SELECT sid, COALESCE(t_first, window*900), latin, COALESCE(level,'species'), verified, hold, cell, res "
            "FROM sightings WHERE account=? AND COALESCE(t_first, window*900) >= ? ORDER BY 2 LIMIT 5000",
            (p["account"], since)).fetchall()
    return {"account": p["account"], "rows": [
        {"id": r[0], "t": r[1], "latin": r[2], "level": r[3], "status": status_of(r[4]),
         "reason": r[5] or {3: "rare here: waiting for a second listener or a photo", 2: "unlikely here",
                            0: "device not linked to the account yet"}.get(r[4])} for r in rows]}


def ids_and_status(sids):
    with _lock:
        rows = _db.execute(f"SELECT sid, latin, verified, hold FROM sightings WHERE sid IN ({','.join('?' * len(sids))})",
                           sids).fetchall() if sids else []
    return [{"id": r[0], "latin": r[1], "status": status_of(r[2]), "reason": r[3]} for r in rows]


# ── N4: accepted listening per account per day, res 7 (server to server) ──────────────────
def listening_daily(a):
    """GET /api/v1/birds/listening/daily?account=&from=YYYY-MM-DD[&to=YYYY-MM-DD] (trusted partner key only).
    Per UTC day and res-7 cell: minutes listened in windows Hone accepted (signed by a known key, frames > 0).
    Up to 31 days. Windows sent before 16 Nov 2026 21:00 UTC carry no verdict and aren't counted."""
    import datetime as _dt
    acct = str(a.get("account", ""))
    if not acct or len(acct) > 32:
        raise ValueError("account required")
    try:
        d0 = _dt.date.fromisoformat(str(a.get("from", "")))
        d1 = _dt.date.fromisoformat(str(a.get("to") or a.get("from")))
    except ValueError:
        raise ValueError("from (and to) must be YYYY-MM-DD")
    if d1 < d0 or (d1 - d0).days > 30:
        raise ValueError("31 days at most, from <= to")
    t0 = int(_dt.datetime(d0.year, d0.month, d0.day, tzinfo=_dt.timezone.utc).timestamp())
    t1 = int(_dt.datetime(d1.year, d1.month, d1.day, tzinfo=_dt.timezone.utc).timestamp()) + 86400
    with _lock:
        rows = _db.execute("SELECT window, cell7 FROM occ_windows WHERE account=? AND window>=? AND window<? AND verified=1 "
                           "AND frames>0 GROUP BY window, cell7", (acct, t0 // 900, t1 // 900)).fetchall()
    days = {}
    for w, c7 in rows:
        day = time.strftime("%Y-%m-%d", time.gmtime(w * 900))
        days.setdefault(day, {}).setdefault(c7, 0)
        days[day][c7] += 15
    return {"account": acct, "unit": "minutes", "res": 7,
            "days": [{"day": d, "cells": [{"cell": c, "minutes": m} for c, m in sorted(cs.items())],
                      "minutes": sum(cs.values())} for d, cs in sorted(days.items())]}
