#!/usr/bin/env python3
"""HONE birds indexer (v1, off-chain). Public bird sightings and user photos.

Privacy model (decided by Josh, 2026-11-03):
  - Sightings arrive already coarsened by the phone: ~5 km (H3 res 7) inside the user's home
    area, otherwise as precise as the GPS fix allows.
  - Every sighting and photo is signed by the account's posting key and checked against the
    chain's key table (posting_keys.json, pushed from a node). No anonymous submissions.
    The account is shown publicly only if the user opted in ("show my name").
  - Photos: re-encoded on the phone (no EXIF), published under HONE's license (UFL).

API (all JSON):
  POST /api/birds/sightings   {"payload": "<json>", "pub"?: hex, "sig"?: hex}
       payload = {"v":1,"sid","window","cell","species":[{"name","conf_q8","frames"}],
                  "model","account"?}
  GET  /api/birds/sightings?since=<window>&limit=
  GET  /api/birds/species                 -> per-species totals
  GET  /api/birds/species/<latin>         -> recent sightings + photos
  GET  /api/birds/map?res=3|5|7[&species=] -> counts per coarse cell
  POST /api/birds/photos      {"payload": "<json>", "jpeg_b64", "pub"?, "sig"?}
       payload = {"v":1,"latin","t","license":"UFL","account"?}
  GET  /api/birds/photos/<id>.jpg
  Envelopes may also carry "key": "seat" (device seat key): such rows are held back
  (verified=0) until the seat is bound to the account (see hone_devices.py).
  Device status and Flipper frames: hone_devices.py (/api/devices/*, /api/flipper/*).
  Occupancy scores (hone_occupancy.py):
  POST /api/birds/windows     signed listening window: effort at res 7, detections at res <= 9
       payload = {"v":1,"sid","window","cell","frames","human","silenced","tz_min","source",
                  "station"?,"species":[{"name","cell","events","conf_q8"}],"account"}
  POST /api/birds/labels      signed, opt-in yes/no answers: {"v":1,"opt_in":true,"labels":[...],"account"}
  GET  /api/birds/occupancy?cell=<res<=7 cell>   local view (status words; exact cells for map tiers)
  GET  /api/birds/occupancy/map?res=5|7          likely/confirmed/rare species per cell
  GET  /api/birds/occupancy/changes?since=<t>    arrivals/departures (indexer only, no chain)
  Hard birds (hone_hard.py): species entries may carry "level" (species|genus|group), "t" (first frame, unix s),
  "playback_q8", "fp_match", "flock"; photos may carry "cell" (res <= 9) to count as a sighting and upgrade a
  nearby genus/group record. Held rows: GET /api/birds/admin/held, POST /api/birds/admin/release {"sid"} (admin).
  POST /api/birds/chain_rows (signed {"kind":"chain_rows","account","after","ts"}): the account's earnable bird rows
  as chain metrics (bird.sp:/ge:/gr:/up:), windows (after, now-30 min], for its usefulness summaries.
  POST /api/birds/voicecheck {"audio_b64"}: speech check of a library clip before it is published (Silero VAD,
  in RAM, nothing stored). Only services on this machine may call it, never through Caddy (hone_voicecheck.py).
"""
import base64, hashlib, hmac, io, json, os, re, sqlite3, sys, threading, time, urllib.error, urllib.parse, urllib.request
from PIL import Image
from concurrent.futures import ThreadPoolExecutor
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from urllib.parse import parse_qs, quote, unquote, urlparse

import h3
from nacl.signing import VerifyKey

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
import hone_devices as devices  # noqa: E402  device status + Flipper frames
import hone_accounts as accounts  # noqa: E402  app accounts (email sign-in)
import hone_occupancy as occupancy  # noqa: E402  per-cell occupancy scores
import hone_web as web  # noqa: E402  /me page + listener MCP reads (read-only, owner-scoped)
import hone_ledger as ledger  # noqa: E402  observation ledger: verdicts, firsts, modes, freshness

DATA = os.environ.get("HONE_BIRDS_DATA", "/var/lib/hone-birds")
PORT = int(os.environ.get("HONE_BIRDS_PORT", "9460"))
MAX_BODY = 4 * 1024 * 1024
LATIN = re.compile(r"^[A-Z][a-z]+ [a-z][a-z-]+$")
os.makedirs(os.path.join(DATA, "photos"), exist_ok=True)

db = sqlite3.connect(os.path.join(DATA, "birds.db"), check_same_thread=False)
db.executescript("""
PRAGMA journal_mode=WAL;
CREATE TABLE IF NOT EXISTS sightings(
  sid TEXT PRIMARY KEY, window INTEGER, cell TEXT, res INTEGER, latin TEXT, conf_q8 INTEGER,
  frames INTEGER, model TEXT, account TEXT NOT NULL, pub TEXT NOT NULL, received INTEGER,
  verified INTEGER, show_name INTEGER);
CREATE INDEX IF NOT EXISTS s_win ON sightings(window);
CREATE INDEX IF NOT EXISTS s_latin ON sightings(latin);
CREATE TABLE IF NOT EXISTS photos(
  id TEXT PRIMARY KEY, latin TEXT, t INTEGER, license TEXT, account TEXT NOT NULL, pub TEXT NOT NULL,
  sha256 TEXT, received INTEGER, hidden INTEGER DEFAULT 0, verified INTEGER, show_name INTEGER,
  ufl_agreed_ms INTEGER);
CREATE INDEX IF NOT EXISTS p_latin ON photos(latin);
""")
db.executescript("""
CREATE TABLE IF NOT EXISTS ranges(cell TEXT PRIMARY KEY, species TEXT, updated INTEGER);
CREATE TABLE IF NOT EXISTS gbif_names(key INTEGER PRIMARY KEY, name TEXT);
CREATE TABLE IF NOT EXISTS wiki_hash(latin TEXT PRIMARY KEY, dhash TEXT);
""")
for col in ("dhash TEXT", "evidence TEXT", "evidence_ok INTEGER DEFAULT 0"):
    try:
        db.execute("ALTER TABLE photos ADD COLUMN " + col)
    except sqlite3.OperationalError:
        pass  # already there
lock = threading.RLock()  # re-entrant: occupancy scoring reads ranges under the same lock
rate = {}  # ip -> [window_start, count]

# ── species range (GBIF occurrences within RANGE_KM of an H3 res-3 cell) ────────────────
# Perch picks from ~15,000 species worldwide; restricting to species actually recorded near
# the phone removes most false detections. Data: GBIF.org occurrence facets (counts only).
RANGE_KM = 250
RARE_MIN_Q8 = 217  # 85 %
RANGE_TTL = 30 * 86400
# In range: recorded at least IN_NEAR times within NEAR_KM, or IN_WIDE times within RANGE_KM.
# A handful of stray or mislabelled GBIF records (e.g. 1-4 Eastern US species within 250 km of
# El Salvador) no longer makes a species "local".
NEAR_KM, IN_NEAR, IN_WIDE = 100, 3, 20
MONTHS_MIN = 20  # records needed before a monthly season is trusted
GBIF_GROUPS = {"classKey": [212, 131, 359], "orderKey": [1458]}  # birds, amphibians, mammals, Orthoptera
range_locks = {}


def gbif(url):
    req = urllib.request.Request(url, headers={"User-Agent": "hone-birds/1 (https://honemesh.net)"})
    return json.load(urllib.request.urlopen(req, timeout=60))


def gbif_name(key):
    with lock:
        r = db.execute("SELECT name FROM gbif_names WHERE key=?", (key,)).fetchone()
    if r:
        return r[0]
    try:
        n = gbif(f"https://api.gbif.org/v1/species/{key}").get("canonicalName")
    except Exception:
        return None
    if n:
        with lock:
            db.execute("INSERT OR REPLACE INTO gbif_names VALUES(?,?)", (key, n)); db.commit()
    return n


def species_range(cell):
    """Species names recorded within RANGE_KM of the res-3 cell's centre (cached 30 days)."""
    if h3.get_resolution(cell) != 3:
        cell = area(cell)
    with lock:
        r = db.execute("SELECT species, updated FROM ranges WHERE cell=?", (cell,)).fetchone()
    if r and time.time() - r[1] < RANGE_TTL:
        return cell, json.loads(r[0])
    lk = range_locks.setdefault(cell, threading.Lock())
    with lk:
        with lock:
            r = db.execute("SELECT species, updated FROM ranges WHERE cell=?", (cell,)).fetchone()
        if r and time.time() - r[1] < RANGE_TTL:
            return cell, json.loads(r[0])
        lat, lng = h3.cell_to_latlng(cell)
        near, wide, monthly = {}, {}, {}

        def facet(url, into):
            d = gbif(url)
            for c in d["facets"][0]["counts"] if d.get("facets") else []:
                into[int(c["name"])] = into.get(int(c["name"]), 0) + c["count"]

        for field, vals in GBIF_GROUPS.items():
            for v in vals:
                base = f"https://api.gbif.org/v1/occurrence/search?{field}={v}&facet=speciesKey&facetLimit=5000&limit=0"
                facet(base + f"&geo_distance={lat:.4f},{lng:.4f},{NEAR_KM}km", near)
                facet(base + f"&geo_distance={lat:.4f},{lng:.4f},{RANGE_KM}km", wide)
                for m in range(1, 13):
                    facet(base + f"&geo_distance={lat:.4f},{lng:.4f},{RANGE_KM}km&month={m}", monthly.setdefault(m, {}))
        keys = {k for k in wide if near.get(k, 0) >= IN_NEAR or wide[k] >= IN_WIDE}
        with ThreadPoolExecutor(8) as ex:
            named = {k: n for k, n in zip(keys, ex.map(gbif_name, keys)) if n}
        names = sorted(set(named.values()))
        game.save_counts(cell, {n: wide.get(k, 0) for k, n in named.items()})
        # Monthly season per species for this area, from the same pass (no lazy per-species calls).
        mrows = []
        for k, n in named.items():
            counts = {m: monthly[m].get(k, 0) for m in range(1, 13)}
            months = None
            if sum(counts.values()) >= MONTHS_MIN:
                top = max(counts.values())
                months = sorted(m for m, c in counts.items() if c >= 0.1 * top)
            mrows.append((cell, n, json.dumps(months), int(time.time())))
        with lock:
            db.execute("CREATE TABLE IF NOT EXISTS gbif_months(cell TEXT, latin TEXT, months TEXT, updated INTEGER, PRIMARY KEY(cell, latin))")
            db.executemany("INSERT OR REPLACE INTO gbif_months VALUES(?,?,?,?)", mrows)
        with lock:
            db.execute("INSERT OR REPLACE INTO ranges VALUES(?,?,?)", (cell, json.dumps(names), int(time.time())))
            db.commit()
        return cell, names


def area(cell):
    """Res-3 area of a cell by its centre point (same rule the phone uses: lat/lon -> res 3).
    Not cell_to_parent: H3 children aren't strictly inside their parent near edges."""
    return h3.latlng_to_cell(*h3.cell_to_latlng(cell), 3)


def _keys_of(account):
    """Every key an account has signed with or linked (call with the lock held)."""
    ks = {r[0] for r in db.execute("SELECT DISTINCT lower(pub) FROM sightings WHERE account=?", (account,))}
    for sql in ("SELECT lower(pub) FROM seat_keys WHERE account=?", "SELECT lower(seat_pub) FROM user_seats WHERE handle=?"):
        try:
            ks |= {r[0] for r in db.execute(sql, (account,))}
        except sqlite3.OperationalError:
            pass
    return ks


def same_owner(a, b):
    """For confirmations, two accounts are one person when they share a signing key or a linked device seat.
    (Two phones with two keys still look like two people: Sybil checks belong to Hone's reputation, later.)"""
    return a == b or bool(_keys_of(a) & _keys_of(b))


ledger.init(db, lock, same_owner)


def _ledger_sync():
    try:
        ledger.sync()
    except Exception as e:
        sys.stderr.write("ledger sync: %s\n" % str(e)[:120])


def recheck_confirms():
    """24 Nov: own photos no longer confirm or release, and a rare report needs another person. Re-check what
    the old rules let through: photo releases go back to review (5); rare confirmations (4) with no report
    from another person in the same res-3 area within 72 h go back to unconfirmed (3). Idempotent."""
    with lock:
        n_rel = db.execute("UPDATE sightings SET verified=?, hold='review' WHERE verified=1 AND hold='released-photo'",
                           (hard.HELD_REVIEW,)).rowcount
        back = []
        for sid, latin, acct, win, cell in db.execute(
                "SELECT sid, latin, account, window, cell FROM sightings WHERE verified=4").fetchall():
            c3 = area(cell)
            if not any(area(c) == c3 and not same_owner(acct, a) for c, a in db.execute(
                    "SELECT cell, account FROM sightings WHERE latin=? AND verified IN (3,4) AND account<>? AND ABS(window-?)<=288",
                    (latin, acct, win)).fetchall()):
                back.append(sid)
        db.executemany("UPDATE sightings SET verified=3 WHERE sid=?", [(s,) for s in back])
        db.commit()
    print(f"recheck: {n_rel} photo releases back to review, {len(back)} rare confirmations back to unconfirmed", flush=True)
    return {"released_back": n_rel, "rare_back": len(back)}


_range_q = set()


def _range_bg(c3):
    try:
        species_range(c3)
    except Exception as e:
        sys.stderr.write("range %s: %s\n" % (c3, str(e)[:80]))
    finally:
        _range_q.discard(c3)


def range_names(cell):
    """The region's species list if cached (else None, and a background fetch is started)."""
    c3 = area(cell)
    with lock:
        r = db.execute("SELECT species, updated FROM ranges WHERE cell=?", (c3,)).fetchone()
    in_range(cell, "")
    return None if not r else json.loads(r[0])


def in_range(cell, latin):
    """True/False if the range for this cell is cached; None if not known yet (then fetched
    in the background, so every area a listener reports from gets a prior)."""
    c3 = area(cell)
    with lock:
        r = db.execute("SELECT species, updated FROM ranges WHERE cell=?", (c3,)).fetchone()
    if (not r or time.time() - r[1] >= RANGE_TTL) and c3 not in _range_q:
        _range_q.add(c3); threading.Thread(target=_range_bg, args=(c3,), daemon=True).start()
    return None if not r else latin in set(json.loads(r[0]))


# ── reference calls (xeno-canto API v3, metadata only) ─────────────────────────────────
# The app streams audio from xeno-canto's own file URL; nothing is rehosted here. These
# recordings are reference listening only: never used for rewards, scoring, training,
# anti-gaming or marketing. Key: XC_API_KEY in /etc/hone-birds.env (never logged).
db.execute("CREATE TABLE IF NOT EXISTS xc_calls(latin TEXT PRIMARY KEY, body TEXT, updated INTEGER)")
XC_TTL, XC_NEG_TTL, XC_MAX = 30 * 86400, 86400, 3
xc_locks = {}


def xc_license(url):
    """(rank, short name, https url): CC0, BY, BY-SA, BY-ND, then NC variants."""
    u = (url or "").lower()
    if "zero" in u or "publicdomain" in u:
        name = "CC0"
    else:
        m = re.search(r"licenses/([a-z-]+)/([0-9.]+)", u)
        name = ("CC " + m.group(1).upper() + " " + m.group(2)) if m else (url or "unknown")
    order = ["CC0", "CC BY ", "CC BY-SA", "CC BY-ND", "CC BY-NC ", "CC BY-NC-SA", "CC BY-NC-ND"]
    rank = next((i for i, o in enumerate(order) if (name + " ").startswith(o)), len(order))
    full = url if (url or "").startswith("http") else ("https:" + url if (url or "").startswith("//") else url)
    return rank, name, full


def xc_fetch(latin):
    key = os.environ.get("XC_API_KEY", "").strip()
    if not key:
        raise LookupError("xeno-canto API key not configured")
    gen, sp = latin.split(" ", 1)
    recs = []
    for query in (f'gen:{gen} sp:{sp}', f'sp:"{latin}"'):
        url = "https://xeno-canto.org/api/3/recordings?" + urllib.parse.urlencode(
            {"query": query, "per_page": 100, "key": key})
        req = urllib.request.Request(url, headers={"User-Agent": "hone-birds/1 (https://honemesh.net)"})
        try:
            data = json.load(urllib.request.urlopen(req, timeout=30))
        except urllib.error.HTTPError as e:
            raise RuntimeError(f"xeno-canto HTTP {e.code}") from None  # no URL: it carries the key
        recs = [r for r in data.get("recordings", [])
                if f"{r.get('gen', '')} {r.get('sp', '')}".lower() == latin.lower() and r.get("file")]
        if recs:
            break
    out = []
    for r in recs:
        rank, lic, lic_url = xc_license(r.get("lic"))
        page = r.get("url") or f"https://xeno-canto.org/{r.get('id')}"
        out.append({"xc_id": str(r.get("id")), "recordist": r.get("rec") or "unknown", "license": lic,
                    "license_url": lic_url, "quality": r.get("q") or "", "file_url": r["file"],
                    "page_url": "https:" + page if page.startswith("//") else page,
                    "length": r.get("length") or "", "type": r.get("type") or "", "country": r.get("cnt") or "",
                    "_rank": (rank, (r.get("q") or "z").upper() if (r.get("q") or "") in "ABCDE" else "Z")})
    out.sort(key=lambda x: x["_rank"])
    for x in out:
        x.pop("_rank")
    return out[:XC_MAX]


def xc_calls(latin):
    if not LATIN.match(latin):
        raise ValueError("bad species name")
    now = int(time.time())
    with lock:
        r = db.execute("SELECT body, updated FROM xc_calls WHERE latin=?", (latin,)).fetchone()
    if r:
        body = json.loads(r[0])
        if now - r[1] < (XC_TTL if body else XC_NEG_TTL):
            return body
    with xc_locks.setdefault(latin, threading.Lock()):
        body = xc_fetch(latin)
        with lock:
            db.execute("INSERT OR REPLACE INTO xc_calls VALUES(?,?,?)", (latin, json.dumps(body), now)); db.commit()
    return body


def client_ip(headers, peer):
    """The client's address for rate limits. HONE sits behind Caddy on this host: Caddy appends the connection's
    peer to X-Forwarded-For, so only the last value is the one it wrote. Anything earlier came from the client and
    is not trusted (a client can send its own X-Forwarded-For and pick a rate-limit key otherwise)."""
    if peer in ("127.0.0.1", "::1", "::ffff:127.0.0.1"):
        xff = headers.get("X-Forwarded-For", "")
        if xff:
            return xff.split(",")[-1].strip() or peer
    return peer


def limited(ip, n=120, per=3600):
    now = time.time()
    w = rate.get(ip)
    if not w or now - w[0] > per:
        rate[ip] = [now, 1]; return False
    w[1] += 1
    return w[1] > n


KEYS_FILE = os.path.join(DATA, "posting_keys.json")  # {account: posting_pub_hex}, pushed from a node
_keys = {"mtime": 0, "map": {}}


def posting_key(account):
    try:
        m = os.path.getmtime(KEYS_FILE)
        if m != _keys["mtime"]:
            _keys["map"] = json.load(open(KEYS_FILE)); _keys["mtime"] = m
    except OSError:
        pass
    return _keys["map"].get(account)


def verify(body):
    if body.get("key") == "seat":
        p, _ps, _k, pub, verified = devices.verify_env(body)
        return p, pub, verified
    """Every submission must be signed by the account's posting key (Josh, 2026-11-03).
    Returns (payload, pub, verified): verified=1 when pub matches the account's posting key
    on chain; otherwise the row is held back (not public) until the key table catches up."""
    payload_s = body["payload"]
    payload = json.loads(payload_s)
    pub, sig, acct = body.get("pub"), body.get("sig"), payload.get("account")
    if not (acct and pub and sig):
        raise ValueError("account, posting-key pub and signature required")
    VerifyKey(bytes.fromhex(pub)).verify(payload_s.encode(), bytes.fromhex(sig))
    known = posting_key(acct)
    if known is not None and known.lower() != pub.lower():
        raise ValueError("pub is not this account's posting key")
    return payload, pub, 1 if known else 0


devices.init(db, lock, posting_key, on_write=_ledger_sync)
def _bind_seat(account, pub, source):   # a phone linked to an account: its held recordings get checked too
    n = devices.bind(account, pub, source)
    recordings.relink(lambda a, p: a == account and str(p or "").lower() == pub.lower())
    _ledger_sync()   # the seat's held rows became public: the ledger records the new verdicts
    return n


accounts.init(db, lock, _bind_seat, posting_key)
web.init(db, lock)
import hone_hard as hard  # noqa: E402  hard birds: group levels, photo sightings, broadcast holds
import hone_voicecheck as voicecheck  # noqa: E402  speech check for library clips (local callers only)
import hone_insects as insects  # noqa: E402  Night Guard insect reports: Hone's own acceptance rules
insects.init(db, lock, verify)
import hone_game as game  # noqa: E402  game-facing reads: country ranges, counts, my sightings
game.init(db, lock, gbif, gbif_name, GBIF_GROUPS, hard.GROUPS)
import hone_api as api  # noqa: E402  HONE data API v1: partner keys, plans, metering, billing
api.init(db, lock)
import hone_pay as pay  # noqa: E402  data API payments: invoices, providers, webhooks
pay.init(db, lock, api.credit, api.set_plan)
import hone_console as console  # noqa: E402  buyer dashboard backend
console.init(db, lock, api, pay)
import hone_provider as provider  # noqa: E402  live snapshot, provider view, friends
provider.init(db, lock, web._scope, accounts.NODE)
import hone_protected as protected  # noqa: E402  protected birds by country (Birderlands N7)
import hone_recordings as recordings  # noqa: E402  Library recordings intake (Birderlands N5)
recordings.init(db, lock, DATA, devices.verify_env, lambda cell, latin: in_range(cell, latin), voicecheck.check_clip)
hard.migrate(db, sqlite3)
for col in ("source TEXT", "tier TEXT", "station TEXT"):
    try:
        db.execute("ALTER TABLE sightings ADD COLUMN " + col)
    except sqlite3.OperationalError:
        pass  # already there
# Cross-collector provenance (hone-hub-1123): a sighting is counted once per (account, minute,
# name, cell), but every collector that handed it in is kept as a via. The sightings row holds
# the first via; this table holds all of them.
db.executescript("""
CREATE TABLE IF NOT EXISTS sighting_vias(sid TEXT, via TEXT, PRIMARY KEY(sid, via));
CREATE INDEX IF NOT EXISTS sv_sid ON sighting_vias(sid);
CREATE INDEX IF NOT EXISTS s_dedupe ON sightings(account, window, latin, cell);
""")
db.commit()
if os.environ.get("HONE_SEALS", "1") == "1":
    devices.start_seals()

# ── occupancy: season months per (res-3 area, species) from GBIF, cache only on the hot path ──
db.execute("CREATE TABLE IF NOT EXISTS gbif_months(cell TEXT, latin TEXT, months TEXT, updated INTEGER, PRIMARY KEY(cell, latin))")
db.commit()
_months_q = set()
_months_pool = ThreadPoolExecutor(2)


def _fetch_months(c3, latin):
    try:
        m = gbif("https://api.gbif.org/v1/species/match?strict=true&name=" + urllib.parse.quote(latin))
        key = m.get("usageKey")
        months = None
        if key:
            lat, lng = h3.cell_to_latlng(c3)
            d = gbif(f"https://api.gbif.org/v1/occurrence/search?geo_distance={lat:.4f},{lng:.4f},{RANGE_KM}km"
                     f"&speciesKey={key}&facet=month&facetLimit=12&limit=0")
            counts = {int(c["name"]): c["count"] for c in (d["facets"][0]["counts"] if d.get("facets") else [])}
            if sum(counts.values()) >= 20:
                top = max(counts.values())
                months = sorted(k for k, v in counts.items() if v >= 0.1 * top)
        with lock:
            db.execute("INSERT OR REPLACE INTO gbif_months VALUES(?,?,?,?)", (c3, latin, json.dumps(months), int(time.time())))
            db.commit()
    except Exception as e:
        sys.stderr.write("months %s: %s\n" % (latin, str(e)[:80]))
    finally:
        _months_q.discard((c3, latin))


def season_months(cell, latin):
    c3 = area(cell)
    with lock:
        r = db.execute("SELECT months, updated FROM gbif_months WHERE cell=? AND latin=?", (c3, latin)).fetchone()
    if r and time.time() - r[1] < RANGE_TTL:
        v = json.loads(r[0])
        return set(v) if v else None
    if (c3, latin) not in _months_q:
        _months_q.add((c3, latin)); _months_pool.submit(_fetch_months, c3, latin)
    return None


def photo_near(cell, latin):
    """A verified photo of the species by an account that listened in this res-7 area."""
    c7 = h3.cell_to_parent(cell, 7) if h3.get_resolution(cell) > 7 else cell
    with lock:
        return db.execute("SELECT 1 FROM photos p WHERE p.latin=? AND p.verified=1 AND p.hidden=0 AND EXISTS("
                          "SELECT 1 FROM occ_windows w WHERE w.account=p.account AND w.cell7=?) LIMIT 1",
                          (latin, c7)).fetchone() is not None



# ── Ornigo spots: public res-9 blocks and their Keepers ────────────────────────────────
# Phones share home detections only as a coarse area, and camera stations (often at home) are
# left out, so only public places become spots. Keeper: the account with the most mornings
# (04:00-10:00 local, by longitude) times the most kinds in the block over 30 days. Keepers show
# a display name only if they chose to show their name; otherwise "a listener".
def spots(c7, now=None):
    t = now or time.time()
    since = int((t - 30 * 86400) // 900)
    with lock:
        rows = db.execute("SELECT cell, res, latin, window, account, show_name FROM sightings WHERE verified IN (1,4) "
                          "AND res>=9 AND window>=? AND station IS NULL", (since,)).fetchall()
    per, allk = {}, {}
    # Each account's most-used block (most distinct days) is its base, likely home: never a spot.
    used = {}
    rows = [r for r in rows if public_res(r[4]) >= 9]
    for cell, res, latin, w, acct, show in rows:
        s9 = h3.cell_to_parent(cell, 9) if res > 9 else cell
        used.setdefault(acct, {}).setdefault(s9, set()).add(w // 96)
    bases = {max(d.items(), key=lambda kv: len(kv[1]))[0] for d in used.values() if d}
    for cell, res, latin, w, acct, show in rows:
        s9 = h3.cell_to_parent(cell, 9) if res > 9 else cell
        if h3.cell_to_parent(s9, 7) != c7 or s9 in bases:
            continue
        lng = h3.cell_to_latlng(s9)[1]
        local_s = w * 900 + lng / 15 * 3600
        e = per.setdefault(s9, {}).setdefault(acct, {"days": set(), "kinds": set(), "show": False})
        e["kinds"].add(latin); e["show"] = e["show"] or bool(show)
        allk.setdefault(s9, set()).add(latin)
        hour = (local_s / 3600) % 24
        if 4 <= hour < 10:
            e["days"].add(int(local_s // 86400))
        if hour >= 22 or hour < 4:
            e.setdefault("nights", set()).add(int((local_s - 12 * 3600) // 86400))
    out = []
    for s9, accts in per.items():
        # Homes can't be claimed: a block where anyone listens on three or more nights looks like
        # someone's home (or a camera on a house), so it is never a spot.
        if any(len(v.get("nights", ())) >= 3 for v in accts.values()):
            continue
        acct, e = max(accts.items(), key=lambda kv: (len(kv[1]["days"]) * len(kv[1]["kinds"]), len(kv[1]["kinds"])))
        lat, lng = h3.cell_to_latlng(s9)
        keeper = len(e["days"]) > 0
        out.append({"spot": s9, "lat": round(lat, 5), "lon": round(lng, 5), "kinds": len(allk[s9]), "listeners": len(accts),
                    "keeper": acct if keeper and e["show"] else None,
                    "keeper_hash": hashlib.sha256(acct.encode()).hexdigest()[:12] if keeper else None,
                    "keeper_mornings": len(e["days"]) if keeper else 0, "keeper_kinds": len(e["kinds"]) if keeper else 0})
    return sorted(out, key=lambda o: (-o["kinds"], o["spot"]))


# ── public location precision ───────────────────────────────────────────────────────────
# Public feeds never show a block finer than H3 res 9. An account that hasn't told us it saved
# a home (phones from 1.6.0 send home_set) is shown at res 7 only, so an unknown home is never
# exposed. Stored rows keep their precision for the owner's own views (/me, the phone).
db.execute("CREATE TABLE IF NOT EXISTS account_home(account TEXT PRIMARY KEY, home_set INTEGER, updated INTEGER)")
db.commit()
PUBLIC_MAX_RES, NO_HOME_RES = 9, 7
_homes = {"t": 0, "set": set()}


def homes_set():
    if time.time() - _homes["t"] > 30:
        with lock:
            _homes["set"] = {r[0] for r in db.execute("SELECT account FROM account_home WHERE home_set=1")}
        _homes["t"] = time.time()
    return _homes["set"]


def public_res(account):
    return PUBLIC_MAX_RES if account in homes_set() else NO_HOME_RES


def coarsen(cell, max_res):
    return h3.cell_to_parent(cell, max_res) if h3.get_resolution(cell) > max_res else cell


def public_listeners_ok(listeners):
    """True when every listener behind an occupancy cell has saved a home (else show res 7)."""
    ok = {occupancy.listener_of(a) for a in homes_set()}
    return all(l in ok for l in listeners)

occupancy.init(db, lock, in_range, months=season_months, photo_near=photo_near)
occupancy.public_cell = lambda cell, listeners: coarsen(cell, PUBLIC_MAX_RES if public_listeners_ok(listeners) else NO_HOME_RES)
devices.public_res_of = public_res
if not db.execute("SELECT 1 FROM occ_state LIMIT 1").fetchone():
    # First start with occupancy: score the sightings already stored (positive evidence only).
    for _r in db.execute("SELECT cell, latin, conf_q8, frames, window, account, station, verified FROM sightings"
                         " WHERE verified IN (1,4) ORDER BY window").fetchall():
        occupancy.ingest_sighting(_r[0], _r[1], _r[2], _r[3], _r[4], occupancy.listener_of(_r[5]), _r[7])


def add_window(body):
    p, pub, verified = verify(body)
    return occupancy.ingest_window(p, str(p["account"]), verified)


def add_labels(body):
    p, pub, verified = verify(body)
    if p.get("opt_in") is not True:
        raise ValueError("labels are shared only after the user opts in")
    if verified != 1:
        return {"ok": True, "stored": 0, "held": True}
    return occupancy.add_labels(str(p["account"]), p.get("labels"))


def _via_of(p, s):
    """Which collector a species row came from (hone-hub-1123). Partner apps name themselves in
    `via` (and `model`); Hone's own rows carry neither and are `hone`."""
    via = str(s.get("via") or "").strip().lower()
    if via in ("hone", "birderlands", "fieldwork_scout"):
        return via
    model = str(p.get("model") or "").strip().lower()
    if model in ("birderlands", "fieldwork_scout"):
        return model
    return "hone"


def add_sighting(body):
    p, pub, verified = verify(body)
    if verified and "home_set" in p:
        with lock:
            db.execute("INSERT OR REPLACE INTO account_home VALUES(?,?,?)", (p["account"], 1 if p["home_set"] else 0, int(time.time())))
            db.commit()
        _homes["t"] = 0
    cell = p["cell"]
    if not h3.is_valid_cell(cell):
        raise ValueError("bad cell")
    res = h3.get_resolution(cell)
    sid = str(p["sid"])[:64]
    source = p.get("source") if p.get("source") in ("phone", "station") else "phone"
    tier = p.get("tier") if p.get("tier") in ("A", "B", "C") else None
    station = str(p.get("station", ""))[:16] if re.fullmatch(r"[0-9a-f]{16}", str(p.get("station", ""))) else None
    rows, extra, colls = [], {}, {}
    for i, s in enumerate(p["species"][:20]):
        lv = hard.parse(s, LATIN)
        if not lv:
            continue
        level, taxon, name, genera = lv
        v = verified
        rng = in_range(cell, name) if level == "species" else hard.taxon_in_range(range_names(cell), genera)
        if v and rng is False:
            # Not recorded in this region (GBIF): "unlikely here". Vagrants happen, so very confident
            # reports are kept as unconfirmed rare (3) and published only once another account or a
            # photo confirms them (4); weaker ones are held back (2). Neither is public until then.
            v = 3 if int(s["conf_q8"]) >= RARE_MIN_Q8 else 2
        hold, pb = None, int(s.get("playback_q8") or 0)
        if v and s.get("fp_match") is True:
            v, hold = 2, "known-recording"      # a known reference recording: never public
        elif v and pb >= hard.PLAYBACK_HOLD_Q8:
            v, hold = hard.HELD_REVIEW, "playback"
        t0 = s.get("t")
        t_first = int(t0) if isinstance(t0, (int, float)) and abs(int(t0) - int(p["window"]) * 900) <= 1800 else None
        coll = _via_of(p, s)                       # hone / birderlands / fieldwork_scout
        via = None if coll == "hone" else coll     # column as on main: NULL for Hone's own rows
        colls[f"{sid}:{i}"] = coll
        src = s.get("src") if s.get("src") in hard.SRCS else None
        extra[f"{sid}:{i}"] = (level, taxon, t_first, pb or None, 1 if s.get("fp_match") is True else 0,
                               1 if s.get("flock") is True else 0, hold, level, via, src)
        rows.append((f"{sid}:{i}", int(p["window"]), cell, res, name, int(s["conf_q8"]),
                     int(s.get("frames", 1)), str(p.get("model", ""))[:64],
                     p["account"], pub, int(time.time()), v, 1 if p.get("show_name") else 0, source, tier, station,
                     via))
    first = []
    a5 = h3.cell_to_parent(cell, 5) if res > 5 else cell
    with lock:
        # Cross-collector dedupe (hone-hub-1123): (account, minute, latin, cell) counts once,
        # whichever app collected it. Only a *different* collector merges: the first row owns the
        # sighting and later collectors just add their via. A collector re-sending the same bird
        # with other evidence still gets its own row. Every via is kept in sighting_vias.
        insert_rows, insert_vias = [], []
        deduped = 0
        for r in rows:
            owner = db.execute(
                "SELECT sid FROM sightings WHERE account=? AND window=? AND latin=? AND cell=? AND COALESCE(via,'hone') <> ? LIMIT 1",
                (r[8], r[1], r[4], r[2], colls[r[0]])).fetchone()
            if owner:
                db.execute("INSERT OR IGNORE INTO sighting_vias(sid, via) VALUES(?,?)", (owner[0], colls[r[0]]))
                deduped += 1
                continue
            insert_rows.append(r)
            insert_vias.append((r[0], colls[r[0]]))
        for r in insert_rows:
            if r[11] not in (1, 4):
                continue
            prior = db.execute("SELECT cell, res FROM sightings WHERE latin=? AND verified IN (1,4) AND account<>? LIMIT 5000",
                               (r[4], r[8])).fetchall()
            mine = db.execute("SELECT 1 FROM sightings WHERE latin=? AND account=? LIMIT 1", (r[4], r[8])).fetchone()
            if not mine and not any((h3.cell_to_parent(c, 5) if rs > 5 else c) == a5 for c, rs in prior):
                first.append(r[4])
        db.executemany("INSERT OR IGNORE INTO sightings(sid,window,cell,res,latin,conf_q8,frames,model,account,pub,received,"
                       "verified,show_name,source,tier,station,via) VALUES(?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?)", insert_rows)
        db.executemany("INSERT OR IGNORE INTO sighting_vias(sid, via) VALUES(?,?)", insert_vias)
        db.executemany("UPDATE sightings SET level=?, taxon=?, t_first=?, playback_q8=?, fp_match=?, flock=?, hold=?, "
                       "earn_class=?, via=?, src=? WHERE sid=?", [(*e, k) for k, e in extra.items()])
        # Occupancy: phones from v8 send their evidence as listening windows ("occ": 1); older
        # phones and camera stations feed it from sightings (positive evidence only).
        if not p.get("occ"):
            for r in insert_rows:
                if extra[r[0]][0] != "species":
                    continue  # occupancy scores species only
                occupancy.ingest_sighting(r[2], r[4], r[5], r[6], r[1], occupancy.listener_of(r[8]), r[11])
        # A rare report is confirmed (4) when a different person reports the same species
        # in the same res-3 area within 72 h (288 windows). Same signing key or linked seat = same person.
        for r in insert_rows:
            if r[11] != 3:
                continue
            c3 = area(r[2])
            others = [o for o in db.execute(
                "SELECT sid, cell, res, account FROM sightings WHERE latin=? AND verified IN (3,4) AND account<>? AND ABS(window-?)<=288",
                (r[4], r[8], r[1])).fetchall()
                if area(o[1]) == c3 and not same_owner(r[8], o[3])]
            if others:
                db.executemany("UPDATE sightings SET verified=4 WHERE sid=?", [(o[0],) for o in others] + [(r[0],)])
        # Broadcast check: the same taxon at the same minute from many accounts far apart (hone_hard.py).
        held = set()
        for r in insert_rows:
            t_first = extra[r[0]][2]
            if t_first is None or r[11] not in (1, 3, 4):
                continue
            for x in hard.crowd_check(db, r[4], t_first, in_range):
                held.add(x)
        if held:
            db.executemany("UPDATE sightings SET verified=?, hold='broadcast' WHERE sid=? AND verified IN (1,3,4)",
                           [(hard.HELD_REVIEW, x) for x in held])
        db.commit()
    _ledger_sync()   # bookkeeping: the new rows and their verdicts land in the observation ledger now
    return {"ok": True, "stored": len(insert_rows), "deduped": deduped, "first_in_area": first,
            "held": len(held), "rows": game.ids_and_status([r[0] for r in insert_rows])}


def chain_rows(body):
    """The account's own earnable bird rows for the chain (bird.* usefulness metrics). Signed by the account's
    posting key like every upload, fresh (ts within 10 min), because it reveals the account's cells."""
    p, _pub, verified = verify(body)
    if p.get("kind") != "chain_rows" or not verified:
        raise ValueError("kind chain_rows, signed by the account's current posting key")
    if abs(int(p.get("ts", 0)) - time.time()) > 600:
        raise ValueError("stale request")
    with lock:
        return hard.chain_rows(db, p["account"], int(p.get("after", 0)), int(time.time()) // 900)


def add_photo(body):
    p, pub, verified = verify(body)
    if not LATIN.match(p["latin"]):
        raise ValueError("bad species")
    if p.get("license") != "UFL" or not p.get("ufl_agreed_ms"):
        raise ValueError("photos are published under UFL; the user must agree first")
    jpeg = base64.b64decode(body["jpeg_b64"])
    if jpeg[:3] != b"\xff\xd8\xff" or len(jpeg) > 3_500_000:
        raise ValueError("jpeg only, max 3.5 MB")
    if b"Exif" in jpeg[:64]:
        raise ValueError("strip EXIF before upload")
    h = hashlib.sha256(jpeg).hexdigest()
    pid = h[:24]
    # Anti-gaming: near-duplicates of any HONE photo or of the species' Wikipedia image are refused.
    dh = dhash(jpeg)
    with lock:
        known = [r[0] for r in db.execute("SELECT dhash FROM photos WHERE dhash IS NOT NULL AND id<>?", (pid,))]
    wiki = wiki_dhash(p["latin"])
    if any(hamming(dh, k) <= DUP_BITS for k in known + ([wiki] if wiki else [])):
        raise ValueError("this photo matches an existing image")
    ev = p.get("evidence") if isinstance(p.get("evidence"), dict) else None
    ev_ok = evidence_ok(ev)
    store_photo(pid, jpeg)
    with lock:
        db.execute("INSERT OR IGNORE INTO photos(id,latin,t,license,account,pub,sha256,received,verified,show_name,ufl_agreed_ms,"
                   "dhash,evidence,evidence_ok) VALUES(?,?,?,?,?,?,?,?,?,?,?,?,?,?)",
                   (pid, p["latin"], int(p["t"]), "UFL", p["account"], pub, h, int(time.time()),
                    verified, 1 if p.get("show_name") else 0, int(p["ufl_agreed_ms"]),
                    dh, json.dumps(ev) if ev else None, 1 if ev_ok else 0))
        # 24 Nov (Birderlands play-test): a player's own photo never confirms their own rare report or releases their
        # own held one. The phone reports the photo's evidence itself, so that would be the player confirming the
        # player. Rare reports need another person (add_sighting); held ones need a Hone review (admin release).
        # With a cell the photo is still a sighting of its own and can name a nearby genus/group record (hone_hard.py).
        added, upgraded = 0, []
        if ev_ok and verified == 1:
            if p.get("cell"):
                added, upgraded = hard.photo_sighting(db, pid, p["latin"], p["account"], pub, p["t"], str(p["cell"]),
                                                      1 if p.get("show_name") else 0, in_range, int(time.time()))
        db.commit()
    return {"ok": True, "id": pid, "url": f"/api/birds/photos/{pid}.jpg", "evidence_ok": ev_ok,
            "sighting": bool(added), "upgraded": len(upgraded)}


# ── photo evidence, duplicates, storage ──────────────────────────────────────────────────
DUP_BITS = 6


def dhash(jpeg, size=8):
    im = Image.open(io.BytesIO(jpeg)).convert("L").resize((size + 1, size), Image.LANCZOS)
    px = list(im.getdata())
    bits = 0
    for r in range(size):
        for c in range(size):
            bits = (bits << 1) | (1 if px[r * (size + 1) + c] > px[r * (size + 1) + c + 1] else 0)
    return f"{bits:016x}"


def hamming(a, b):
    return bin(int(a, 16) ^ int(b, 16)).count("1")


def wiki_dhash(latin):
    with lock:
        r = db.execute("SELECT dhash FROM wiki_hash WHERE latin=?", (latin,)).fetchone()
    if r:
        return r[0]
    h = None
    try:
        s = json.load(urllib.request.urlopen(urllib.request.Request(
            "https://en.wikipedia.org/api/rest_v1/page/summary/" + urllib.parse.quote(latin.replace(" ", "_")),
            headers={"User-Agent": "hone-birds/1 (https://honemesh.net)"}), timeout=20))
        src = (s.get("thumbnail") or {}).get("source")
        if src:
            h = dhash(urllib.request.urlopen(urllib.request.Request(src, headers={"User-Agent": "hone-birds/1"}), timeout=20).read())
    except Exception:
        return None
    with lock:
        db.execute("INSERT OR REPLACE INTO wiki_hash VALUES(?,?)", (latin, h)); db.commit()
    return h


def evidence_ok(ev):
    """In-app capture with plausible distance. Parallax/motion are recorded but not yet enforced
    (thresholds to be set from real examples)."""
    if not ev or not ev.get("in_app") or int(ev.get("frames", 0)) < 2:
        return False
    focus_m, zoom = ev.get("focus_m"), float(ev.get("zoom") or 1.0)
    # a bird filling the frame from under ~0.8 m without zoom is almost always a screen or a print
    if focus_m is not None and float(focus_m) < 0.8 and zoom < 2.0:
        return False
    return True


S4 = None
if os.environ.get("S4_BUCKET"):
    import boto3
    from botocore.config import Config
    S4 = boto3.client("s3", endpoint_url=os.environ["S4_ENDPOINT"],
                      aws_access_key_id=os.environ["S4_ACCESS_KEY"], aws_secret_access_key=os.environ["S4_SECRET_KEY"],
                      region_name=os.environ.get("S4_REGION", "eu-central-1"),
                      config=Config(s3={"addressing_style": "path"}, signature_version="s3v4"))
S4_PREFIX = os.environ.get("S4_PREFIX", "birds/photos/")


def store_photo(pid, jpeg):
    """MEGA S4 when configured (source of truth), plus the local cache used for serving."""
    if S4:
        S4.put_object(Bucket=os.environ["S4_BUCKET"], Key=S4_PREFIX + pid + ".jpg", Body=jpeg, ContentType="image/jpeg")
    with open(os.path.join(DATA, "photos", pid + ".jpg"), "wb") as f:
        f.write(jpeg)


def load_photo(pid):
    f = os.path.join(DATA, "photos", pid + ".jpg")
    if os.path.exists(f):
        with open(f, "rb") as fh:
            return fh.read()
    if S4:
        b = S4.get_object(Bucket=os.environ["S4_BUCKET"], Key=S4_PREFIX + pid + ".jpg")["Body"].read()
        with open(f, "wb") as fh:
            fh.write(b)
        return b
    return None


def q(sql, args=()):
    with lock:
        cur = db.execute(sql, args)
        cols = [c[0] for c in cur.description]
        return [dict(zip(cols, r)) for r in cur.fetchall()]


def public_sighting(r):
    # never return the signing key of anonymous rows (there is none) or receive times
    out = {k: r[k] for k in ("window", "cell", "res", "latin", "conf_q8", "frames")}
    out["cell"] = coarsen(r["cell"], public_res(r["account"])); out["res"] = h3.get_resolution(out["cell"])
    out["account"] = r["account"] if r["show_name"] else None   # verified either way; name only on opt-in
    out["rare"] = {3: "unconfirmed", 4: "confirmed"}.get(r["verified"])
    out["source"] = r.get("source") or "phone"
    if r.get("level") and r["level"] != "species":
        out["level"] = r["level"]
    if r.get("flock"):
        out["flock"] = True
    if r.get("upgraded_from"):
        out["upgraded"] = True
    if r.get("tier"):
        out["tier"] = r["tier"]
    return out


class H(BaseHTTPRequestHandler):
    server_version = "hone-birds/1"

    def _v1(self, method):
        """HONE data API v1: authenticate the partner key, admit, and map /api/v1/... onto the internal route.
        Returns True when a response was already sent."""
        self._api = None
        u = urlparse(self.path)
        if not api.is_v1(u.path):
            return False
        sub = api.strip(u.path)
        if method == "GET" and sub in ("", "/"):
            self._send(200, api.index()); return True
        if sub.startswith("/console/") or sub.startswith("/billing/webhook/"):
            self._console(method, sub); return True
        if method == "POST" and sub == "/accounts/attest":   # a partner vouches for a phone's chain account (free)
            try:
                ctx = api.authenticate(self.headers)
                n = int(self.headers.get("Content-Length", 0))
                if n <= 0 or n > 4096:
                    self._send(413, {"error": "body size"}); return True
                self._send(200, accounts.attest(ctx["partner"], json.loads(self.rfile.read(n))))
            except api.ApiError as e:
                self._send(e.code, {"error": str(e)})
            except PermissionError as e:
                self._send(403, {"error": str(e)})
            except Exception as e:
                self._send(400, {"error": str(e)[:200]})
            return True
        if method == "POST" and sub == "/birds/recordings/import":   # a partner moves its players' signed clips (free)
            err = None
            try:
                ctx = api.authenticate(self.headers)
                if ctx["partner"] not in recordings.IMPORT_PARTNERS:
                    err = (403, "this partner can't import recordings")
            except api.ApiError as e:
                err = (e.code, str(e))
            if err:   # read the upload first, so the client sees the answer instead of a reset connection
                n = int(self.headers.get("Content-Length", 0))
                if 0 < n <= recordings.MAX_AUDIO + 256 * 1024:
                    self.rfile.read(n)
                self._send(err[0], {"error": err[1]}); return True
            self._recordings_post("/api/birds/recordings", source="import:" + ctx["partner"]); return True
        if method == "GET" and sub == "/birds/listening/daily":   # N4: trusted partners only (player places at res 7)
            try:
                ctx = api.authenticate(self.headers)
                if ctx["partner"] not in recordings.IMPORT_PARTNERS:
                    self._send(403, {"error": "this partner can't read players' listening"}); return True
                self._send(200, game.listening_daily({k: v[0] for k, v in parse_qs(u.query).items()}))
            except api.ApiError as e:
                self._send(e.code, {"error": str(e)})
            except ValueError as e:
                self._send(400, {"error": str(e)[:200]})
            return True
        if method == "GET" and sub == "/birds/heard-days":   # Birderlands' patches and claims from Hone's verdicts (24 Nov)
            try:
                ctx = api.authenticate(self.headers)
                if ctx["partner"] not in recordings.IMPORT_PARTNERS:
                    self._send(403, {"error": "this partner can't read players' listening"}); return True
                self._send(200, game.heard_days({k: v[0] for k, v in parse_qs(u.query).items()}))
            except api.ApiError as e:
                self._send(e.code, {"error": str(e)})
            except ValueError as e:
                self._send(400, {"error": str(e)[:200]})
            return True
        if method == "GET" and sub == "/live":
            q = {k: v[0] for k, v in parse_qs(u.query).items()}
            try:
                if self.headers.get("Authorization", "").startswith("Bearer hk_"):
                    ctx = api.authenticate(self.headers)
                    api.admit(ctx, "feed")
                    self._api = (ctx, "feed")
                    self._send(200, provider.live(q.get("res", 7), q.get("hours", 24), keyed=True)); return True
                self._send(200, provider.live(q.get("res", 5), q.get("hours", 24))); return True
            except api.ApiError as e:
                self._api = None; self._send(e.code, {"error": str(e)}); return True
            except ValueError as e:
                self._api = None; self._send(400, {"error": str(e)}); return True
        try:
            ctx = api.authenticate(self.headers)
            if method == "GET" and sub == "/usage":
                self._send(200, api.usage(ctx)); return True
            r = api.route(method, u.path)
            if not r:
                self._send(404, {"error": "no such v1 route", "see": "GET /api/v1"}); return True
            api.admit(ctx, r[1])
        except api.ApiError as e:
            self._send(e.code, {"error": str(e)}); return True
        self.path = r[0] + (("?" + u.query) if u.query else "")
        self._api = (ctx, r[1])
        return False

    def _console(self, method, sub):
        """Buyer console and payment webhooks (hone_console.py, hone_pay.py)."""
        try:
            raw = b""
            if method == "POST":
                n = int(self.headers.get("Content-Length", 0))
                if n > 65536:
                    return self._send(413, {"error": "body size"})
                raw = self.rfile.read(n) if n > 0 else b""
            if method == "POST" and sub.startswith("/billing/webhook/"):
                return self._send(200, pay.webhook(sub.rsplit("/", 1)[1], raw, self.headers))
            body = json.loads(raw) if raw else {}
            if method == "POST" and sub == "/console/login":
                ip = client_ip(self.headers, self.client_address[0])
                if limited("console:" + ip, 30, 3600):
                    return self._send(429, {"error": "slow down"})
                return self._send(200, console.login(body))
            if method == "POST" and sub == "/console/signup":
                ip = client_ip(self.headers, self.client_address[0])
                if limited("signup:" + ip, 5, 3600):
                    return self._send(429, {"error": "Too many new accounts from here. Please try again in an hour."})
                return self._send(200, console.signup(body))
            if method == "POST" and sub in ("/console/reset/start", "/console/reset/finish"):
                ip = client_ip(self.headers, self.client_address[0])
                if limited("reset:" + ip, 20, 3600):
                    return self._send(429, {"error": "Too many tries from here. Please try again in an hour."})
                return self._send(200, (accounts.reset_start if sub.endswith("start") else accounts.reset_finish)(body))
            h = console.auth(self.headers)
            if method == "POST" and sub == "/console/delete":
                return self._send(200, accounts.delete_me(h, body))
            if method == "POST" and sub in ("/console/verify", "/console/resend"):
                return self._send(200, (console.verify if sub == "/console/verify" else console.resend)(h, body))
            if method == "GET" and sub == "/console/shares":
                return self._send(200, provider.shares(h))
            if method == "POST" and sub == "/console/shares":
                return self._send(200, provider.share_set(h, body))
            if method == "POST" and sub == "/console/logout":
                return self._send(200, console.logout(self.headers))
            if method == "GET" and sub == "/console/me":
                return self._send(200, console.me(h))
            if method == "GET" and sub == "/console/provider":
                return self._send(200, provider.provider(h))
            if method == "GET" and sub == "/console/friends":
                return self._send(200, provider.friends(h))
            if method == "GET" and sub == "/console/circle":
                return self._send(200, provider.circle(h))
            fm = re.fullmatch(r"/console/friends/([a-z0-9][a-z0-9._-]{0,31})/provider", sub)
            if method == "GET" and fm:
                return self._send(200, provider.friend_view(h, fm.group(1)))
            ff = {"/console/friends/request": provider.friend_request, "/console/friends/answer": provider.friend_answer,
                  "/console/friends/remove": provider.friend_remove}.get(sub)
            if method == "POST" and ff:
                return self._send(200, ff(h, body))
            if method == "POST" and sub == "/console/partners":
                return self._send(200, console.create_partner(h, body))
            m = re.fullmatch(r"/console/partners/([a-z0-9-]{2,32})(/keys|/keys/revoke|/topup)?", sub)
            if m:
                p, act = m.groups()
                if method == "GET" and act is None:
                    return self._send(200, console.partner_view(h, p))
                fn = {"/keys": console.new_key, "/keys/revoke": console.revoke_key, "/topup": console.topup}.get(act)
                if method == "POST" and fn:
                    return self._send(200, fn(h, p, body))
            return self._send(404, {"error": "not found"})
        except accounts.AuthError as e:
            return self._send(401, {"error": str(e)})
        except PermissionError as e:
            return self._send(401, {"error": str(e)})
        except LookupError as e:
            return self._send(404, {"error": str(e)})
        except Exception as e:
            return self._send(400, {"error": str(e)[:200]})

    def _send(self, code, obj=None, raw=None, ctype="application/json"):
        ctx = getattr(self, "_api", None)
        if ctx and code < 300:
            try:
                api.meter(*ctx)
            except Exception as e:  # metering must never break a response
                sys.stderr.write("api meter: %s\n" % str(e)[:120])
        self._api = None
        data = raw if raw is not None else json.dumps(obj).encode()
        self.send_response(code)
        self.send_header("Content-Type", ctype)
        self.send_header("Content-Length", str(len(data)))
        self.send_header("Access-Control-Allow-Origin", "*")
        if raw is not None:
            self.send_header("Cache-Control", "public, max-age=86400")
        self.end_headers()
        self.wfile.write(data)

    def log_message(self, fmt, *a):  # no IPs in logs
        sys.stderr.write("%s %s\n" % (self.command, self.path.split("?")[0]))

    def do_POST(self):
        if self._v1("POST"):
            return
        if urlparse(self.path).path == "/api/birds/voicecheck":
            return self._voicecheck()
        ip = client_ip(self.headers, self.client_address[0])
        if not self._api and limited(ip):
            return self._send(429, {"error": "slow down"})
        if urlparse(self.path).path.startswith("/api/birds/recordings"):
            return self._recordings_post(urlparse(self.path).path)
        n = int(self.headers.get("Content-Length", 0))
        if n <= 0 or n > MAX_BODY:
            return self._send(413, {"error": "body size"})
        try:
            body = json.loads(self.rfile.read(n))
            path = urlparse(self.path).path
            if path.startswith("/api/accounts/"):
                return self._send(200, self._accounts_post(path, body))
            if path == "/api/devices/status":
                return self._send(200, devices.post_status(body, n))
            if path == "/api/flipper/frames":
                return self._send(200, devices.post_frames(body))
            if path == "/api/coverage/summaries":
                return self._send(200, devices.post_coverage(body))
            if path == "/api/devices/admin/seat-keys":
                if not devices.admin(self.headers):
                    return self._send(403, {"error": "forbidden"})
                return self._send(200, devices.admin_bind(body))
            if path == "/api/birds/sightings":
                return self._send(200, add_sighting(body))
            if path == "/api/birds/sightings/mine":
                p, _pub, v = verify(body)
                return self._send(200, game.sightings_mine(p, v))
            if path == "/api/birds/insects/mine":
                return self._send(200, insects.mine(body))
            if path == "/api/birds/insects/reports":
                return self._send(200, insects.add_report(body))
            if path == "/api/birds/photos":
                return self._send(200, add_photo(body))
            if path == "/api/birds/windows":
                return self._send(200, add_window(body))
            if path == "/api/birds/chain_rows":
                return self._send(200, chain_rows(body))
            if path == "/api/birds/labels":
                return self._send(200, add_labels(body))
            if path == "/api/birds/admin/release":
                if not devices.admin(self.headers):
                    return self._send(403, {"error": "forbidden"})
                with lock:
                    n = db.execute("UPDATE sightings SET verified=1, hold='released' WHERE sid=? AND verified=?",
                                   (str(body.get("sid", ""))[:96], hard.HELD_REVIEW)).rowcount
                    db.commit()
                _ledger_sync()   # the ledger records the new verdict and decided-at
                return self._send(200, {"ok": True, "released": n})
            if path == "/api/birds/admin/ledger/sync":
                if not devices.admin(self.headers):
                    return self._send(403, {"error": "forbidden"})
                out = ledger.run_backfill() if body.get("full") else ledger.sync()
                return self._send(200, {"ok": True, "sync": out, "status": ledger.status()})
            if path.startswith("/api/birds/admin/api/"):
                token = os.environ.get("HONE_BIRDS_ADMIN_TOKEN", "")
                if not token or not hmac.compare_digest(self.headers.get("X-Hone-Admin", ""), token):
                    return self._send(403, {"error": "forbidden"})
                fn = {"partners": api.admin_partner, "keys": api.admin_key, "keys/revoke": api.admin_revoke,
                      "credit": api.admin_credit, "members": console.admin_member,
                      "invoices/paid": lambda b: pay.mark_paid(str(b.get("invoice")), b.get("ref", ""), "admin"),
                      "invoices/void": lambda b: pay.void(str(b.get("invoice")), "admin"),
                      }.get(path[len("/api/birds/admin/api/"):])
                if not fn:
                    return self._send(404, {"error": "not found"})
                return self._send(200, fn(body))
            if path == "/api/birds/admin/posting-keys":
                # Refreshed by the n8n workflow "HONE: birds posting-key refresh" on grouchly.
                token = os.environ.get("HONE_BIRDS_ADMIN_TOKEN", "")
                if not token or not hmac.compare_digest(self.headers.get("X-Hone-Admin", ""), token):
                    return self._send(403, {"error": "forbidden"})
                keys = {str(a): str(k).lower() for a, k in body.items() if re.fullmatch(r"[0-9a-fA-F]{64}", str(k))}
                if len(keys) < 10:
                    raise ValueError("refusing a suspiciously small key table")
                tmp = KEYS_FILE + ".tmp"
                with open(tmp, "w") as f:
                    json.dump(keys, f)
                os.replace(tmp, KEYS_FILE)
                # Rows held back because the account was unknown become public once it is known.
                with lock:
                    for acct, pub in keys.items():
                        db.execute("UPDATE sightings SET verified=1 WHERE verified=0 AND account=? AND lower(pub)=?", (acct, pub))
                        db.execute("UPDATE photos SET verified=1 WHERE verified=0 AND account=? AND lower(pub)=?", (acct, pub))
                    db.commit()
                recordings.relink(lambda a, p: keys.get(a) == str(p or "").lower())
                _ledger_sync()   # rows that were held for an unknown account are public now
                return self._send(200, {"ok": True, "accounts": len(keys)})
            return self._send(404, {"error": "not found"})
        except accounts.AuthError as e:
            return self._send(401, {"error": str(e)[:200]})
        except PermissionError as e:
            return self._send(429, {"error": str(e)[:200]})
        except Exception as e:
            # Rejects are logged (path + reason only, no IPs) so a silent phone can be told
            # apart from a refused one.
            sys.stderr.write("REJECT %s: %s\n" % (urlparse(self.path).path, str(e)[:160]))
            return self._send(400, {"error": str(e)[:200]})

    def _voicecheck(self):
        # Library clips only, and only from services on this machine (Birderlands' server): Caddy always adds
        # X-Forwarded-For, so anything that came in from outside is refused.
        if self.client_address[0] != "127.0.0.1" or self.headers.get("X-Forwarded-For"):
            return self._send(403, {"error": "local callers only"})
        n = int(self.headers.get("Content-Length", 0))
        if n <= 0 or n > MAX_BODY:
            return self._send(413, {"error": "body size"})
        try:
            body = json.loads(self.rfile.read(n))
            return self._send(200, voicecheck.check_clip(base64.b64decode(body["audio_b64"])))
        except Exception as e:
            return self._send(400, {"error": str(e)[:200], "speech": None})

    def _recordings_post(self, path, source="player"):
        """Library recordings (hone_recordings.py): intake (multipart or JSON), mine, withdraw."""
        n = int(self.headers.get("Content-Length", 0))
        if n <= 0 or n > recordings.MAX_AUDIO + 256 * 1024:
            return self._send(413, {"error": "body size"})
        try:
            raw = self.rfile.read(n)
            if path == "/api/birds/recordings":
                env, audio = recordings.parse_body(self.headers.get("Content-Type", ""), raw)
                return self._send(200, recordings.add(env, audio, source))
            if path == "/api/birds/recordings/mine":
                return self._send(200, recordings.mine(json.loads(raw)))
            m = re.fullmatch(r"/api/birds/recordings/(rec_[0-9a-f]{20})/withdraw", path)
            if m:
                return self._send(200, recordings.withdraw(m.group(1), json.loads(raw)))
            if path == "/api/birds/recordings/admin/review":
                if not devices.admin(self.headers):
                    return self._send(403, {"error": "forbidden"})
                return self._send(200, recordings.review(json.loads(raw)))
            return self._send(404, {"error": "not found"})
        except LookupError as e:
            return self._send(404, {"error": str(e)[:200]})
        except Exception as e:
            sys.stderr.write("REJECT %s: %s\n" % (path, str(e)[:160]))
            return self._send(400, {"error": str(e)[:200]})

    def _accounts_post(self, path, body):
        if path == "/api/accounts/signup":
            return accounts.signup(body)
        if path == "/api/accounts/login":
            return accounts.login(body)
        if path == "/api/accounts/google":
            return accounts.google(body)
        if path.startswith("/api/accounts/web/"):
            return web.post(path, body, self.headers)
        if path == "/api/accounts/admin/plan":
            if not devices.admin(self.headers):
                raise accounts.AuthError("forbidden")
            return accounts.admin_plan(body)
        if path == "/api/accounts/admin/delete":
            if not devices.admin(self.headers):
                raise accounts.AuthError("forbidden")
            return accounts.admin_delete(body)
        if path in ("/api/accounts/code/start", "/api/accounts/code/finish"):
            ip = self.headers.get("X-Forwarded-For", self.client_address[0]).split(",")[0]
            if limited("code:" + ip, 30, 3600):
                raise accounts.Refused("Too many tries from here. Please try again in an hour.")
            return accounts.code_start(body) if path.endswith("start") else accounts.code_finish(body, ip)
        if path == "/api/accounts/reset/start":
            return accounts.reset_start(body)
        if path == "/api/accounts/reset/finish":
            return accounts.reset_finish(body)
        if path == "/api/accounts/admin/outbox/ack":
            if not devices.admin(self.headers):
                raise accounts.AuthError("forbidden")
            return accounts.ack(body.get("ids") or [])
        h = accounts.auth(self.headers)
        if path == "/api/accounts/verify":
            return accounts.verify(h, body)
        if path == "/api/accounts/resend":
            return accounts.resend(h)
        if path == "/api/accounts/logout":
            return accounts.logout(self.headers)
        if path == "/api/accounts/delete":
            return accounts.delete_me(h, body)
        if path == "/api/accounts/chain":
            return accounts.link_chain(h, body)
        raise ValueError("not found")

    def do_PUT(self):
        n = int(self.headers.get("Content-Length", 0))
        if n <= 0 or n > 512 * 1024:
            return self._send(413, {"error": "body size"})
        try:
            if urlparse(self.path).path != "/api/accounts/me":
                return self._send(404, {"error": "not found"})
            return self._send(200, accounts.put_me(accounts.auth(self.headers), json.loads(self.rfile.read(n))))
        except accounts.AuthError as e:
            return self._send(401, {"error": str(e)})
        except Exception as e:
            sys.stderr.write("REJECT %s: %s\n" % (urlparse(self.path).path, str(e)[:160]))
            return self._send(400, {"error": str(e)[:200]})

    def do_GET(self):
        if self._v1("GET"):
            return
        u = urlparse(self.path)
        a = {k: v[0] for k, v in parse_qs(u.query).items()}
        path = u.path
        try:
            if path.startswith("/api/birds/x/"):   # chain data: only through /v1 with a key
                if not getattr(self, "_api", None):
                    return self._send(404, {"error": "not found"})
                if path == "/api/birds/x/sensors":
                    s = provider.chain_sensors()
                    if s is None:
                        return self._send(503, {"error": "chain node unreachable"})
                    return self._send(200, {"count": len(s), "sensors": s})
                if path.startswith("/api/birds/x/sensors/"):
                    sid = path[len("/api/birds/x/sensors/"):]
                    if not re.fullmatch(r"[A-Za-z0-9_./-]{1,96}", sid) or ".." in sid:
                        raise ValueError("bad sensor id")
                    d = provider._node_get("/api/sensor/" + quote(sid, safe=""))
                    try:
                        d["usefulness"] = provider._node_get("/api/sensor/usefulness/" + quote(sid, safe=""))
                    except Exception:
                        pass
                    return self._send(200, d)
                if path == "/api/birds/x/chain/activity":
                    return self._send(200, provider._node_get("/api/explorer/activity"))
                return self._send(404, {"error": "not found"})
            if path == "/api/birds/insects/area":
                return self._send(200, insects.area(a.get("cell"), a.get("week")))
            if path.startswith("/api/birds/insects/reports/"):
                try:
                    return self._send(200, insects.verdict(path.rsplit("/", 1)[1]))
                except LookupError:
                    return self._send(404, {"error": "no such session"})
            if path == "/api/birds/insects/health":
                return self._send(200, insects.health())
            if path == "/api/birds/occupancy":
                return self._send(200, {"cell": a["cell"], "species": occupancy.area_view(a["cell"])})
            if path == "/api/birds/spots":
                c = a["cell"]
                if not h3.is_valid_cell(c) or h3.get_resolution(c) != 7:
                    raise ValueError("cell must be an H3 res-7 cell")
                return self._send(200, {"cell": c, "days": 30, "spots": spots(c)})
            if path == "/api/birds/catch_prior":
                # Ornigo encounter: the prior a catch starts from (season/range kind, this species'
                # calibration temperature, and how established it is in this res-7 area).
                cell, latin = a["cell"], a["latin"]
                if not h3.is_valid_cell(cell) or h3.get_resolution(cell) > 7 or not LATIN.match(latin):
                    raise ValueError("cell must be an H3 cell of res <= 7 and latin a species name")
                _, _, kind, _ = occupancy.prior(cell, latin, time.time())
                here = [v for v in occupancy.area_view(cell) if v["latin"] == latin]
                return self._send(200, {"latin": latin, "kind": kind, "prior_p": occupancy.PRIOR_P[kind],
                                        "T": round(occupancy.temperature(latin), 3),
                                        "area_p": here[0]["p"] if here else 0.0,
                                        "status": here[0]["status"] if here else None})
            if path == "/api/birds/occupancy/map":
                res = int(a.get("res", 7))
                if res not in (5, 7):
                    raise ValueError("res must be 5 or 7")
                return self._send(200, occupancy.map_cells(res))
            if path == "/api/birds/occupancy/changes":
                return self._send(200, occupancy.changes(int(a.get("since", 0)), int(a.get("limit", 500))))
            if path == "/api/birds/sightings":
                rows = q("SELECT * FROM sightings WHERE verified IN (1,4) AND window>=? ORDER BY window DESC LIMIT ?",
                         (int(a.get("since", 0)), min(int(a.get("limit", 500)), 2000)))
                return self._send(200, [public_sighting(r) for r in rows])
            if path == "/api/birds/species":
                rows = q("""SELECT latin, COUNT(*) sightings, COUNT(DISTINCT cell) cells,
                            MAX(window) last_window, MIN(window) first_window,
                            SUM(verified=4) rare
                            FROM sightings WHERE verified IN (1,4) GROUP BY latin ORDER BY sightings DESC""")
                photos = {r["latin"]: r["n"] for r in q("SELECT latin, COUNT(*) n FROM photos WHERE hidden=0 AND verified=1 GROUP BY latin")}
                for r in rows:
                    r["photos"] = photos.get(r["latin"], 0)
                return self._send(200, rows)
            m = re.match(r"^/api/birds/species/(.+)$", path)
            if m:
                latin = unquote(m.group(1))
                s = q("SELECT * FROM sightings WHERE verified IN (1,4) AND latin=? ORDER BY window DESC LIMIT 500", (latin,))
                p = q("SELECT id, t, license, evidence_ok, CASE WHEN show_name=1 THEN account END account FROM photos"
                      " WHERE latin=? AND hidden=0 AND verified=1 ORDER BY t DESC LIMIT 100", (latin,))
                for r in p:
                    r["url"] = f"/api/birds/photos/{r['id']}.jpg"
                return self._send(200, {"latin": latin, "sightings": [public_sighting(r) for r in s], "photos": p})
            if path == "/api/birds/map":
                res = int(a.get("res", 5))
                if res not in (3, 5, 7, 9):
                    raise ValueError("res must be 3, 5, 7 or 9")
                sql = "SELECT cell, res, latin, account FROM sightings WHERE verified IN (1,4) AND window>=?"
                args = [int(a.get("since", 0))]
                if a.get("species"):
                    sql += " AND latin=?"; args.append(a["species"])
                agg = {}
                for r in q(sql, args):
                    c = coarsen(coarsen(r["cell"], public_res(r["account"])), res)
                    e = agg.setdefault(c, {"cell": c, "sightings": 0, "species": set()})
                    e["sightings"] += 1; e["species"].add(r["latin"])
                out = [{"cell": e["cell"], "sightings": e["sightings"], "species": len(e["species"])} for e in agg.values()]
                return self._send(200, out)
            m = re.match(r"^/api/birds/photos/([0-9a-f]{24})\.jpg$", path)
            if m:
                hidden = q("SELECT hidden, verified FROM photos WHERE id=?", (m.group(1),))
                if not hidden or hidden[0]["hidden"] or not hidden[0]["verified"]:
                    return self._send(404, {"error": "not found"})
                b = load_photo(m.group(1))
                if b is None:
                    return self._send(404, {"error": "not found"})
                return self._send(200, raw=b, ctype="image/jpeg")
            m = re.match(r"^/api/birds/call/(.+)$", path)
            if m:
                latin = unquote(m.group(1))
                ip = client_ip(self.headers, self.client_address[0])
                if not getattr(self, "_api", None) and limited("xc:" + ip, 60, 3600):  # partner calls: plan limits instead
                    return self._send(429, {"error": "slow down"})
                try:
                    recs = xc_calls(latin)
                except LookupError as e:
                    return self._send(503, {"error": str(e)})
                return self._send(200, {"latin": latin, "source": "xeno-canto.org",
                                        "use": "reference listening only; played unmodified", "recordings": recs})
            if path == "/api/birds/range":
                if "country" in a:
                    return self._send(200, game.country_range(a["country"]))
                c3, names = species_range(a["cell"])
                out = {"cell": c3, "radius_km": RANGE_KM, "source": "GBIF.org occurrences", "species": names}
                if a.get("counts") == "1":
                    rows = game.with_counts(c3, names)
                    if rows is None:   # range cached before counts were kept: rebuild in the background
                        with lock:
                            db.execute("UPDATE ranges SET updated=0 WHERE cell=?", (c3,)); db.commit()
                        in_range(c3, "")
                        out["counts"] = "building"
                    else:
                        out["species"] = rows
                return self._send(200, out)
            if path.startswith("/api/accounts/mine/") or path == "/api/accounts/web/tokens":
                try:
                    return self._send(200, web.get(path, a, self.headers))
                except accounts.AuthError as e:
                    return self._send(401, {"error": str(e)})
                except LookupError:
                    return self._send(404, {"error": "not found"})
            if path == "/api/accounts/me":
                try:
                    return self._send(200, accounts.me(accounts.auth(self.headers), devices.online))
                except accounts.AuthError as e:
                    return self._send(401, {"error": str(e)})
            if path == "/api/accounts/admin/outbox":
                if not devices.admin(self.headers):
                    return self._send(403, {"error": "forbidden"})
                return self._send(200, accounts.outbox())
            m = re.match(r"^/api/accounts/ref/([a-z0-9._-]{1,32})$", path)
            if m:
                return self._send(200, {"ok": accounts.ref_ok(m.group(1)), "ref": m.group(1)})
            if path == "/api/devices/status" or path.startswith("/api/devices/status/"):
                out = devices.get_status(path, a, self.headers)
                return self._send(200, out) if out is not None else self._send(404, {"error": "not found"})
            m = re.match(r"^/api/devices/seals/([^/]+)$", path)
            if m:
                return self._send(200, devices.get_seals(unquote(m.group(1))))
            if path == "/api/birds/admin/ledger/status":
                if not devices.admin(self.headers):
                    return self._send(403, {"error": "forbidden"})
                return self._send(200, ledger.status())
            if path == "/api/birds/admin/ledger/verdicts":
                if not devices.admin(self.headers):
                    return self._send(403, {"error": "forbidden"})
                return self._send(200, {"verdicts": ledger.verdicts(
                    account=a.get("account"), obs_type=a.get("type") or a.get("obs_type"),
                    status=a.get("status"), cell=a.get("cell"), since=int(a.get("since", 0) or 0),
                    limit=int(a.get("limit", 500) or 500))})
            if path == "/api/birds/admin/ledger/fresh":
                if not devices.admin(self.headers):
                    return self._send(403, {"error": "forbidden"})
                return self._send(200, {"freshness": ledger.freshness(a.get("cell"),
                                                                     a.get("type") or a.get("obs_type"))})
            if path == "/api/birds/admin/held":
                if not devices.admin(self.headers):
                    return self._send(403, {"error": "forbidden"})
                return self._send(200, {"held": q("SELECT sid, window, latin, level, hold, playback_q8, fp_match FROM sightings "
                                                  "WHERE verified IN (2,5) AND hold IS NOT NULL ORDER BY window DESC LIMIT 500")})
            if path == "/api/devices/admin/unbound":
                if not devices.admin(self.headers):
                    return self._send(403, {"error": "forbidden"})
                return self._send(200, devices.unbound())
            if path == "/api/flipper/frames":
                return self._send(200, devices.get_frames(a))
            if path == "/api/coverage/map":
                return self._send(200, devices.get_coverage_map(a))
            if path == "/api/flipper/map":
                return self._send(200, devices.get_frames_map(a))
            if path == "/api/birds/protected":
                return self._send(200, protected.protected(a))
            mr = re.fullmatch(r"/api/birds/recordings/(rec_[0-9a-f]{20})", path)
            if mr:
                try:
                    return self._send(200, recordings.get(mr.group(1)))
                except LookupError as e:
                    return self._send(404, {"error": str(e)})
            if path == "/api/birds/recordings/health":
                return self._send(200, recordings.stats())
            if path == "/api/birds/mapconfig":
                # Basemap for the website maps. Keyless OpenStreetMap by default; a keyed provider comes from the env
                # (HONE_MAP_TILES may hold a key, so it is never written into a page).
                return self._send(200, {"url": os.environ.get("HONE_MAP_TILES", "https://tile.openstreetmap.org/{z}/{x}/{y}.png"),
                                        "attribution": os.environ.get("HONE_MAP_ATTRIBUTION",
                                                                      "© <a href=\"https://www.openstreetmap.org/copyright\">OpenStreetMap</a> contributors"),
                                        "maxZoom": int(os.environ.get("HONE_MAP_MAXZOOM", "19"))})
            if path == "/api/birds/health":
                return self._send(200, {"ok": True, "sightings": q("SELECT COUNT(*) n FROM sightings")[0]["n"],
                                        "photos": q("SELECT COUNT(*) n FROM photos")[0]["n"]})
            return self._send(404, {"error": "not found"})
        except Exception as e:
            return self._send(400, {"error": str(e)[:200]})


if __name__ == "__main__":
    recheck_confirms()
    if os.environ.get("HONE_LEDGER", "1") == "1":
        ledger.start()   # first pass backfills every stored record, then fills live every 60 s
    ThreadingHTTPServer(("127.0.0.1", PORT), H).serve_forever()
