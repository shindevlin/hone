"""Observation ledger (game-data phase 1): keep Hone's verdicts, firsts, modes, freshness, corroboration.

Games are GUIs over Hone. This module starts *recording* what any game or data buyer needs, for every
observation type in the unified-observations design (pressure, temp_humidity, cell_coverage, wifi_env,
ble_density, subghz, lora, aircraft, birds_noise, outage_signal, foot_traffic, presence):
exactly as the indexer already receives them. It is bookkeeping only.

Nothing here changes consensus, a reward amount or what a record earns. `weight` is the usefulness
weight Hone already applies to the record (0 when the record is held or rejected, because held rows
earn nothing today):
  - a bird sighting: 25 x conf_q8/255, the same per-row strength /api/v1/birds/heard-days reports;
  - a coverage report: the chain's COVERAGE_SCORE_SIGNAL (100) or COVERAGE_SCORE_DEAD_SPOT (300),
    x1.5 when COVERAGE_CORROBORATION_MIN_REPORTERS (3) distinct owners' devices agree;
  - a Flipper batch: the chain's sensor_score(reading_count, sensor_type).

Tables (filled live from the running node, and backfilled from what is already stored):
  obs_verdict   one row per record: id, owner, device, type, cell (res 9; res 7 near home), window,
                status (accepted|held|rejected), reason code, weight, location confidence, decided-at,
                first_reporter flag, device mode (carried|docked|fixed), corroboration.
  obs_first     which accepted record was first for a (cell, window, type); ties are broken by the
                earliest decided-at, then the lowest record id (stable across replays).
  obs_fresh     per cell and type: newest accepted record, distinct devices in the type's window,
                state (fresh|stale|never) and what it wants (stale_age, no_recent_devices, no_data).
  obs_params    the freshness window of each type as a Hone parameter, tunable without code.

Privacy is unchanged: cells are res 9 at most (res 7 at home / for coarse sources), devices are only
the short id the indexer already stores, no accounts, keys or network names leave this module.

CLI:  HONE_BIRDS_DATA=<dir> python3 hone_ledger.py            backfill + report
      HONE_BIRDS_DATA=<dir> python3 hone_ledger.py --verify   print the tables' counts
"""
import hashlib, json, math, os, re, sqlite3, sys, time

import h3

STATUSES = ("accepted", "held", "rejected")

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
REASON_CODES = {
    "duplicate": "the same observation was already recorded",
    "out_of_range": "not recorded in this region (GBIF range)",
    "location_confidence_too_low": "the place is too coarse to use",
    "teleport": "the device moved impossibly far in too little time",
    "replay": "an old observation was sent again under a new id",
    "late": "arrived after the cell-window closed (still counted)",
    "not_novel": "the same owner already reported this from another device in this window",
    "device_unlinked": "the signing device is not linked to the account yet",
    "unverified_device": "the chain does not know this sensor as the owner's",
    "playback": "a speaker was heard in the recording",
    "broadcast": "the same sound from many places at once (probably a broadcast)",
    "known_recording": "matches a known reference recording",
    "rare_unconfirmed": "unlikely here; waiting for another listener or a photo",
    "review": "held for a Hone review",
}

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

COVERAGE_SIGNAL, COVERAGE_DEAD_SPOT = 100.0, 300.0
COVERAGE_MIN_REPORTERS, COVERAGE_BONUS_BPS = 3, 15_000
LOCATION_MIN = 0.5
LATE_S = 7 * 86400          # a record that arrives later than this is accepted with reason "late"
REPLAY_S = 86400            # the same content re-sent this long after its first copy is a replay
TELEPORT_WINDOWS = 2        # +-30 min
TELEPORT_KM = 50.0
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
      status TEXT NOT NULL, reason TEXT, weight REAL NOT NULL DEFAULT 0, loc_conf REAL,
      decided_at INTEGER NOT NULL, first_reporter INTEGER NOT NULL DEFAULT 0,
      device_mode TEXT, corroboration INTEGER NOT NULL DEFAULT 0,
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
def km(c1, c2):
    a, b = h3.cell_to_latlng(c1), h3.cell_to_latlng(c2)
    p1, p2, dl = math.radians(a[0]), math.radians(b[0]), math.radians(b[1] - a[1])
    x = math.sin((p2 - p1) / 2) ** 2 + math.cos(p1) * math.cos(p2) * math.sin(dl / 2) ** 2
    return 6371.0 * 2 * math.asin(math.sqrt(min(1.0, x)))


def res9(cell):
    """The ledger keeps a place at res 9 at most; a coarser cell (home, a gateway's res 7) stays as it is."""
    if not cell or not h3.is_valid_cell(cell):
        return None
    r = h3.get_resolution(cell)
    return h3.cell_to_parent(cell, 9) if r > 9 else cell


def _slot(t, by):
    g = time.gmtime(int(t))
    return (g.tm_wday * 24 + g.tm_hour) if by == "hour_of_week" else g.tm_hour


def _isqrt(n):
    return math.isqrt(int(n)) if int(n) > 0 else 0


def sensor_score(reading_count, sensor_type):
    """The chain's per-commit sensor score (hone-node hone-types emission.rs sensor_score)."""
    n = max(0, int(reading_count))
    if sensor_type == "continuous":
        return _isqrt(n * 100)
    if sensor_type == "event":
        return min(n, 20) * 100
    if sensor_type == "sampled":
        return min(n, 60) * 30 + min(max(n - 60, 0), 940) * 5
    if sensor_type == "pulse":
        return 0 if n == 0 else 200 + min(max(n - 1, 0), 10) * 10
    return _isqrt(n * 10)


def obs_of_metric(name):
    k = str(name).lower()
    for prefix, t in METRIC_OBS:
        if k.startswith(prefix):
            return t
    return "presence"


def bird_weight(conf_q8):
    return round(25.0 * max(0, min(255, int(conf_q8 or 0))) / 255.0, 2)


def coverage_weight(dead, corroboration):
    base = COVERAGE_DEAD_SPOT if dead else COVERAGE_SIGNAL
    if int(corroboration) + 1 >= COVERAGE_MIN_REPORTERS:
        base = base * COVERAGE_BONUS_BPS / 10_000.0
    return round(base, 2)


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
def _sighting_loc_conf(cell, res, tier, station):
    if not cell:
        return 0.0
    if station:
        return 1.0
    base = {"A": 1.0, "B": 0.8, "C": 0.5}.get(tier, 0.7)
    r = res or h3.get_resolution(cell)
    factor = 1.0 if r >= 9 else (0.8 if r == 8 else (0.6 if r == 7 else 0.4))
    return base * factor


def _sighting_verdict(verified, hold):
    if verified in (1, 4, 6):
        return "accepted", None
    if verified == 0:
        return "held", "device_unlinked"
    if verified == 3:
        return "held", "rare_unconfirmed"
    if verified == 5:
        return "held", {"playback": "playback", "broadcast": "broadcast"}.get(hold or "", "review")
    if verified == 2:
        return "rejected", "known_recording" if hold == "known-recording" else "out_of_range"
    return "held", "review"


def _sighting_candidates(r):
    _rowid, sid, window, cell, res, latin, conf, acct, pub, received, ver, source, tier, station, level, hold = r
    status, reason = _sighting_verdict(ver, hold)
    dev = (pub or "")[:16] or None
    mode = "fixed" if station else (_mode(acct, dev) or "carried")
    return [_candidate("sightings", sid, acct, dev, "birds_noise", cell, window, status, reason,
                       bird_weight(conf) if status == "accepted" else 0.0, _sighting_loc_conf(cell, res, tier, station),
                       received, latin, mode)]


def _coverage_dead(metrics):
    for k, v in metrics.items():
        kl = str(k).lower()
        if "dead" in kl and v:
            return True
        if ("rsrp" in kl or "dbm" in kl or "signal" in kl) and isinstance(v, int) and v < -120:
            return True
    return False


def _coverage_candidates(r):
    _rowid, cell, window, acct, dev, verified, metrics, received = r
    try:
        m = json.loads(metrics) if isinstance(metrics, str) else dict(metrics or {})
    except (ValueError, TypeError):
        return []
    groups = {}
    for k, v in m.items():
        groups.setdefault(obs_of_metric(k), {})[k] = v
    rres = h3.get_resolution(cell) if cell and h3.is_valid_cell(cell) else None
    loc = 0.9 if (rres or 0) >= 9 else (0.7 if rres == 8 else (0.6 if rres == 7 else 0.4))
    status = "accepted" if verified else "held"
    mode = _mode(acct, dev) or "carried"
    out = []
    for t, sub in groups.items():
        dead = _coverage_dead(sub)
        detail = json.dumps({"metrics": sub, "dead": dead}, sort_keys=True, separators=(",", ":"))
        out.append(_candidate("coverage", f"coverage:{cell}:{window}:{dev}:{t}", acct, dev, t, cell, window,
                              status, None if status == "accepted" else "device_unlinked",
                              coverage_weight(dead, 0) if status == "accepted" else 0.0, loc, received, detail, mode))
    return out


def _frame_candidates(r):
    _rowid, batch, sensor_id, owner, count, stype, t_min, chain_ok, received, cell, heard = r
    m = SENSOR_ID.match(str(sensor_id or ""))
    if not m:
        return []
    dev = m.group(1)
    obs_type = SENSOR_OBS[m.group(2)]
    window = int(t_min or 0) * 60 // 900
    if not heard:
        status, reason = "held", "device_unlinked"
    elif chain_ok == 0:
        status, reason = "rejected", "unverified_device"
    else:
        status, reason = "accepted", None
    loc = 0.6 if cell else 0.2
    return [_candidate("frames", "frame:" + str(batch), owner, dev, obs_type, cell, window, status, reason,
                       sensor_score(count, stype) if status == "accepted" else 0.0, loc, received,
                       "%s:%s" % (stype, count), "carried" if heard else "fixed")]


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
    " LEFT JOIN obs_verdict v ON v.record_id = s.sid"
    " WHERE s.rowid > ? AND s.received >= ? AND (v.record_id IS NULL"
    " OR v.status <> CASE WHEN s.verified IN (1,4,6) THEN 'accepted'"
    "                     WHEN s.verified IN (0,3,5) THEN 'held' ELSE 'rejected' END"
    " OR (s.verified NOT IN (1,4,6) AND COALESCE(v.reason,'') <> CASE"
    "     WHEN s.verified = 0 THEN 'device_unlinked'"
    "     WHEN s.verified = 3 THEN 'rare_unconfirmed'"
    "     WHEN s.verified = 5 THEN CASE WHEN s.hold='playback' THEN 'playback'"
    "                                  WHEN s.hold='broadcast' THEN 'broadcast' ELSE 'review' END"
    "     WHEN s.verified = 2 THEN CASE WHEN s.hold='known-recording' THEN 'known_recording' ELSE 'out_of_range' END"
    "     ELSE 'review' END))")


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
            "window": int(window), "status": status, "reason": reason, "weight": float(weight),
            "loc_conf": None if loc_conf is None else round(float(loc_conf), 3),
            "decided_at": int(decided_at), "detail": detail, "device_mode": device_mode,
            "content": _content(source, account, device, obs_type, res9(cell), window, detail)}


# ── verdict rules (bookkeeping: plain, stable, no reward is decided here) ───────────────
def _res7(cell):
    return h3.cell_to_parent(cell, 7) if h3.get_resolution(cell) > 7 else cell


def _decide(c, now):
    prev = _db.execute("SELECT status, content, decided_at FROM obs_verdict WHERE record_id=?",
                       (c["record_id"],)).fetchone()
    if prev and prev[1] and c["content"] != prev[1] and c["source"] != "coverage":
        # An id was reused for a different observation. (A coverage row is replaced in place when a
        # device re-posts the same cell and window, so its metrics may change under the same id.)
        c["status"], c["reason"] = "rejected", "replay"
        return c
    if c["status"] == "accepted" and c["loc_conf"] is not None and c["loc_conf"] < LOCATION_MIN:
        c["status"], c["reason"] = "rejected", "location_confidence_too_low"
        return c
    if c["status"] != "accepted":
        return c

    # The same content already accepted under another id: a duplicate in the same window, or a replay later.
    same = _db.execute("SELECT window, decided_at FROM obs_verdict WHERE content=? AND record_id<>?"
                       " AND status='accepted' ORDER BY decided_at LIMIT 1", (c["content"], c["record_id"])).fetchone()
    if same:
        if c["decided_at"] - int(same[1] or 0) > REPLAY_S:
            c["status"], c["reason"] = "rejected", "replay"
            return c
        if int(same[0] or 0) == c["window"]:
            c["status"], c["reason"] = "rejected", "duplicate"
            return c

    # The same owner already covers this cell, window and reading from another device: never counted twice.
    for acct, dev in _db.execute("SELECT account, device FROM obs_verdict WHERE cell=? AND window=? AND obs_type=?"
                                 " AND status='accepted' AND detail=? AND record_id<>?",
                                 (c["cell"], c["window"], c["obs_type"], c["detail"], c["record_id"])).fetchall():
        if (dev or None) != (c["device"] or None) and _same_owner(acct or "", c["account"] or ""):
            c["status"], c["reason"] = "rejected", "not_novel"
            return c

    # Impossible travel: the same device accepted >50 km away within 30 min.
    for (other,) in _db.execute("SELECT cell FROM obs_verdict WHERE account=? AND obs_type=? AND device IS ?"
                                " AND status='accepted' AND window BETWEEN ? AND ? AND record_id<>?",
                                (c["account"], c["obs_type"], c["device"], c["window"] - TELEPORT_WINDOWS,
                                 c["window"] + TELEPORT_WINDOWS, c["record_id"])).fetchall():
        if other and c["cell"] and km(_res7(other), _res7(c["cell"])) > TELEPORT_KM:
            c["status"], c["reason"] = "rejected", "teleport"
            return c

    if c["decided_at"] - (c["window"] + 1) * 900 > LATE_S:
        c["reason"] = "late"        # still accepted and counted; the ledger says it came in after the close
    return c


def _write(c, now, state):
    prev = _db.execute("SELECT status, decided_at FROM obs_verdict WHERE record_id=?",
                       (c["record_id"],)).fetchone()
    decided = c["decided_at"] if not prev else (int(prev[1]) if prev[0] == c["status"] else int(now))
    weight = c["weight"] if c["status"] == "accepted" else 0.0
    _db.execute("INSERT OR REPLACE INTO obs_verdict(record_id, source, account, device, obs_type, cell, res, window,"
                " status, reason, weight, loc_conf, decided_at, first_reporter, device_mode, corroboration, detail,"
                " content, updated) VALUES(?,?,?,?,?,?,?,?,?,?,?,?,?,0,?,0,?,?,?)",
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


def _corroborate(state):
    """Other owners' devices that agreed: same cell, type and window. The same owner never counts."""
    for cell, window, obs_type in state["keys"]:
        rows = _db.execute("SELECT record_id, source, account, device, status, detail FROM obs_verdict"
                           " WHERE cell=? AND obs_type=? AND window=?", (cell, obs_type, window)).fetchall()
        accepted = [(r[0], r[2], r[3]) for r in rows if r[4] == "accepted"]
        for rid, source, acct, dev, status, detail in rows:
            others = {(a, d) for (r_id, a, d) in accepted
                      if r_id != rid and not _same_owner(a or "", acct or "")}
            n = len(others)
            _db.execute("UPDATE obs_verdict SET corroboration=? WHERE record_id=?", (n, rid))
            if source == "coverage" and status == "accepted":
                try:
                    dead = bool(json.loads(detail or "{}").get("dead"))
                except (ValueError, TypeError):
                    dead = False
                _db.execute("UPDATE obs_verdict SET weight=? WHERE record_id=?",
                            (coverage_weight(dead, n), rid))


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
RECHECK_S = int(os.environ.get("HONE_LEDGER_RECHECK_S", str(8 * 86400)))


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
                if c["cell"] is None:      # nothing placeable: still record it, with no location confidence
                    c["loc_conf"] = 0.0
                _write(_decide(c, now), now, state)
                records += 1
        after = int(rows[-1][0])
        _set_cursor(source, after)
        _db.commit()
    if source == "sightings" and not full:
        # Verdicts of recent sightings can still change (admin release, seat binding, a rare confirmation,
        # the posting-key table catching up). Re-derive only the rows whose stored verdict differs now.
        rowid, since = 0, now - RECHECK_S
        while True:
            rows = _db.execute(CHANGED_SIGHTING_SQL + " ORDER BY s.rowid LIMIT ?",
                               (rowid, since, BATCH)).fetchall()
            if not rows:
                break
            for r in rows:
                for c in _sighting_candidates(r):
                    _write(_decide(c, now), now, state)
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
        _corroborate(state)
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
            "fresh_cells": _db.execute("SELECT COUNT(*) FROM obs_fresh").fetchone()[0],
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

