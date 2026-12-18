"""HONE data API v1: keyed, metered and billable access to Hone's data (Josh, 16 Nov 2026).

Birderlands is the first partner on the "native" plan: metered like everyone, never charged. The same keys, meter
and prices serve every other buyer of Hone data, so the paid path is tested by real use from day one.

Base: https://honemesh.net/api/v1/  (also /api/birds/v1/ until the /api/v1 route is added on the web server)
Auth: Authorization: Bearer hk_<plan letter>_<secret>. The key names the partner (an app or a company).
      Player data stays signed by the player (posting key or linked seat key); the partner key only says which
      app is calling, for limits and billing.

Routes map onto the indexer endpoints of the same name:
  GET  /v1                        index: version, plans, prices (no key)
  GET  /v1/usage                  your plan, balance and usage (today, last 30 days) by price class
  GET  /v1/birds/{range,species,species/<latin>,sightings,map,occupancy,occupancy/map,occupancy/changes,spots,catch_prior}
  POST /v1/birds/{sightings,sightings/mine,windows,labels,photos}
  GET  /v1/birds/photos/<id>.jpg (JPEG bytes), /v1/birds/call/<latin> (xeno-canto call recordings)
  GET  /v1/insects/{area,health,reports/<sid>}     POST /v1/insects/{reports,mine}
  GET  /v1/coverage/map, /v1/flipper/map, /v1/sensors, /v1/sensors/<id>, /v1/chain/activity
  GET  /v1/live?res=5|7&hours=1|24|168|720   where data is being provided: keyless at res 5 (free), res 7 with a key
  Nothing under /admin is reachable through /v1.

Price classes, hunits per successful call (OURS, placeholders for Josh):
  contribute 0 (data in: contributors never pay) | lookup 100 (one area/species/verdict)
  feed 500 (many areas or rows) | index 1000 (derived products, e.g. the insect area index)
Plans: native (partner games: metered, never charged, 600/min) | test (would-cost only, 60/min, 10,000/day)
       paid (prepaid hunits, debited per successful call, 402 when the balance can't cover it, 600/min)
Payment: until on-chain service purchases are live, an admin credits a paid balance after payment; every credit
and debit is in api_ledger so the books can be replayed.
Admin (X-Hone-Admin): POST /api/birds/admin/api/{partners,keys,keys/revoke,credit}
"""
import hashlib, re, secrets, threading, time

PRICES = {"contribute": 0, "lookup": 100, "feed": 500, "index": 1000}
PLANS = {
    "native": {"charge": False, "per_min": 600, "per_day": None, "note": "Hone partner game: metered, never charged"},
    "test": {"charge": False, "per_min": 60, "per_day": 10000, "note": "trial: metered as would-cost"},
    "paid": {"charge": True, "per_min": 600, "per_day": None, "note": "prepaid hunits, debited per successful call"},
}
PREFIXES = ("/api/v1", "/api/birds/v1")
PARTNER = re.compile(r"^[a-z0-9][a-z0-9-]{1,31}$")
ROUTES = {
    "GET": [
        ("/birds/range", "/api/birds/range", "lookup"), ("/birds/protected", "/api/birds/protected", "lookup"),
        ("/birds/species/*", "/api/birds/species/", "lookup"),
        ("/birds/species", "/api/birds/species", "lookup"), ("/birds/catch_prior", "/api/birds/catch_prior", "lookup"),
        ("/birds/occupancy/map", "/api/birds/occupancy/map", "feed"),
        ("/birds/occupancy/changes", "/api/birds/occupancy/changes", "feed"),
        ("/birds/occupancy", "/api/birds/occupancy", "lookup"), ("/birds/spots", "/api/birds/spots", "lookup"),
        ("/birds/sightings", "/api/birds/sightings", "feed"), ("/birds/map", "/api/birds/map", "feed"),
        ("/birds/photos/*", "/api/birds/photos/", "lookup"), ("/birds/call/*", "/api/birds/call/", "lookup"),
        ("/insects/area", "/api/birds/insects/area", "index"), ("/insects/health", "/api/birds/insects/health", "lookup"),
        ("/insects/reports/*", "/api/birds/insects/reports/", "lookup"),
        ("/coverage/map", "/api/coverage/map", "feed"), ("/flipper/map", "/api/flipper/map", "feed"),
        ("/sensors/*", "/api/birds/x/sensors/", "lookup"), ("/sensors", "/api/birds/x/sensors", "lookup"),
        ("/chain/activity", "/api/birds/x/chain/activity", "feed"),
    ],
    "POST": [
        ("/birds/sightings/mine", "/api/birds/sightings/mine", "lookup"),
        ("/birds/sightings", "/api/birds/sightings", "contribute"), ("/birds/windows", "/api/birds/windows", "contribute"),
        ("/birds/labels", "/api/birds/labels", "contribute"), ("/birds/photos", "/api/birds/photos", "contribute"),
        ("/insects/reports", "/api/birds/insects/reports", "contribute"), ("/insects/mine", "/api/birds/insects/mine", "lookup"),
    ],
}
_db = _lock = None
_minute = {}
_ml = threading.Lock()


class ApiError(Exception):
    def __init__(self, code, msg):
        super().__init__(msg)
        self.code = code


def init(db, lock):
    global _db, _lock
    _db, _lock = db, lock
    db.executescript("""
    CREATE TABLE IF NOT EXISTS api_partners(partner TEXT PRIMARY KEY, name TEXT, plan TEXT, balance INTEGER DEFAULT 0,
      created INTEGER, note TEXT);
    CREATE TABLE IF NOT EXISTS api_keys(key_hash TEXT PRIMARY KEY, prefix TEXT UNIQUE, partner TEXT, label TEXT,
      created INTEGER, revoked INTEGER DEFAULT 0, last_used INTEGER);
    CREATE TABLE IF NOT EXISTS api_usage(partner TEXT, day TEXT, cls TEXT, calls INTEGER DEFAULT 0,
      hunits INTEGER DEFAULT 0, would_hunits INTEGER DEFAULT 0, PRIMARY KEY(partner, day, cls));
    CREATE TABLE IF NOT EXISTS api_ledger(id INTEGER PRIMARY KEY AUTOINCREMENT, partner TEXT, t INTEGER, kind TEXT,
      hunits INTEGER, balance_after INTEGER, note TEXT);
    """)
    db.commit()


def _h(s):
    return hashlib.sha256(s.encode()).hexdigest()


def is_v1(path):
    return any(path == p or path.startswith(p + "/") for p in PREFIXES)


def strip(path):
    for p in PREFIXES:
        if path == p or path.startswith(p + "/"):
            return path[len(p):] or "/"
    return path


def route(method, path):
    """(internal path, price class) for a v1 path, or None."""
    sub = strip(path)
    if "/admin" in sub:
        return None
    for pat, internal, cls in ROUTES.get(method, []):
        if pat.endswith("/*"):
            base = pat[:-2]
            if sub.startswith(base + "/") and len(sub) > len(base) + 1:
                return internal + sub[len(base) + 1:], cls
        elif sub == pat:
            return internal, cls
    return None


def authenticate(headers):
    a = headers.get("Authorization", "")
    if not a.startswith("Bearer hk_"):
        raise ApiError(401, "an API key is required: Authorization: Bearer hk_...")
    key = a[7:].strip()
    with _lock:
        r = _db.execute("SELECT k.partner, p.plan, p.balance, k.revoked FROM api_keys k JOIN api_partners p "
                        "ON p.partner=k.partner WHERE k.key_hash=?", (_h(key),)).fetchone()
    if not r or r[3]:
        raise ApiError(401, "unknown or revoked API key")
    return {"partner": r[0], "plan": r[1], "balance": r[2], "key_hash": _h(key)}


def admit(ctx, cls):
    """Rate limits and balance before the call runs."""
    plan = PLANS[ctx["plan"]]
    m = int(time.time() // 60)
    with _ml:
        w = _minute.get(ctx["partner"])
        if not w or w[0] != m:
            _minute[ctx["partner"]] = w = [m, 0]
        w[1] += 1
        if w[1] > plan["per_min"]:
            raise ApiError(429, f"rate limit: {plan['per_min']} calls a minute on the {ctx['plan']} plan")
    if plan["per_day"]:
        day = time.strftime("%Y-%m-%d", time.gmtime())
        with _lock:
            n = _db.execute("SELECT COALESCE(SUM(calls),0) FROM api_usage WHERE partner=? AND day=?",
                            (ctx["partner"], day)).fetchone()[0]
        if n >= plan["per_day"]:
            raise ApiError(429, f"daily limit: {plan['per_day']} calls on the {ctx['plan']} plan")
    if plan["charge"] and ctx["balance"] < PRICES[cls]:
        raise ApiError(402, f"balance {ctx['balance']} hunits; this call costs {PRICES[cls]}")


def meter(ctx, cls):
    """After a successful call: count it, and debit a paid partner."""
    price, charge = PRICES[cls], PLANS[ctx["plan"]]["charge"]
    day, now = time.strftime("%Y-%m-%d", time.gmtime()), int(time.time())
    with _lock:
        _db.execute("INSERT OR IGNORE INTO api_usage(partner,day,cls) VALUES(?,?,?)", (ctx["partner"], day, cls))
        _db.execute("UPDATE api_usage SET calls=calls+1, hunits=hunits+?, would_hunits=would_hunits+? "
                    "WHERE partner=? AND day=? AND cls=?", (price if charge else 0, price, ctx["partner"], day, cls))
        _db.execute("UPDATE api_keys SET last_used=? WHERE key_hash=?", (now, ctx["key_hash"]))
        if charge and price:
            _db.execute("UPDATE api_partners SET balance=balance-? WHERE partner=?", (price, ctx["partner"]))
            bal = _db.execute("SELECT balance FROM api_partners WHERE partner=?", (ctx["partner"],)).fetchone()[0]
            _db.execute("INSERT INTO api_ledger(partner,t,kind,hunits,balance_after,note) VALUES(?,?,?,?,?,?)",
                        (ctx["partner"], now, "debit", -price, bal, cls))
        _db.commit()


def index():
    return {"api": "HONE data API", "version": "v1", "base": "https://honemesh.net/api/v1",
            "auth": "Authorization: Bearer hk_...", "prices_hunits": PRICES, "plans": PLANS,
            "routes": {m: [r[0] for r in rs] for m, rs in ROUTES.items()},
            "notes": ["Player data stays signed by the player who made it.",
                      "Contributing data is free; reading Hone's data products is metered."]}


def usage(ctx):
    since = time.strftime("%Y-%m-%d", time.gmtime(time.time() - 29 * 86400))
    today = time.strftime("%Y-%m-%d", time.gmtime())
    with _lock:
        p = _db.execute("SELECT name, plan, balance FROM api_partners WHERE partner=?", (ctx["partner"],)).fetchone()
        rows = _db.execute("SELECT day, cls, calls, hunits, would_hunits FROM api_usage WHERE partner=? AND day>=?",
                           (ctx["partner"], since)).fetchall()

    def sumup(rs):
        out = {}
        for _d, c, n, h, w in rs:
            o = out.setdefault(c, {"calls": 0, "hunits": 0, "would_hunits": 0})
            o["calls"] += n; o["hunits"] += h; o["would_hunits"] += w
        return out
    return {"partner": ctx["partner"], "name": p[0], "plan": p[1], "plan_note": PLANS[p[1]]["note"],
            "balance_hunits": p[2], "today": sumup([r for r in rows if r[0] == today]), "last_30_days": sumup(rows),
            "prices_hunits": PRICES}


# admin (X-Hone-Admin)
def admin_partner(b):
    partner, plan = str(b.get("partner", "")), str(b.get("plan", ""))
    if not PARTNER.match(partner) or plan not in PLANS:
        raise ValueError("partner (a-z0-9-) and plan (native|test|paid) required")
    with _lock:
        _db.execute("INSERT INTO api_partners(partner,name,plan,created,note) VALUES(?,?,?,?,?) "
                    "ON CONFLICT(partner) DO UPDATE SET name=excluded.name, plan=excluded.plan, note=excluded.note",
                    (partner, str(b.get("name", partner))[:80], plan, int(time.time()), str(b.get("note", ""))[:200]))
        _db.commit()
    return {"ok": True, "partner": partner, "plan": plan}


def admin_key(b):
    partner = str(b.get("partner", ""))
    with _lock:
        p = _db.execute("SELECT plan FROM api_partners WHERE partner=?", (partner,)).fetchone()
    if not p:
        raise ValueError("unknown partner: create it first")
    key = f"hk_{p[0][0]}_" + secrets.token_urlsafe(32)
    with _lock:
        _db.execute("INSERT INTO api_keys(key_hash,prefix,partner,label,created) VALUES(?,?,?,?,?)",
                    (_h(key), key[:12], partner, str(b.get("label", ""))[:60], int(time.time())))
        _db.commit()
    return {"ok": True, "partner": partner, "key": key, "prefix": key[:12], "note": "shown once; only a hash is kept"}


def admin_revoke(b):
    with _lock:
        n = _db.execute("UPDATE api_keys SET revoked=1 WHERE prefix=?", (str(b.get("prefix", "")),)).rowcount
        _db.commit()
    return {"ok": True, "revoked": n}


def credit(partner, hunits, note):
    """Add hunits to a partner's balance and record it. Returns the new balance."""
    hunits = int(hunits)
    if hunits <= 0:
        raise ValueError("hunits must be positive")
    with _lock:
        if not _db.execute("SELECT 1 FROM api_partners WHERE partner=?", (partner,)).fetchone():
            raise ValueError("unknown partner")
        _db.execute("UPDATE api_partners SET balance=balance+? WHERE partner=?", (hunits, partner))
        bal = _db.execute("SELECT balance FROM api_partners WHERE partner=?", (partner,)).fetchone()[0]
        _db.execute("INSERT INTO api_ledger(partner,t,kind,hunits,balance_after,note) VALUES(?,?,?,?,?,?)",
                    (partner, int(time.time()), "credit", hunits, bal, str(note)[:200]))
        _db.commit()
    return bal


def set_plan(partner, plan, only_from=None):
    with _lock:
        if only_from:
            _db.execute("UPDATE api_partners SET plan=? WHERE partner=? AND plan=?", (plan, partner, only_from))
        else:
            _db.execute("UPDATE api_partners SET plan=? WHERE partner=?", (plan, partner))
        _db.commit()


def admin_credit(b):
    partner = str(b.get("partner", ""))
    return {"ok": True, "partner": partner, "balance_hunits": credit(partner, b.get("hunits", 0), b.get("note", ""))}


def ledger(partner, limit=50):
    with _lock:
        rows = _db.execute("SELECT t, kind, hunits, balance_after, note FROM api_ledger WHERE partner=? ORDER BY id DESC LIMIT ?",
                           (partner, limit)).fetchall()
    return [{"t": r[0], "kind": r[1], "hunits": r[2], "balance_after": r[3], "note": r[4]} for r in rows]


def keys(partner):
    with _lock:
        rows = _db.execute("SELECT prefix, label, created, last_used, revoked FROM api_keys WHERE partner=? ORDER BY created",
                           (partner,)).fetchall()
    return [{"prefix": r[0], "label": r[1], "created": r[2], "last_used": r[3], "revoked": bool(r[4])} for r in rows]
