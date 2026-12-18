"""Observation ledger derived from indexer records; no chain or reward decisions.

Unknown status is the string "unknown"; unknown reason, weight and device mode are NULL.
First and freshness summaries include only sightings the indexer marks public.
"""
import hashlib, json, os, re, sqlite3, sys, time

import h3

STATUSES = ("accepted", "held", "unknown")

# Every observation type in the unified-observations doc, with a plain description.
OBS_TYPES = {
    "pressure": "atmospheric pressure (barometer)",
    "temp_humidity": "temperature and humidity",
    "cell_coverage": "cell signal coverage (RSRP and radio)",
    "wifi_env": "Wi-Fi environment (AP count, channels)",
    "ble_density": "Bluetooth device density",
    "subghz": "sub-GHz radio activity",
    "lora": "LoRa / mesh packets",
    "aircraft": "aircraft (ADS-B)",
    "birds_noise": "bird song and other nature audio",
    "outage_signal": "network outage signal",
    "foot_traffic": "people and vehicle traffic",
    "presence": "device presence",
}

# Stable, plain reason codes. Never rename one: games and buyers read them.
REASON_CODES = {"known-recording": "matched reference recording", "playback": "playback review", "broadcast": "broadcast review"}

# Metric name prefix -> observation type, first match wins. Anything else is presence.
METRIC_OBS = (
    ("cell.", "cell_coverage"), ("signal.", "cell_coverage"), ("rsrp", "cell_coverage"),
    ("wifi.", "wifi_env"), ("ap.", "wifi_env"),
    ("ble.", "ble_density"),
    ("crowd.", "foot_traffic"), ("foot.", "foot_traffic"),
    ("pressure.", "pressure"), ("baro.", "pressure"),
    ("temp.", "temp_humidity"), ("humidity.", "temp_humidity"), ("hygro.", "temp_humidity"),
    ("noise.", "birds_noise"), ("birds.", "birds_noise"), ("audio.", "birds_noise"),
    ("subghz.", "subghz"), ("ir.", "subghz"), ("rf.", "subghz"),
    ("lora.", "lora"), ("mesh.", "lora"),
    ("aircraft.", "aircraft"), ("adsb.", "aircraft"),
    ("outage.", "outage_signal"),
    ("presence.", "presence"), ("motion.", "presence"),
)
SENSOR_OBS = {"subghz": "subghz", "wifi": "wifi_env", "tags": "ble_density", "ir": "presence"}
SENSOR_ID = re.compile(r"^flipper-([0-9a-f]{16})-(subghz|wifi|tags|ir)$")

# Freshness window per type: (seconds, by). by "hour_of_week" means the window applies to the same
# weekday+hour slot (crowd and noise are expected at their own times of day). Start values from the
# order; tune with set_freshness(), they live in obs_params.
FRESH_DEFAULTS = {
    "cell_coverage": (7 * 86400, None),      # signal
    "wifi_env": (7 * 86400, None),           # Wi-Fi
    "foot_traffic": (86400, "hour_of_week"),  # crowd
    "ble_density": (86400, "hour_of_week"),  # crowd (BLE estimate)
    "pressure": (3600, None),
    "birds_noise": (7 * 86400, "hour_of_week"),  # noise
    "lora": (86400, None),                   # mesh
    "subghz": (86400, None),
    "temp_humidity": (3600, None),
    "aircraft": (86400, None),
    "outage_signal": (86400, None),
    "presence": (86400, None),
}
# The names the order uses map onto the observation types.
FRESH_ALIASES = {"signal": ["cell_coverage"], "wifi": ["wifi_env"], "crowd": ["foot_traffic", "ble_density"],
                 "pressure": ["pressure"], "noise": ["birds_noise"], "mesh": ["lora", "subghz"]}

FRESH_SLOT_HOLD_S = 8 * 86400
BATCH = 2000

_db = _lock = _same_owner = None


class _NoLock:
    def __enter__(self):
        return self

    def __exit__(self, *a):
        return False


def init(db, lock=None, same_owner=None):
    """Wire the ledger to the indexer's connection. same_owner(a, b) groups accounts of one person.
    lock must be re-entrant (the indexer's RLock): sync() holds it while it recomputes freshness."""
    global _db, _lock, _same_owner
    _db, _lock = db, (lock or _NoLock())
    _same_owner = same_owner or (lambda a, b: a == b)
    db.executescript("""
    CREATE TABLE IF NOT EXISTS obs_verdict(
      record_id TEXT PRIMARY KEY, source TEXT NOT NULL, account TEXT, device TEXT,
      obs_type TEXT NOT NULL, cell TEXT, res INTEGER, window INTEGER,
      status TEXT NOT NULL, reason TEXT, weight REAL, loc_conf REAL,
      decided_at INTEGER NOT NULL, first_reporter INTEGER NOT NULL DEFAULT 0,
      device_mode TEXT, corroboration INTEGER,
      detail TEXT, content TEXT, updated INTEGER NOT NULL);
    CREATE INDEX IF NOT EXISTS ov_cell ON obs_verdict(cell, obs_type, window);
    CREATE INDEX IF NOT EXISTS ov_acct ON obs_verdict(account, obs_type, window);
    CREATE INDEX IF NOT EXISTS ov_content ON obs_verdict(content);
    CREATE INDEX IF NOT EXISTS ov_status ON obs_verdict(status, obs_type);
    CREATE TABLE IF NOT EXISTS obs_first(cell TEXT, window INTEGER, obs_type TEXT, record_id TEXT,
      account TEXT, decided_at INTEGER, PRIMARY KEY(cell, window, obs_type));
    CREATE TABLE IF NOT EXISTS obs_fresh(cell TEXT, obs_type TEXT, last_accepted INTEGER, devices INTEGER,
      state TEXT, age_s INTEGER, wanted TEXT, updated INTEGER, PRIMARY KEY(cell, obs_type));
    CREATE TABLE IF NOT EXISTS obs_params(key TEXT PRIMARY KEY, value TEXT);
    CREATE TABLE IF NOT EXISTS obs_cursor(source TEXT PRIMARY KEY, last_rowid INTEGER);
    CREATE TABLE IF NOT EXISTS obs_meta(k TEXT PRIMARY KEY, v TEXT);
    """)
    for t, (s, by) in FRESH_DEFAULTS.items():
        _db.execute("INSERT OR IGNORE INTO obs_params VALUES(?,?)", (t, json.dumps({"seconds": s, "by": by})))
    _db.execute("INSERT OR IGNORE INTO obs_meta VALUES('started', ?)", (str(int(time.time())),))
    _db.commit()


# ── freshness parameters ───────────────────────────────────────────────────────────────
def _param(obs_type):
    r = _db.execute("SELECT value FROM obs_params WHERE key=?", (obs_type,)).fetchone()
    if r:
        try:
            v = json.loads(r[0])
            if isinstance(v, dict) and int(v.get("seconds", 0)) > 0:
                return int(v["seconds"]), v.get("by")
        except (ValueError, TypeError):
            pass
    s, by = FRESH_DEFAULTS.get(obs_type, (86400, None))
    return s, by


def params():
    return {t: {"seconds": _param(t)[0], "by": _param(t)[1]} for t in OBS_TYPES}


def set_freshness(name, seconds, by=None):
    """Tune a freshness window without code. name is an observation type or one of the order's words
    (signal, wifi, crowd, pressure, noise, mesh). by: None or "hour_of_week"."""
    targets = FRESH_ALIASES.get(name, [name])
    if any(t not in OBS_TYPES for t in targets):
        raise ValueError("unknown observation type: %s" % name)
    if by not in (None, "hour_of_week"):
        raise ValueError('by must be None or "hour_of_week"')
    if int(seconds) <= 0:
        raise ValueError("seconds must be positive")
    with _lock:
        for t in targets:
            _db.execute("INSERT OR REPLACE INTO obs_params VALUES(?,?)",
                        (t, json.dumps({"seconds": int(seconds), "by": by})))
        _db.commit()
    return {t: {"seconds": int(seconds), "by": by} for t in targets}

# ── small helpers ──────────────────────────────────────────────────────────────────────
def res9(cell):
    """The ledger keeps a place at res 9 at most; a coarser cell (home, a gateway's res 7) stays as it is."""
    if not cell or not h3.is_valid_cell(cell):
        return None
    r = h3.get_resolution(cell)
    return h3.cell_to_parent(cell, 9) if r > 9 else cell


def _slot(t, by):
    g = time.gmtime(int(t))
    return (g.tm_wday * 24 + g.tm_hour) if by == "hour_of_week" else g.tm_hour


def obs_of_metric(name):
    k = str(name).lower()
    for prefix, t in METRIC_OBS:
        if k.startswith(prefix):
            return t
    return "presence"


def bird_weight(conf_q8):
    return 25.0 * int(conf_q8) / 255.0


_mode_cache = {}


def _mode(account, device):
    """The mode the device last reported (carried|docked|fixed)."""
    if not device:
        return None
    key = (account, device)
    if key in _mode_cache:
        return _mode_cache[key]
    try:
        r = _db.execute("SELECT payload FROM device_latest WHERE account=? AND device=?",
                        (account, device)).fetchone()
    except sqlite3.OperationalError:      # the indexer has not created the device table yet (CLI on a fresh DB)
        _mode_cache[key] = None
        return None
    if not r:
        _mode_cache[key] = None
        return None
    try:
        p = json.loads(r[0])
    except (ValueError, TypeError):
        _mode_cache[key] = None
        return None
    m = p.get("device_mode") or p.get("mode")
    m = m if m in ("carried", "docked", "fixed") else None
    _mode_cache[key] = m
    return m


# ── source rows -> candidates (the indexer's three observation streams) ──────────────────
def _sighting_verdict(verified, hold):
    if verified in (1, 4):
        return "accepted", None
    if verified in (0, 2, 3, 5):
        return "held", hold if hold in REASON_CODES else None
    return "unknown", None


def _sighting_candidates(r):
    _rowid, sid, window, cell, res, latin, conf, acct, pub, received, ver, source, tier, station, level, hold = r
    status, reason = _sighting_verdict(ver, hold)
    dev = (pub or "")[:16] or None
    weight = bird_weight(conf) if conf is not None and 0 <= conf <= 255 else None
    return [_candidate("sightings", sid, acct, dev, "birds_noise", cell, window, status, reason,
                       weight, None, received, latin, _mode(acct, dev))]


def _coverage_candidates(r):
    _rowid, cell, window, acct, dev, verified, metrics, received = r
    try:
        m = json.loads(metrics) if isinstance(metrics, str) else dict(metrics or {})
        if not isinstance(m, dict):
            return []
    except (ValueError, TypeError):
        return []
    groups = {}
    for k, v in m.items():
        groups.setdefault(obs_of_metric(k), {})[k] = v
    return [_candidate("coverage", f"coverage:{cell}:{window}:{dev}:{t}", acct, dev, t, cell, window,
                       "unknown", None, None, None, received,
                       json.dumps(sub, sort_keys=True, separators=(",", ":")), _mode(acct, dev))
            for t, sub in groups.items()]


def _frame_candidates(r):
    _rowid, batch, sensor_id, owner, count, stype, t_min, chain_ok, received, cell, heard = r
    m = SENSOR_ID.match(str(sensor_id or ""))
    if not m:
        return []
    dev = m.group(1)
    return [_candidate("frames", "frame:" + str(batch), owner, dev, SENSOR_OBS[m.group(2)], cell,
                       int(t_min or 0) * 60 // 900, "unknown", None, None, None, received,
                       "%s:%s" % (stype, count), _mode(owner, dev))]


def _fetch(source, after, limit):
    if source == "sightings":
        rows = _db.execute(SIGHTING_SQL + " WHERE rowid>? ORDER BY rowid LIMIT ?", (after, limit)).fetchall()
        return rows, _sighting_candidates
    if source == "coverage":
        rows = _db.execute(
            "SELECT rowid, cell, window, account, device, verified, metrics, received FROM coverage"
            " WHERE rowid>? ORDER BY rowid LIMIT ?", (after, limit)).fetchall()
        return rows, _coverage_candidates
    if source == "frames":
        rows = _db.execute(
            "SELECT f.rowid, f.batch_hash, f.sensor_id, f.owner, f.reading_count, f.sensor_type, f.first_t_min,"
            " f.chain_ok, f.received, (SELECT MIN(h.cell) FROM flipper_heard h WHERE h.batch_hash=f.batch_hash),"
            " (SELECT MAX(h.gw_verified) FROM flipper_heard h WHERE h.batch_hash=f.batch_hash)"
            " FROM flipper_frames f WHERE f.rowid>? ORDER BY f.rowid LIMIT ?", (after, limit)).fetchall()
        return rows, _frame_candidates
    raise ValueError("unknown source: %s" % source)


def _source_exists(source):
    t = {"sightings": "sightings", "coverage": "coverage", "frames": "flipper_frames"}[source]
    return _db.execute("SELECT 1 FROM sqlite_master WHERE type='table' AND name=?", (t,)).fetchone() is not None


SIGHTING_SQL = ("SELECT rowid, sid, window, cell, res, latin, conf_q8, account, lower(pub), received, verified, source,"
                " tier, station, COALESCE(level,'species'), hold FROM sightings")

# Recent sightings whose stored verdict no longer matches what Hone would say now (a release, a seat binding,
# a rare confirmation, the posting-key table catching up). Cheap enough to run on every pass: in the common
# case the LEFT JOIN returns no rows.
CHANGED_SIGHTING_SQL = (
    "SELECT s.rowid, s.sid, s.window, s.cell, s.res, s.latin, s.conf_q8, s.account, lower(s.pub), s.received,"
    " s.verified, s.source, s.tier, s.station, COALESCE(s.level,'species'), s.hold FROM sightings s"
    " WHERE s.rowid > ? AND s.received >= ?")

def _content(source, account, device, obs_type, cell, window, detail):
    raw = json.dumps([source, account, device, obs_type, cell, int(window or 0), detail],
                     sort_keys=True, separators=(",", ":"))
    return hashlib.sha256(raw.encode()).hexdigest()


def _cursor(source):
    r = _db.execute("SELECT last_rowid FROM obs_cursor WHERE source=?", (source,)).fetchone()
    return int(r[0]) if r else 0


def _set_cursor(source, rowid):
    _db.execute("INSERT OR REPLACE INTO obs_cursor VALUES(?,?)", (source, int(rowid)))


def _meta(k, default=None):
    r = _db.execute("SELECT v FROM obs_meta WHERE k=?", (k,)).fetchone()
    return r[0] if r else default


def _meta_set(k, v):
    _db.execute("INSERT OR REPLACE INTO obs_meta VALUES(?,?)", (k, str(v)))


def _candidate(source, record_id, account, device, obs_type, cell, window, status, reason, weight,
               loc_conf, decided_at, detail, device_mode):
    return {"source": source, "record_id": str(record_id), "account": account, "device": device or None,
            "obs_type": obs_type, "cell": res9(cell),
            "res": h3.get_resolution(cell) if cell and h3.is_valid_cell(cell) else None,
            "window": int(window), "status": status, "reason": reason, "weight": None if weight is None else float(weight),
            "loc_conf": None if loc_conf is None else round(float(loc_conf), 3),
            "decided_at": int(decided_at), "detail": detail, "device_mode": device_mode,
            "content": _content(source, account, device, obs_type, res9(cell), window, detail)}


# ── verdict rules (bookkeeping: plain, stable, no reward is decided here) ───────────────

def _write(c, now, state):
    prev = _db.execute("SELECT status, decided_at FROM obs_verdict WHERE record_id=?",
                       (c["record_id"],)).fetchone()
    decided = c["decided_at"] if not prev else (int(prev[1]) if prev[0] == c["status"] else int(now))
    weight = c["weight"]
    _db.execute("INSERT OR REPLACE INTO obs_verdict(record_id, source, account, device, obs_type, cell, res, window,"
                " status, reason, weight, loc_conf, decided_at, first_reporter, device_mode, corroboration, detail,"
                " content, updated) VALUES(?,?,?,?,?,?,?,?,?,?,?,?,?,0,?,NULL,?,?,?)",
                (c["record_id"], c["source"], c["account"], c["device"], c["obs_type"], c["cell"], c["res"],
                 c["window"], c["status"], c["reason"], weight, c["loc_conf"], decided, c["device_mode"],
                 c["detail"], c["content"], int(now)))
    state["keys"].add((c["cell"], c["window"], c["obs_type"]))
    state["cells"].add((c["cell"], c["obs_type"]))


def _fix_first(state):
    """One first reporter per (cell, window, type). Ties: earliest decided-at, then the lowest record id."""
    for cell, window, obs_type in state["keys"]:
        rows = _db.execute("SELECT record_id, account, decided_at FROM obs_verdict WHERE cell=? AND window=?"
                           " AND obs_type=? AND status='accepted' ORDER BY decided_at, record_id",
                           (cell, window, obs_type)).fetchall()
        _db.execute("UPDATE obs_verdict SET first_reporter=0 WHERE cell=? AND window=? AND obs_type=?"
                    " AND first_reporter<>0", (cell, window, obs_type))
        if not rows:
            _db.execute("DELETE FROM obs_first WHERE cell=? AND window=? AND obs_type=?", (cell, window, obs_type))
            continue
        rid, acct, at = rows[0]
        _db.execute("UPDATE obs_verdict SET first_reporter=1 WHERE record_id=?", (rid,))
        _db.execute("INSERT OR REPLACE INTO obs_first VALUES(?,?,?,?,?,?)", (cell, window, obs_type, rid, acct, at))


# ── freshness per cell and type ────────────────────────────────────────────────────────
def _fresh_row(cell, obs_type, now):
    seconds, by = _param(obs_type)
    rows = _db.execute("SELECT device, account, decided_at FROM obs_verdict WHERE cell=? AND obs_type=?"
                       " AND status='accepted'", (cell, obs_type)).fetchall()
    if not rows:
        return (cell, obs_type, None, 0, "never", None, json.dumps(["no_data"]), now)
    last = max(int(r[2]) for r in rows)
    age = max(0, int(now) - last)
    recent = [r for r in rows if now - int(r[2]) <= seconds]
    if by == "hour_of_week":
        slot = _slot(now, by)
        in_slot = [r for r in rows if _slot(r[2], by) == slot and now - int(r[2]) <= FRESH_SLOT_HOLD_S]
        recent = [r for r in in_slot if now - int(r[2]) <= seconds]
    devices = len({(r[0] or r[1]) for r in recent})
    state = "fresh" if recent else "stale"
    wanted = []
    if state == "stale":
        wanted.append("stale_age")
    if devices < 2:
        wanted.append("no_recent_devices")
    return (cell, obs_type, last, devices, state, age, json.dumps(wanted), now)


def refresh_fresh(cells=None, now=None):
    """Recompute freshness for the given (cell, type) pairs, or for every pair seen in the ledger."""
    now = int(now or time.time())
    if cells is None:
        cells = {(c, t) for c, t in _db.execute("SELECT DISTINCT cell, obs_type FROM obs_verdict").fetchall() if c}
    with _lock:
        for cell, obs_type in cells:
            if cell:
                _db.execute("INSERT OR REPLACE INTO obs_fresh VALUES(?,?,?,?,?,?,?,?)",
                            _fresh_row(cell, obs_type, now))
        _db.commit()
    return len(cells)


def freshness(cell=None, obs_type=None):
    sql, args = "SELECT cell, obs_type, last_accepted, devices, state, age_s, wanted, updated FROM obs_fresh", []
    where = []
    if cell:
        where.append("cell=?"); args.append(cell)
    if obs_type:
        where.append("obs_type=?"); args.append(obs_type)
    if where:
        sql += " WHERE " + " AND ".join(where)
    return [{"cell": r[0], "obs_type": r[1], "last_accepted": r[2], "devices": r[3], "state": r[4],
             "age_s": r[5], "wanted": json.loads(r[6] or "[]"), "freshness_s": _param(r[1])[0],
             "by": _param(r[1])[1]} for r in _db.execute(sql + " ORDER BY cell, obs_type", args).fetchall()]



# ── sync: backfill and live fill, one code path ────────────────────────────────────────



def _sync_source(source, full, now, state):
    if not _source_exists(source):
        return {"rows": 0, "records": 0, "skipped": True}
    after = 0 if full else _cursor(source)
    rows_in = records = 0
    while True:
        rows, to_candidates = _fetch(source, after, BATCH)
        if not rows:
            break
        for r in rows:
            rows_in += 1
            for c in to_candidates(r):
                _write(c, now, state)
                records += 1
        after = int(rows[-1][0])
        _set_cursor(source, after)
        _db.commit()
    if source == "sightings" and not full:
        # Re-read sightings, including old releases and confirmations; their rowid does not change.
        rowid, since = 0, 0
        while True:
            rows = _db.execute(CHANGED_SIGHTING_SQL + " ORDER BY s.rowid LIMIT ?",
                               (rowid, since, BATCH)).fetchall()
            if not rows:
                break
            for r in rows:
                for c in _sighting_candidates(r):
                    _write(c, now, state)
                    records += 1
            rowid = int(rows[-1][0])
            _db.commit()
    return {"rows": rows_in, "records": records}


def sync(full=False, now=None, sources=None, refresh=True):
    """Bring the ledger up to date. full=True (or the first ever run) is the backfill: every stored record.
    Otherwise only rows the cursors have not seen. Idempotent; verdict changes re-stamp decided_at."""
    if _db is None:
        raise RuntimeError("hone_ledger.init() has not been called")
    now = int(now or time.time())
    full = bool(full) or not _meta("backfilled")
    state = {"keys": set(), "cells": set()}
    _mode_cache.clear()      # modes are read fresh once per pass
    out = {"full": full, "sources": {}}
    with _lock:
        for source in (sources or ("sightings", "coverage", "frames")):
            out["sources"][source] = _sync_source(source, full, now, state)
        _fix_first(state)
        if refresh:
            refresh_fresh(state["cells"], now=now)
        out["records"] = sum(v.get("records", 0) for v in out["sources"].values())
        _meta_set("last_sync", now)
        if full:
            _meta_set("backfilled", now)
        _db.commit()
    return out


def run_backfill(now=None):
    """Backfill from every stored record and rebuild all freshness rows."""
    out = sync(full=True, now=now)
    out["freshness_rows"] = refresh_fresh(now=now)
    return out


def _loop(interval=60):
    while True:
        try:
            sync()
        except Exception as e:      # a sync must never take the indexer down
            sys.stderr.write("ledger sync: %s\n" % str(e)[:160])
        time.sleep(interval)


def start(interval=60):
    """Start the background fill. The first pass is the backfill."""
    import threading
    threading.Thread(target=_loop, args=(interval,), name="obs-ledger", daemon=True).start()


# ── reads (internal; partner reads are phase 2) ────────────────────────────────────────
def verdicts(account=None, obs_type=None, status=None, cell=None, since=0, limit=500):
    sql = ("SELECT record_id, source, account, device, obs_type, cell, res, window, status, reason, weight,"
           " loc_conf, decided_at, first_reporter, device_mode, corroboration FROM obs_verdict")
    where, args = [], []
    for col, val in (("account", account), ("obs_type", obs_type), ("status", status), ("cell", cell)):
        if val is not None:
            where.append(col + "=?"); args.append(val)
    if since:
        where.append("decided_at>=?"); args.append(int(since))
    if where:
        sql += " WHERE " + " AND ".join(where)
    sql += " ORDER BY decided_at DESC, record_id LIMIT ?"
    args.append(max(1, min(int(limit), 5000)))
    cols = ("record_id", "source", "account", "device", "obs_type", "cell", "res", "window", "status", "reason",
            "weight", "loc_conf", "decided_at", "first_reporter", "device_mode", "corroboration")
    out = []
    for r in _db.execute(sql, args).fetchall():
        d = dict(zip(cols, r))
        d["first_reporter"] = bool(d["first_reporter"])
        out.append(d)
    return out


def first_of(cell, window, obs_type):
    r = _db.execute("SELECT record_id, account, decided_at FROM obs_first WHERE cell=? AND window=? AND obs_type=?",
                    (cell, int(window), obs_type)).fetchone()
    return None if not r else {"record_id": r[0], "account": r[1], "decided_at": r[2]}


def status():
    counts = {}
    for obs_type, st, n in _db.execute("SELECT obs_type, status, COUNT(*) FROM obs_verdict"
                                       " GROUP BY obs_type, status").fetchall():
        counts.setdefault(obs_type, {})[st] = n
    reasons = dict(_db.execute("SELECT COALESCE(reason,'(none)'), COUNT(*) FROM obs_verdict GROUP BY reason").fetchall())
    return {"records": _db.execute("SELECT COUNT(*) FROM obs_verdict").fetchone()[0],
            "by_type_status": counts, "by_reason": reasons,
            "first_reporters": _db.execute("SELECT COUNT(*) FROM obs_verdict WHERE first_reporter=1").fetchone()[0],
            "fresh_cells": _db.execute("SELECT COUNT(*) FROM obs_fresh WHERE state='fresh'").fetchone()[0],
            "stale_cells": _db.execute("SELECT COUNT(*) FROM obs_fresh WHERE state='stale'").fetchone()[0],
            "never_cells": _db.execute("SELECT COUNT(*) FROM obs_fresh WHERE state='never'").fetchone()[0],
            "backfilled": _meta("backfilled"), "last_sync": _meta("last_sync"),
            "reason_codes": REASON_CODES, "observation_types": OBS_TYPES, "freshness": params()}


# ── CLI: backfill and report ───────────────────────────────────────────────────────────
def _connect(data_dir):
    os.makedirs(os.path.join(data_dir, "photos"), exist_ok=True)
    db = sqlite3.connect(os.path.join(data_dir, "birds.db"), check_same_thread=False)
    db.execute("PRAGMA journal_mode=WAL")
    return db


if __name__ == "__main__":
    data = os.environ.get("HONE_BIRDS_DATA", "/var/lib/hone-birds")
    conn = _connect(data)
    init(conn)
    if "--verify" in sys.argv:
        print(json.dumps(status(), indent=2, sort_keys=True))
    else:
        out = run_backfill()
        print(json.dumps({"backfill": out, "status": status()}, indent=2, sort_keys=True))
