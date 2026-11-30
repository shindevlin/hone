"""Insect reports (Night Guard mosquito listening): Hone's intake and acceptance rules (hone-birds indexer).

Answers Birderlands' proposal `hone-proposal-mosquito-anti-spoof-2026-11-15` (and insect-watch / dengue-watch).
Hone is the head of this data: the phone's own "set aside" flag is evidence, never the verdict. Hone re-checks
every pass, decides what counts, and is the only place an area index (and later a pool) is computed.

POST /api/birds/insects/reports   signed exactly like a bird sighting (account posting key, or the device seat key)
  payload {
    "v":1, "sid":"<unique>", "account":"<handle>", "cell":"<h3, any res>", "model":"<model version>",
    "session": {"start":unix, "end":unix, "minutes_listened":float, "still":bool,
                "integrity":"strong"|"device"|"basic"|"none"},
    "passes": [{"t":unix, "windows":int, "p_max":0..1, "species_mix":{"Aedes aegypti":0.8,...},
                "env_cv":float, "playback_score":0..1, "fingerprint_match":bool,
                "set_aside":bool, "reason":"long"|"flat"|...}, ...]
  }
  No audio, ever. The cell is stored at res 7 only (never finer). Motion is one "still" flag.

What Hone decides per pass (OURS: every number can be tuned):
  long       windows > MAX_WINDOWS (10)                         -> set aside
  flat       windows >= FLAT_MIN_WINDOWS (6) and env_cv < FLAT_CV (0.15) -> set aside
  known-rec  fingerprint_match true                               -> set aside
  playback   playback_score >= PLAYBACK_HOLD (SHADOW until calibrated, like birds)
  weak       p_max < MIN_P (0.5)
  phone      the phone set it aside (it may know more); Hone keeps it set aside
  broadcast  the same genus within +-CROWD_S from >= CROWD_DEVICES accounts in >= CROWD_CELLS res-7 cells,
             two of them > CROWD_KM apart -> held (not counted) for review
Counted passes get a diurnal weight: Aedes at night (22:00-04:59 solar time) or Anopheles/Culex at midday
(10:00-15:59) count 0.5. Set-aside and held passes are kept for audit and never count.

GET /api/birds/insects/area?cell=<res-7>&week=<YYYY-Www>   area index, only with >= MIN_DEVICES (5) devices
  rate per device = weighted counted passes per hour listened, from sessions with a passing integrity verdict
  and a verified signature. Outliers: robust modified z-score (Iglewicz & Hoaglin 1993) on log rates,
  |z| > OUTLIER_Z (3.5) this week AND last week -> left out of the index (their listening still counts
  elsewhere: rule 0). Log scale because counts of flying insects are right-skewed; median/MAD so a few
  inflated devices cannot move the yardstick they are judged by. Nothing per device or per home is returned.
  Pools (decided 15 Nov, on scientific grounds): an area's reduction pays only under a before-after-control-
  impact comparison (BACI): >= BASELINE_WEEKS of baseline, matched control areas, and an independent measure
  (ovitrap/egg-trap counts from in-app trap photos, or a partner's signed trap data) agreeing in direction.
  None of that is built, so pool_eligible stays false.
GET /api/birds/insects/health   counts only.
GET /api/birds/insects/reports/<sid>   Hone's verdict on one session: {counted, set_aside, held, index_ok, reasons}
POST /api/birds/insects/mine    signed {"kind":"insects_mine","account","week","ts"} -> the account's sessions that
                                count toward the area and the ones held, with the reason. Nothing about other accounts.
The area answer also carries per-genus indexes (aedes, culex, anopheles), an 8-week trend, and "reduction": null
until the BACI comparison exists (intervention start, >= 4 baseline weeks, matched control areas).
"""
import datetime, json, math, re, statistics, time

import h3

MAX_WINDOWS, FLAT_MIN_WINDOWS, FLAT_CV, MIN_P = 10, 6, 0.15, 0.5
PLAYBACK_LIVE = False                               # shadow mode until calibrated on real reports
PLAYBACK_HOLD = 0.7 if PLAYBACK_LIVE else 2.0       # 2.0 = never
CROWD_DEVICES, CROWD_CELLS, CROWD_KM, CROWD_S = 5, 3, 20.0, 60
MIN_DEVICES, OUTLIER_Z, BASELINE_WEEKS = 5, 3.5, 4
INDEX_INTEGRITY = ("strong", "device")
MAX_PASSES, MAX_MINUTES = 2000, 24 * 60
GENUS = re.compile(r"^[A-Z][a-z]+")

_db = _lock = _verify = None


def init(db, lock, verify):
    global _db, _lock, _verify
    _db, _lock, _verify = db, lock, verify
    db.executescript("""
    CREATE TABLE IF NOT EXISTS insect_sessions(sid TEXT PRIMARY KEY, account TEXT, pub TEXT, verified INTEGER,
      cell7 TEXT, start INTEGER, end INTEGER, minutes REAL, still INTEGER, integrity TEXT, model TEXT,
      received INTEGER, index_ok INTEGER, week TEXT);
    CREATE TABLE IF NOT EXISTS insect_passes(sid TEXT, i INTEGER, t INTEGER, cell7 TEXT, account TEXT, windows INTEGER,
      p_max REAL, genus TEXT, species TEXT, env_cv REAL, playback REAL, fp INTEGER, phone_aside INTEGER,
      phone_reason TEXT, reasons TEXT, counted INTEGER, weight REAL, held TEXT, PRIMARY KEY(sid, i));
    CREATE INDEX IF NOT EXISTS ip_t ON insect_passes(t);
    CREATE INDEX IF NOT EXISTS is_cell_week ON insect_sessions(cell7, week);
    """)
    db.commit()


def _f(x, lo, hi, default=None):
    try:
        v = float(x)
    except (TypeError, ValueError):
        return default
    return min(hi, max(lo, v)) if math.isfinite(v) else default


def week_of(t):
    y, w, _ = datetime.datetime.fromtimestamp(t, datetime.timezone.utc).isocalendar()
    return f"{y}-W{w:02d}"


def solar_hour(t, cell):
    lon = h3.cell_to_latlng(cell)[1]
    return ((t % 86400) / 3600.0 + lon / 15.0) % 24


def weight(genus, t, cell):
    h = solar_hour(t, cell)
    if genus == "Aedes" and (h >= 22 or h < 5):
        return 0.5
    if genus in ("Anopheles", "Culex") and 10 <= h < 16:
        return 0.5
    return 1.0


def judge(p):
    """Hone's own verdict on one pass: list of reasons it does not count (empty = counts)."""
    r = []
    w = int(p.get("windows") or 0)
    cv = _f(p.get("env_cv"), 0, 100)
    if w > MAX_WINDOWS:
        r.append("long")
    if w >= FLAT_MIN_WINDOWS and cv is not None and cv < FLAT_CV:
        r.append("flat")
    if p.get("fingerprint_match") is True:
        r.append("known-recording")
    if (_f(p.get("playback_score"), 0, 1, 0.0)) >= PLAYBACK_HOLD:
        r.append("playback")
    if (_f(p.get("p_max"), 0, 1, 0.0)) < MIN_P:
        r.append("weak")
    if p.get("set_aside") is True and not r:
        r.append("phone")
    return r


def _km(c1, c2):
    a, b = h3.cell_to_latlng(c1), h3.cell_to_latlng(c2)
    p1, p2, dl = math.radians(a[0]), math.radians(b[0]), math.radians(b[1] - a[1])
    x = math.sin((p2 - p1) / 2) ** 2 + math.cos(p1) * math.cos(p2) * math.sin(dl / 2) ** 2
    return 6371.0 * 2 * math.asin(math.sqrt(min(1.0, x)))


def _crowd(genus, t):
    """The same genus heard at the same minute across many far-apart areas: a broadcast, not mosquitoes."""
    rows = _db.execute("SELECT sid, i, account, cell7 FROM insect_passes WHERE genus=? AND t BETWEEN ? AND ? "
                       "AND reasons='[]'", (genus, t - CROWD_S, t + CROWD_S)).fetchall()
    accts = {r[2] for r in rows}
    cells = sorted({r[3] for r in rows})
    if len(accts) < CROWD_DEVICES or len(cells) < CROWD_CELLS:
        return []
    if not any(_km(a, b) > CROWD_KM for i, a in enumerate(cells) for b in cells[i + 1:]):
        return []
    return [(r[0], r[1]) for r in rows]


def add_report(body):
    p, pub, verified = _verify(body)
    cell = p.get("cell")
    if not (isinstance(cell, str) and h3.is_valid_cell(cell)):
        raise ValueError("bad cell")
    c7 = h3.cell_to_parent(cell, 7) if h3.get_resolution(cell) > 7 else cell
    if h3.get_resolution(c7) != 7:
        raise ValueError("cell must be res 7 or finer")
    sid = str(p.get("sid", ""))[:64]
    if not sid:
        raise ValueError("sid required")
    s = p.get("session") or {}
    start, end = int(s.get("start") or 0), int(s.get("end") or 0)
    now = int(time.time())
    if not (0 < start <= end <= now + 300) or end - start > MAX_MINUTES * 60:
        raise ValueError("bad session times")
    minutes = _f(s.get("minutes_listened"), 0, (end - start) / 60.0 + 1, 0.0)
    integrity = s.get("integrity") if s.get("integrity") in ("strong", "device", "basic", "none") else "none"
    index_ok = 1 if verified and integrity in INDEX_INTEGRITY and minutes > 0 else 0
    passes = (p.get("passes") or [])[:MAX_PASSES]
    rows, counted, aside = [], 0, 0
    for i, ps in enumerate(passes):
        t = int(ps.get("t") or 0)
        if not start - 60 <= t <= end + 60:
            continue
        mix = ps.get("species_mix") if isinstance(ps.get("species_mix"), dict) else {}
        mix = {str(k)[:60]: _f(v, 0, 1, 0.0) for k, v in list(mix.items())[:8]}
        top = max(mix, key=mix.get) if mix else str(ps.get("species", ""))[:60]
        g = GENUS.match(top)
        genus = g.group(0) if g else "unknown"
        reasons = judge(ps)
        ok = 0 if reasons else 1
        counted += ok
        aside += 1 - ok
        rows.append((sid, i, t, c7, p.get("account"), int(ps.get("windows") or 0), _f(ps.get("p_max"), 0, 1),
                     genus, json.dumps(mix, sort_keys=True), _f(ps.get("env_cv"), 0, 100),
                     _f(ps.get("playback_score"), 0, 1), 1 if ps.get("fingerprint_match") is True else 0,
                     1 if ps.get("set_aside") is True else 0, str(ps.get("reason", ""))[:20],
                     json.dumps(reasons), ok, weight(genus, t, c7) if ok else 0.0, None))
    held = 0
    with _lock:
        if _db.execute("SELECT 1 FROM insect_sessions WHERE sid=?", (sid,)).fetchone():
            return {"ok": True, "duplicate": True}
        _db.execute("INSERT INTO insect_sessions VALUES(?,?,?,?,?,?,?,?,?,?,?,?,?,?)",
                    (sid, p.get("account"), pub, verified, c7, start, end, minutes, 1 if s.get("still") is True else 0,
                     integrity, str(p.get("model", ""))[:64], now, index_ok, week_of(end)))
        _db.executemany("INSERT INTO insect_passes VALUES(?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?)", rows)
        for r in rows:
            if r[15]:
                for k in _crowd(r[7], r[2]):
                    n = _db.execute("UPDATE insect_passes SET counted=0, weight=0, held='broadcast' "
                                    "WHERE sid=? AND i=? AND held IS NULL", k).rowcount
                    held += n
        _db.commit()
    return {"ok": True, "passes": len(rows), "counted": counted, "set_aside": aside, "held": held,
            "index_ok": bool(index_ok)}


def _rates(c7, week, genus=None):
    """{account: weighted passes per hour} for index-eligible sessions in this area and week (optionally one genus)."""
    g = "" if genus is None else " AND p.genus=?"
    args = (c7, week) + ((genus,) if genus else ()) + (c7, week)
    rows = _db.execute(
        "SELECT s.account, SUM(s.minutes), (SELECT COALESCE(SUM(p.weight),0) FROM insect_passes p "
        "  JOIN insect_sessions s2 ON s2.sid=p.sid WHERE s2.account=s.account AND s2.cell7=? AND s2.week=? "
        "  AND s2.index_ok=1 AND p.counted=1" + g + ") "
        "FROM insect_sessions s WHERE s.cell7=? AND s.week=? AND s.index_ok=1 GROUP BY s.account",
        args).fetchall()
    return {a: (w / (m / 60.0)) for a, m, w in rows if m and m > 0}


def robust_z(rates):
    """Modified z-scores (Iglewicz & Hoaglin) of log(rate + 0.1). MAD=0 falls back to the mean absolute deviation."""
    if not rates:
        return {}
    x = {a: math.log(r + 0.1) for a, r in rates.items()}
    m = statistics.median(x.values())
    mad = statistics.median(abs(v - m) for v in x.values())
    if mad > 0:
        return {a: 0.6745 * (v - m) / mad for a, v in x.items()}
    mean_ad = statistics.mean(abs(v - m) for v in x.values())
    return {a: ((v - m) / (1.253314 * mean_ad) if mean_ad > 0 else 0.0) for a, v in x.items()}


def _prev_week(week):
    y, w = int(week[:4]), int(week[6:])
    d = datetime.date.fromisocalendar(y, w, 1) - datetime.timedelta(days=7)
    y2, w2, _ = d.isocalendar()
    return f"{y2}-W{w2:02d}"


def _index(c7, week, genus=None):
    """(devices, index or None, median, excluded) for one area-week."""
    now = _rates(c7, week, genus)
    if len(now) < MIN_DEVICES:
        return len(now), None, None, 0
    prev = _rates(c7, _prev_week(week), genus)
    zn, zp = robust_z(now), (robust_z(prev) if len(prev) >= MIN_DEVICES else {})
    keep = {a: r for a, r in now.items() if not (abs(zn.get(a, 0)) > OUTLIER_Z and abs(zp.get(a, 0)) > OUTLIER_Z)}
    return len(now), round(statistics.mean(keep.values()), 3), round(statistics.median(now.values()), 3), len(now) - len(keep)


GENERA = ("Aedes", "Culex", "Anopheles")


def area(c7, week=None):
    if not (isinstance(c7, str) and h3.is_valid_cell(c7) and h3.get_resolution(c7) == 7):
        raise ValueError("cell must be an H3 res-7 cell")
    week = week or week_of(int(time.time()))
    if not re.fullmatch(r"\d{4}-W\d{2}", week):
        raise ValueError("week must look like 2026-W46")
    with _lock:
        now, prev = _rates(c7, week), _rates(c7, _prev_week(week))
    out = {"cell": c7, "week": week, "devices": len(now), "pool_eligible": False,
           "ground_truth": None, "note": "pools need ground truth (trap photos or partner data) and Josh's decisions"}
    if len(now) < MIN_DEVICES:
        out.update(index=None, reason=f"fewer than {MIN_DEVICES} devices")
        return out
    med = statistics.median(now.values())
    zn = robust_z(now)
    zp = robust_z(prev) if len(prev) >= MIN_DEVICES else {}
    keep = {a: r for a, r in now.items() if not (abs(zn.get(a, 0)) > OUTLIER_Z and abs(zp.get(a, 0)) > OUTLIER_Z)}
    out.update(index=round(statistics.mean(keep.values()), 3), median=round(med, 3),
               devices_excluded=len(now) - len(keep), unit="mosquito passes per hour listened",
               outlier_rule=f"|modified z| > {OUTLIER_Z} on log rates, two weeks running")
    with _lock:
        out["genera"] = {g.lower(): _index(c7, week, g)[1] for g in GENERA}
        trend, w = [], week
        for _ in range(8):
            d, ix, _m, _x = _index(c7, w)
            trend.append({"week": w, "devices": d, "index": ix})
            w = _prev_week(w)
    out["trend"] = list(reversed(trend))
    out.update(reduction=None, reduction_method="BACI: needs an intervention start, >= 4 baseline weeks and "
               "matched control areas (not built)")
    return out


def verdict(sid):
    sid = str(sid)[:64]
    with _lock:
        s = _db.execute("SELECT index_ok, integrity, verified FROM insect_sessions WHERE sid=?", (sid,)).fetchone()
        if not s:
            raise LookupError("no such session")
        rows = _db.execute("SELECT counted, held, reasons FROM insect_passes WHERE sid=?", (sid,)).fetchall()
    why = {}
    for c, h, r in rows:
        for x in ([h] if h else []) + ([] if c else json.loads(r or "[]")):
            why[x] = why.get(x, 0) + 1
    return {"sid": sid, "passes": len(rows), "counted": sum(1 for r in rows if r[0]),
            "held": sum(1 for r in rows if r[1]), "set_aside": sum(1 for r in rows if not r[0] and not r[1]),
            "index_ok": bool(s[0]), "reasons": why,
            "session_note": None if s[0] else ("signature not verified yet" if not s[2] else
                                               f"integrity '{s[1]}' does not count toward the area index")}


def mine(body):
    p, _pub, verified = _verify(body)
    if p.get("kind") != "insects_mine" or not verified:
        raise ValueError('kind "insects_mine", signed by the account\'s posting key or a linked seat')
    if abs(int(p.get("ts", 0)) - time.time()) > 600:
        raise ValueError("stale request")
    week = p.get("week") or week_of(int(time.time()))
    with _lock:
        sids = [r[0] for r in _db.execute("SELECT sid FROM insect_sessions WHERE account=? AND week=?", (p["account"], week))]
    sessions = [verdict(s) for s in sids]
    return {"account": p["account"], "week": week,
            "sessions_counted": sum(1 for s in sessions if s["index_ok"]),
            "sessions_held": sum(1 for s in sessions if not s["index_ok"]), "sessions": sessions}


def health():
    with _lock:
        s = _db.execute("SELECT COUNT(*), COALESCE(SUM(minutes),0) FROM insect_sessions").fetchone()
        p = _db.execute("SELECT COUNT(*), COALESCE(SUM(counted),0), COALESCE(SUM(held IS NOT NULL),0) FROM insect_passes").fetchone()
    return {"ok": True, "sessions": s[0], "hours": round(s[1] / 60.0, 1), "passes": p[0], "counted": p[1], "held": p[2],
            "playback_live": PLAYBACK_LIVE}
