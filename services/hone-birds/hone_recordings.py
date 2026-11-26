"""Library recordings intake (Birderlands N5, order hone-bl-recordings-1116, Josh 16 Nov: all Library recordings go to
Hone, the testers' existing clips too). Hone holds the only copy of the audio and gives the verdict; the game reads it.

POST /api/birds/recordings          multipart/form-data: "envelope" (JSON) + "audio" (WAV, mono, 32 kHz).
                                    (Also JSON {"envelope", "audio_b64"} for clients without multipart.)
     envelope = {"payload": canonical JSON, "pub", "sig", "key"?: "posting"|"seat"}, signed like a sighting.
     payload  = {"kind":"recording","account","sha256","seconds","latin","grade"?,"cell" (H3 res <= 9),"t" (unix
                 minute),"model","terms":"library-terms@<version>","voices_removed":true}
     -> {"id","status":"accepted|checking|held","reason"}. Idempotent on (account, sha256): a resend gets the same id.
     New clips must carry at least HONE_LIBRARY_TERMS_MIN ("library-terms@1.2") when that is set; imports keep the
     version each clip was recorded under.
GET  /api/birds/recordings/<id>     -> {"id","status","grade","reason","terms"}   (no account, no place, no audio)
POST /api/birds/recordings/mine     signed {"kind":"recordings_mine","account","since"?,"ts"} -> the player's own rows
POST /api/birds/recordings/<id>/withdraw  signed {"kind":"recording_withdraw","account","id","ts"}: deletes the audio;
                                    only the verdict record and the hash stay.
POST /api/v1/birds/recordings/import  the same body, server to server with the partner's API key (Birderlands moving
                                    the testers' existing clips). Same checks on the player's original signature;
                                    no per-IP limit. Delete your copy only after "accepted" or "checking" comes back
                                    with the same sha256.

Hone's checks (OURS):
- the signature, the account's key (posting key on chain, or a seat linked to the account), sha256 of the audio;
- WAV: RIFF/WAVE, PCM 16/24-bit or float32, mono, 32 kHz, 0.5-60 s and the length the payload says (+-1 s);
- voices_removed true, a Library Terms version, cell res <= 9, t not in the future;
- then, in the background: Hone's own speech check (hone_voicecheck, Silero VAD). Speech anywhere -> "held", and
  the audio is deleted (Hone keeps no human voices). Species not in the area's range -> stays "checking" for a
  person to look at; in range -> "accepted".
Status: accepted | checking (being checked, or waiting for review) | held (with a reason) | withdrawn.
"grade" is the grade the phone sent (evidence); Hone's verdict is the status.
"""
import base64, hashlib, json, os, re, secrets, struct, sys, threading, time
from email.parser import BytesParser
from email.policy import HTTP

import h3

MAX_AUDIO = 4 * 1024 * 1024          # 60 s of 32 kHz 16-bit mono is 3.84 MB
MAX_S, MIN_S, RATE = 60, 0.5, 32000
TERMS = re.compile(r"^library-terms@[0-9A-Za-z._-]{1,24}$")
TERMS_MIN = os.environ.get("HONE_LIBRARY_TERMS_MIN", "").strip()   # e.g. library-terms@1.2
LATIN = re.compile(r"^[A-Z][a-z]+( [a-z][a-z-]+)?$")
CAP_MB = int(os.environ.get("HONE_RECORDINGS_MAX_MB", "500"))   # disk guard (the box is small): refuse new audio past this
IMPORT_PARTNERS = {p.strip() for p in os.environ.get("HONE_IMPORT_PARTNERS", "birderlands").split(",") if p.strip()}

_db = _lock = _verify = _in_range = _voicecheck = None
_dir = None
_q = []
_kick = threading.Event()


def init(db, lock, data_dir, verify_env, in_range, voicecheck):
    global _db, _lock, _verify, _in_range, _voicecheck, _dir
    _db, _lock, _verify, _in_range, _voicecheck = db, lock, verify_env, in_range, voicecheck
    _dir = os.path.join(data_dir, "recordings")
    os.makedirs(_dir, exist_ok=True)
    db.executescript("""
    CREATE TABLE IF NOT EXISTS recordings(id TEXT PRIMARY KEY, account TEXT, sha256 TEXT, seconds REAL, latin TEXT,
      grade TEXT, cell TEXT, res INTEGER, t INTEGER, model TEXT, terms TEXT, status TEXT, reason TEXT, pub TEXT,
      keytype TEXT, envelope TEXT, source TEXT, received INTEGER, checked INTEGER, has_audio INTEGER DEFAULT 1,
      UNIQUE(account, sha256));
    CREATE INDEX IF NOT EXISTS rec_acct ON recordings(account, received);
    """)
    db.commit()
    for (rid,) in db.execute("SELECT id FROM recordings WHERE status='checking' AND checked IS NULL"):
        _q.append(rid)   # restart: finish the checks that were waiting
    threading.Thread(target=_worker, daemon=True, name="recordings").start()
    _kick.set()


def _path(sha):
    return os.path.join(_dir, sha[:2], sha + ".wav")


def _used_mb():
    with _lock:
        n = _db.execute("SELECT COALESCE(SUM(seconds),0) FROM recordings WHERE has_audio=1").fetchone()[0]
    return n * RATE * 2 / 1e6


# ── parsing ──────────────────────────────────────────────────────────────────────────────
def parse_body(ctype, raw):
    """(envelope dict, audio bytes) from multipart/form-data or JSON."""
    if ctype.startswith("multipart/form-data"):
        msg = BytesParser(policy=HTTP).parsebytes(b"Content-Type: " + ctype.encode() + b"\r\n\r\n" + raw)
        parts = {p.get_param("name", header="content-disposition"): p.get_payload(decode=True) for p in msg.iter_parts()}
        if "envelope" not in parts or "audio" not in parts:
            raise ValueError('multipart parts "envelope" and "audio" required')
        return json.loads(parts["envelope"]), parts["audio"] or b""
    b = json.loads(raw)
    env = b.get("envelope")
    return (json.loads(env) if isinstance(env, str) else env), base64.b64decode(b.get("audio_b64") or "")


def _terms_ver(terms):
    """(1, 2) for "library-terms@1.2"; the digits of the version, left to right."""
    return tuple(int(x) for x in re.findall(r"[0-9]+", terms))


def wav_info(a):
    """(seconds) for a mono 32 kHz PCM16/24 or float32 WAV; raises ValueError otherwise."""
    if len(a) < 44 or a[:4] != b"RIFF" or a[8:12] != b"WAVE":
        raise ValueError("audio must be a WAV file")
    i, fmt, data_n = 12, None, None
    while i + 8 <= len(a):
        cid, n = a[i:i + 4], struct.unpack("<I", a[i + 4:i + 8])[0]
        if cid == b"fmt ":
            fmt = struct.unpack("<HHIIHH", a[i + 8:i + 24])
        elif cid == b"data":
            data_n = min(n, len(a) - i - 8)
            break
        i += 8 + n + (n & 1)
    if not fmt or data_n is None:
        raise ValueError("WAV without fmt or data")
    tag, ch, rate, _bps, align, bits = fmt
    if tag == 0xFFFE:   # WAVE_FORMAT_EXTENSIBLE: take the sub-format from the extension
        tag = struct.unpack("<H", a[a.find(b"fmt ") + 32:a.find(b"fmt ") + 34])[0]
    if ch != 1 or rate != RATE:
        raise ValueError("audio must be mono, 32 kHz")
    if not ((tag == 1 and bits in (16, 24)) or (tag == 3 and bits == 32)):
        raise ValueError("audio must be PCM 16/24-bit or float32")
    return data_n / (rate * align)


# ── intake ───────────────────────────────────────────────────────────────────────────────
def add(env, audio, source="player"):
    if not audio or len(audio) > MAX_AUDIO:
        raise ValueError("audio must be 1 byte to 4 MB")
    p, ps, keytype, pub, verified = _verify(env)
    if p.get("kind") != "recording":
        raise ValueError('kind must be "recording"')
    acct = p["account"]
    sha = hashlib.sha256(audio).hexdigest()
    if str(p.get("sha256", "")).lower() != sha:
        raise ValueError("sha256 does not match the audio")
    with _lock:
        old = _db.execute("SELECT id, status, reason FROM recordings WHERE account=? AND sha256=?", (acct, sha)).fetchone()
    if old:
        return {"id": old[0], "status": old[1], "reason": old[2], "duplicate": True}
    if p.get("voices_removed") is not True:
        raise ValueError("voices_removed must be true (voices are removed on the phone first)")
    terms = str(p.get("terms", ""))
    if not TERMS.match(terms):
        raise ValueError('terms must be "library-terms@<version>"')
    if source == "player" and TERMS_MIN and _terms_ver(terms) < _terms_ver(TERMS_MIN):
        # A new clip must carry the Library Terms the players agreed to. Imports keep the version each clip was
        # recorded under (Josh, 16 Nov: nothing needs re-consent but updating the Terms), so they skip this.
        raise ValueError("these Library Terms are out of date; please update the app")
    secs = wav_info(audio)
    if not (MIN_S <= secs <= MAX_S):
        raise ValueError(f"clip must be {MIN_S}-{MAX_S} s")
    try:
        if abs(float(p.get("seconds")) - secs) > 1.0:
            raise ValueError
    except (TypeError, ValueError):
        raise ValueError("seconds does not match the audio")
    latin = str(p.get("latin", ""))
    if not LATIN.match(latin):
        raise ValueError("latin must be a scientific name")
    cell = str(p.get("cell", ""))
    try:
        res = h3.get_resolution(cell)
        if not h3.is_valid_cell(cell) or res > 9:
            raise ValueError
    except Exception:
        raise ValueError("cell must be an H3 cell of res <= 9")
    t = int(p.get("t", 0))
    if t <= 0 or t > time.time() / 60 + 10:
        raise ValueError("t must be a unix minute, not in the future")
    if _used_mb() + len(audio) / 1e6 > CAP_MB:
        raise ValueError("recordings storage is full right now; please try again later")
    rid = "rec_" + secrets.token_hex(10)
    status, reason = ("checking", None) if verified else ("held", "this key isn't linked to the account yet")
    path = _path(sha)
    os.makedirs(os.path.dirname(path), exist_ok=True)
    with open(path + ".tmp", "wb") as f:
        f.write(audio)
    os.replace(path + ".tmp", path)
    with _lock:
        _db.execute("INSERT INTO recordings(id,account,sha256,seconds,latin,grade,cell,res,t,model,terms,status,reason,pub,"
                    "keytype,envelope,source,received) VALUES(?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?)",
                    (rid, acct, sha, round(secs, 2), latin, str(p.get("grade") or "")[:16] or None, cell, res, t,
                     str(p.get("model", ""))[:64], terms, status, reason, pub, keytype, json.dumps(env), source, int(time.time())))
        _db.commit()
    if verified:
        _q.append(rid); _kick.set()
    return {"id": rid, "status": status, "reason": reason}


def relink(known):
    """Keys became known (posting-key table refresh, or a seat bound): recordings held only because the key wasn't
    linked yet get checked now. known(account, pub) -> bool."""
    with _lock:
        rows = _db.execute("SELECT id, account, pub FROM recordings WHERE status='held' AND checked IS NULL AND has_audio=1").fetchall()
    ids = [(r[0],) for r in rows if known(r[1], r[2])]
    if not ids:
        return 0
    with _lock:
        _db.executemany("UPDATE recordings SET status='checking', reason=NULL WHERE id=?", ids)
        _db.commit()
    _q.extend(i for (i,) in ids)
    _kick.set()
    return len(ids)


# ── Hone's checks, one at a time in the background ───────────────────────────────────────
def _set(rid, status, reason, drop_audio=False):
    with _lock:
        r = _db.execute("SELECT sha256, status FROM recordings WHERE id=?", (rid,)).fetchone()
        if not r or r[1] == "withdrawn":
            return
        _db.execute("UPDATE recordings SET status=?, reason=?, checked=? WHERE id=?", (status, reason, int(time.time()), rid))
        if drop_audio:
            _db.execute("UPDATE recordings SET has_audio=0 WHERE id=?", (rid,))
        _db.commit()
    if drop_audio:
        try:
            os.remove(_path(r[0]))
        except OSError:
            pass


def check(rid):
    with _lock:
        r = _db.execute("SELECT sha256, cell, latin, status FROM recordings WHERE id=?", (rid,)).fetchone()
    if not r or r[3] != "checking":
        return
    try:
        with open(_path(r[0]), "rb") as f:
            audio = f.read()
    except OSError:
        return _set(rid, "held", "audio missing")
    try:
        v = _voicecheck(audio)
    except Exception as e:
        sys.stderr.write("recordings: voice check failed: %s\n" % str(e)[:120])
        return   # stays "checking"; retried on the next restart
    if v.get("speech"):
        at = ", ".join(f"{b['start_s']} s" for b in v.get("speech_blocks", [])[:3])
        return _set(rid, "held", f"speech heard ({at}); the audio was deleted", drop_audio=True)
    ok = _in_range(r[1], r[2])
    if ok is None:
        _q.append(rid)   # range for this area is being fetched; look again shortly
        return
    if ok:
        return _set(rid, "accepted", None)
    _set(rid, "checking", "not known in this area: waiting for review")


def _worker():
    while True:
        _kick.wait(30)
        _kick.clear()
        while _q:
            rid = _q.pop(0)
            try:
                check(rid)
            except Exception as e:
                sys.stderr.write("recordings: check: %s\n" % str(e)[:120])
            if rid in _q:   # waiting on a range fetch: don't spin
                time.sleep(2)


def review(b):
    """Admin: settle a recording waiting for review. {id, status: accepted|held, reason?}"""
    rid, st = str(b.get("id", "")), str(b.get("status", ""))
    if st not in ("accepted", "held"):
        raise ValueError("status accepted or held")
    _set(rid, st, str(b.get("reason") or "")[:200] or None)
    return get(rid)


# ── reads ────────────────────────────────────────────────────────────────────────────────
def get(rid):
    with _lock:
        r = _db.execute("SELECT id, status, grade, reason, terms FROM recordings WHERE id=?", (str(rid)[:40],)).fetchone()
    if not r:
        raise LookupError("no such recording")
    return {"id": r[0], "status": r[1], "grade": r[2], "reason": r[3], "terms": r[4]}


def _fresh(p, kind):
    if p.get("kind") != kind:
        raise ValueError(f'kind must be "{kind}"')
    if abs(int(p.get("ts", 0)) - time.time()) > 600:
        raise ValueError("stale request")


def mine(env):
    p, _ps, _k, _pub, verified = _verify(env)
    _fresh(p, "recordings_mine")
    if not verified:
        raise ValueError("signed by the account's posting key or a linked seat")
    with _lock:
        rows = _db.execute("SELECT id, status, grade, reason, latin, seconds, t, terms, sha256, received FROM recordings "
                           "WHERE account=? AND received >= ? ORDER BY received LIMIT 5000",
                           (p["account"], int(p.get("since", 0)))).fetchall()
    return {"account": p["account"], "rows": [
        {"id": r[0], "status": r[1], "grade": r[2], "reason": r[3], "latin": r[4], "seconds": r[5], "t": r[6], "terms": r[7],
         "sha256": r[8], "received": r[9]} for r in rows]}


def withdraw(rid, env):
    p, _ps, _k, _pub, verified = _verify(env)
    _fresh(p, "recording_withdraw")
    if not verified or p.get("id") != rid:
        raise ValueError("signed by the account's posting key or a linked seat, for this id")
    with _lock:
        r = _db.execute("SELECT sha256 FROM recordings WHERE id=? AND account=?", (rid, p["account"])).fetchone()
        if not r:
            raise LookupError("no such recording")
        _db.execute("UPDATE recordings SET status='withdrawn', reason='withdrawn by the player', has_audio=0, envelope=NULL "
                    "WHERE id=?", (rid,))
        _db.commit()
    try:
        os.remove(_path(r[0]))
    except OSError:
        pass
    return {"id": rid, "status": "withdrawn"}


def stats():
    with _lock:
        rows = _db.execute("SELECT status, COUNT(*) FROM recordings GROUP BY status").fetchall()
    return {"by_status": dict(rows), "audio_mb": round(_used_mb(), 1), "cap_mb": CAP_MB}
