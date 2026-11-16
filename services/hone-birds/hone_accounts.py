"""HONE app accounts (email + password), served by the birds indexer process.

App profile only: name, life list, settings, linked devices. Nothing here goes on chain; the
email never leaves this database. Passwords: argon2id. Email verification by a 6-digit code,
sent from an outbox drained by AgentMail (AGENTMAIL_HONEHELP key, inbox HONE_MAIL_INBOX,
default honehelp@agentmail.to); without a key, by a webhook (HONE_MAIL_WEBHOOK) or the admin outbox API.
The log names outbox ids and HTTP codes only, never an address or a code.
Unverified accounts work; sign-in on another phone is the same either way.

API (JSON):
  POST /api/accounts/signup   {name,email,password,ref,consent:true,consent_text,seat:<seat envelope>,
                               kind?:"personal"|"business", business?:{name,places:[...]}}
  POST /api/accounts/login    {email,password,seat}
  (website sign-up, no phone: POST /api/v1/console/signup, hone_console.py)
  Both accept an optional "chain": {"handle":"josh", "proof":{payload,pub,sig}} or {"handle","attest":"<token>"}.
  With proof the email account IS the chain account (same handle, data, console membership); an existing
  u-... account on that email is merged into the chain handle at login. Proof a: the handle's posting key
  signs {"kind":"chain_link","handle","email_sha","ts"}. Proof b: a partner (API key) calls
  POST /api/v1/accounts/attest {handle,email_sha,seat_pub,evidence:"same-device"} -> {attest}, single use, 15 min.
  Accounts linked by b have chain_proof "partner"; anything that pays should require "posting".
  POST /api/accounts/reset/request {email}  -> {ok} always (a 6-digit code goes to the account's email)
  POST /api/accounts/reset/confirm {email,code,password}   (also under /api/v1/console/reset/*)
  POST /api/accounts/delete   {password}                   (Bearer) delete my account;  POST .../admin/delete {email} (X-Hone-Admin)
  POST /api/accounts/verify   {code}                      (Bearer)
  POST /api/accounts/resend   {}                          (Bearer)
  GET  /api/accounts/me                                   (Bearer) profile + devices
  PUT  /api/accounts/me       {name?,life_list?,settings?,kind?,business?} (Bearer)
  POST /api/accounts/logout                               (Bearer)
  GET  /api/accounts/admin/outbox        (X-Hone-Admin)   unsent mail, for n8n
  POST /api/accounts/admin/outbox/ack    {ids:[...]}      (X-Hone-Admin)
  GET  /api/accounts/ref/<code>          is this invite code valid? {ok, ref}
  POST /api/accounts/admin/plan {email,plan,note}  (X-Hone-Admin) give an address a plan, now or at sign-up

Account kind: "personal" or "business", chosen at the first sign-up (null = older account, not asked
yet). A business has a public name and the kinds of place it is (restaurant, eco site, ...). Its
plan says what it pays; "free_partner" is a business that never pays (test partners).
The seat envelope: {"payload": canonical {"kind":"seat_link","seat_pub","email_sha","label","ts"},
"key":"seat","pub","sig"} signed by the phone's device key; it links that device to the account.
"""
import hashlib, hmac, json, os, re, secrets, threading, time, urllib.error, urllib.parse, urllib.request

from argon2 import PasswordHasher
from argon2.exceptions import VerifyMismatchError, InvalidHashError
from nacl.signing import VerifyKey

ph = PasswordHasher()   # argon2id, library defaults (t=3, m=64 MiB, p=4)
EMAIL = re.compile(r"^[^@\s]{1,64}@[^@\s]{1,189}\.[^@\s]{2,}$")
REF = re.compile(r"^[a-z0-9][a-z0-9._-]{0,31}$")
LATIN = re.compile(r"^[A-Z][a-z]+ [a-z][a-z-]+$")
TMP = re.compile(r"^u-[0-9a-f]{10}$")   # a handle made by sign-up, not a chain account
KINDS = ("personal", "business")
PLACES = ("restaurant", "hotel", "farm", "eco", "school", "shop", "office", "other")
PLANS = ("free_partner",)
NODE = os.environ.get("HONE_NODE_URL", "http://127.0.0.1:4242")
SESSION_S = 180 * 86400
CODE_S = 10 * 60          # codes expire after 10 minutes
RESEND_GAP_S = 60         # at most one new code a minute
RESEND_MAX_HOUR = 5       # and at most 5 codes an hour per account
OUTBOX_KEEP_S = 3600
AGENTMAIL_API = "https://api.agentmail.to/v0"
_mail_kick = threading.Event()

_db = _lock = _bind = _posting_key = None
_ref_cache = {}
_login_rate = {}
_code_rate = {}   # handle -> [window start, codes sent]


class AuthError(Exception):
    """Missing or expired session (401)."""


class Refused(ValueError):
    """A message safe to show the user (never contains the email or password)."""


def init(db, lock, bind, posting_key=lambda a: None):
    global _db, _lock, _bind, _posting_key
    _db, _lock, _bind, _posting_key = db, lock, bind, posting_key
    db.executescript("""
    CREATE TABLE IF NOT EXISTS users(handle TEXT PRIMARY KEY, email TEXT UNIQUE, pw TEXT, name TEXT, ref TEXT,
      verified INTEGER DEFAULT 0, consent_text TEXT, consent_ms INTEGER, created INTEGER,
      life_list TEXT DEFAULT '[]', settings TEXT DEFAULT '{}');
    CREATE TABLE IF NOT EXISTS user_codes(handle TEXT PRIMARY KEY, code_hash TEXT, expires INTEGER, tries INTEGER DEFAULT 0);
    CREATE TABLE IF NOT EXISTS user_sessions(token_hash TEXT PRIMARY KEY, handle TEXT, created INTEGER, expires INTEGER);
    CREATE TABLE IF NOT EXISTS user_seats(handle TEXT, seat_pub TEXT, label TEXT, linked INTEGER, PRIMARY KEY(handle, seat_pub));
    CREATE TABLE IF NOT EXISTS mail_outbox(id INTEGER PRIMARY KEY AUTOINCREMENT, to_email TEXT, subject TEXT, body TEXT,
      kind TEXT, created INTEGER, sent INTEGER DEFAULT 0);
    CREATE TABLE IF NOT EXISTS reset_codes(handle TEXT PRIMARY KEY, code_hash TEXT, expires INTEGER, tries INTEGER DEFAULT 0);
    CREATE TABLE IF NOT EXISTS chain_attest(token_hash TEXT PRIMARY KEY, partner TEXT, handle TEXT, email_sha TEXT, seat_pub TEXT, expires INTEGER);
    CREATE TABLE IF NOT EXISTS plan_grants(email_sha TEXT PRIMARY KEY, plan TEXT, note TEXT, created INTEGER);
    """)
    cols = {r[1] for r in db.execute("PRAGMA table_info(users)")}
    for c, d in (("kind", "TEXT"), ("business", "TEXT DEFAULT '{}'"), ("plan", "TEXT DEFAULT ''"), ("plan_note", "TEXT DEFAULT ''"), ("chain_proof", "TEXT DEFAULT ''")):
        if c not in cols:
            db.execute(f"ALTER TABLE users ADD COLUMN {c} {d}")
    db.commit()
    if _agentmail_key():
        threading.Thread(target=_mail_loop, daemon=True, name="agentmail").start()


def _h(s):
    return hashlib.sha256(s.encode()).hexdigest()


def _norm_email(e):
    e = str(e or "").strip().lower()
    if len(e) > 254 or not EMAIL.match(e):
        raise Refused("Please enter a valid email address.")
    return e


def ref_ok(ref):
    """'none' (community pool) or an account that exists on chain (cached 1 h)."""
    if ref == "none":
        return True
    if not REF.match(ref):
        return False
    c = _ref_cache.get(ref)
    if c and time.time() - c[0] < 3600:
        return c[1]
    try:
        with urllib.request.urlopen(f"{NODE}/api/account/{ref}", timeout=5) as r:
            ok = r.status == 200 and json.loads(r.read()).get("account") == ref
    except Exception:
        ok = False
    _ref_cache[ref] = (time.time(), ok)
    return ok


def _kind(b):
    """(kind, business json) from a request; kind None when the client didn't ask (older apps)."""
    k = b.get("kind")
    if k is None:
        return None, "{}"
    if k not in KINDS:
        raise Refused("Please choose personal or business.")
    if k == "personal":
        return k, "{}"
    biz = b.get("business") if isinstance(b.get("business"), dict) else {}
    name = re.sub(r"[\x00-\x1f<>]", "", str(biz.get("name", ""))).strip()[:60]
    if len(name) < 2:
        raise Refused("Please enter the business name.")
    places = [p for p in (biz.get("places") or []) if p in PLACES][:3] or ["other"]
    return k, json.dumps({"name": name, "places": places})


def _apply_grant(handle, email):
    with _lock:
        g = _db.execute("SELECT plan, note FROM plan_grants WHERE email_sha=?", (_h(email),)).fetchone()
        if g:
            _db.execute("UPDATE users SET plan=?, plan_note=? WHERE handle=?", (g[0], g[1], handle))
            _db.commit()


def admin_plan(b):
    """Give an address a plan. Applies now if the account exists, else when it signs up."""
    email = _norm_email(b.get("email"))
    plan = str(b.get("plan", ""))
    if plan not in PLANS:
        raise Refused("Unknown plan.")
    note = re.sub(r"[\x00-\x1f<>]", "", str(b.get("note", "")))[:200]
    with _lock:
        _db.execute("INSERT OR REPLACE INTO plan_grants VALUES(?,?,?,?)", (_h(email), plan, note, int(time.time())))
        r = _db.execute("SELECT handle FROM users WHERE email=?", (email,)).fetchone()
        _db.commit()
    if r:
        _apply_grant(r[0], email)
    return {"ok": True, "applied": bool(r)}


def _seat(env, email):
    """Verify the device-key proof; returns (seat_pub, label)."""
    if not isinstance(env, dict) or env.get("key") != "seat":
        raise Refused("This app version can't link the phone. Please update HONE.")
    ps, pub, sig = env.get("payload"), str(env.get("pub", "")).lower(), str(env.get("sig", ""))
    try:
        VerifyKey(bytes.fromhex(pub)).verify(ps.encode(), bytes.fromhex(sig))
        p = json.loads(ps)
    except Exception:
        raise Refused("Couldn't link this phone. Please try again.")
    if p.get("kind") != "seat_link" or p.get("seat_pub") != pub or p.get("email_sha") != _h(email) \
            or abs(int(p.get("ts", 0)) - time.time()) > 900:
        raise Refused("Couldn't link this phone. Check the phone's date and time, then try again.")
    return pub, str(p.get("label", ""))[:40]


def _link(handle, pub, label):
    with _lock:
        _db.execute("INSERT OR REPLACE INTO user_seats VALUES(?,?,?,?)", (handle, pub, label, int(time.time())))
        _db.commit()
    _bind(handle, pub, "app-account")   # this device's uploads now count as this account's


def _session(handle):
    tok = secrets.token_urlsafe(32)
    now = int(time.time())
    with _lock:
        _db.execute("INSERT INTO user_sessions VALUES(?,?,?,?)", (_h(tok), handle, now, now + SESSION_S))
        _db.execute("DELETE FROM user_sessions WHERE expires < ?", (now,))
        _db.commit()
    return tok


def _user(handle):
    with _lock:
        r = _db.execute("SELECT handle,email,name,ref,verified,life_list,settings,created,kind,business,plan,plan_note,chain_proof "
                        "FROM users WHERE handle=?", (handle,)).fetchone()
    if not r:
        return None
    return {"handle": r[0], "email": r[1], "name": r[2], "ref": r[3], "verified": bool(r[4]),
            "life_list": json.loads(r[5] or "[]"), "settings": json.loads(r[6] or "{}"), "created": r[7],
            "kind": r[8], "business": json.loads(r[9] or "{}") or None, "plan": r[10] or "", "plan_note": r[11] or "", "chain_proof": r[12] or ""}


def auth(headers):
    a = headers.get("Authorization", "")
    if not a.startswith("Bearer "):
        raise AuthError("Please sign in again.")
    with _lock:
        r = _db.execute("SELECT handle FROM user_sessions WHERE token_hash=? AND expires>?", (_h(a[7:].strip()), int(time.time()))).fetchone()
    if not r:
        raise AuthError("Please sign in again.")
    return r[0]


def _queue_code(handle, email, name):
    code = f"{secrets.randbelow(1_000_000):06d}"
    now = int(time.time())
    w = _code_rate.get(handle)
    _code_rate[handle] = [w[0], w[1] + 1] if w and now - w[0] < 3600 else [now, 1]
    body = (f"Hi {name or 'there'},\n\nYour HONE code is {code}. Enter it in the app to finish signing up.\n\n"
            "The code works for 10 minutes. If you didn't sign up for HONE, you can ignore this email.\n\n"
            "HONE · https://honemesh.net")
    with _lock:
        _db.execute("INSERT OR REPLACE INTO user_codes VALUES(?,?,?,0)", (handle, _h(handle + code), now + CODE_S))
        _db.execute("DELETE FROM mail_outbox WHERE to_email=? AND kind='verify' AND sent=0", (email,))
        _db.execute("INSERT INTO mail_outbox(to_email,subject,body,kind,created) VALUES(?,?,?,?,?)",
                    (email, f"Your HONE code is {code}", body, "verify", now))
        _db.commit()
    if _agentmail_key():
        _mail_kick.set()
        return
    hook = os.environ.get("HONE_MAIL_WEBHOOK", "")
    if hook:
        threading.Thread(target=_push_outbox, args=(hook,), daemon=True).start()


def _push_outbox(hook):
    for m in outbox():
        try:
            req = urllib.request.Request(hook, data=json.dumps({"to": m["to"], "subject": m["subject"], "text": m["text"]}).encode(),
                                         headers={"Content-Type": "application/json",
                                                  "X-Hone-Mail": os.environ.get("HONE_MAIL_WEBHOOK_TOKEN", "")})
            with urllib.request.urlopen(req, timeout=10) as r:
                if r.status < 300:
                    ack([m["id"]])
        except Exception:
            pass


def _agentmail_key():
    # The key was pasted with a BOM and a CR: strip both, plus spaces and quotes.
    return os.environ.get("AGENTMAIL_HONEHELP", "").replace("\ufeff", "").strip().strip("'\"").strip()


def _agentmail_send(m, key, inbox):
    """POST /v0/inboxes/{inbox}/messages/send. Returns the HTTP status (0 = network error)."""
    data = json.dumps({"to": [m["to"]], "subject": m["subject"], "text": m["text"]}).encode()
    req = urllib.request.Request(f"{AGENTMAIL_API}/inboxes/{urllib.parse.quote(inbox)}/messages/send", data=data,
                                 headers={"Authorization": f"Bearer {key}", "Content-Type": "application/json"})
    try:
        with urllib.request.urlopen(req, timeout=15) as r:
            return r.status
    except urllib.error.HTTPError as e:
        return e.code
    except Exception:
        return 0


def flush_agentmail():
    """Send every unsent outbox row. 2xx and final 4xx leave the outbox; 429/5xx/network retry later."""
    key = _agentmail_key()
    if not key:
        return {"sent": 0, "refused": 0, "retry": 0}
    inbox = os.environ.get("HONE_MAIL_INBOX", "honehelp@agentmail.to")
    n = {"sent": 0, "refused": 0, "retry": 0}
    for m in outbox():
        code = _agentmail_send(m, key, inbox)
        if 200 <= code < 300:
            ack([m["id"]]); n["sent"] += 1
            print(f"mail: outbox {m['id']} sent", flush=True)
        elif 400 <= code < 500 and code != 429:
            ack([m["id"]]); n["refused"] += 1
            print(f"mail: outbox {m['id']} refused HTTP {code}", flush=True)
        else:
            n["retry"] += 1
            print(f"mail: outbox {m['id']} retry (HTTP {code})", flush=True)
    return n


def _mail_loop():
    while True:
        try:
            flush_agentmail()
        except Exception as e:
            print(f"mail: flush failed: {type(e).__name__}", flush=True)
        _mail_kick.wait(60)
        _mail_kick.clear()


def outbox():
    now = int(time.time())
    with _lock:
        _db.execute("DELETE FROM mail_outbox WHERE sent=1 OR created < ?", (now - OUTBOX_KEEP_S,))
        _db.commit()
        rows = _db.execute("SELECT id,to_email,subject,body FROM mail_outbox WHERE sent=0 ORDER BY id LIMIT 50").fetchall()
    return [{"id": r[0], "to": r[1], "subject": r[2], "text": r[3]} for r in rows]


def ack(ids):
    ids = [int(i) for i in ids][:100]
    with _lock:
        _db.executemany("DELETE FROM mail_outbox WHERE id=?", [(i,) for i in ids])
        _db.commit()
    return {"ok": True, "acked": len(ids)}


def _new_user(b, email, claim=None):
    """Checks and creates the account row; the caller links a phone (app) or not (website)."""
    pw = str(b.get("password", ""))
    if len(pw) < 10 or len(pw) > 200:
        raise Refused("Please use a password of at least 10 characters.")
    if b.get("consent") is not True:
        raise Refused("Please tick the box to continue.")
    ref = str(b.get("ref") or "none").strip().lower()
    if not ref_ok(ref):
        raise Refused("That invite code wasn't found. Check it, or leave it empty.")
    name = re.sub(r"[\x00-\x1f<>]", "", str(b.get("name", "")))[:40].strip()
    kind, biz = _kind(b)
    with _lock:
        if _db.execute("SELECT 1 FROM users WHERE email=?", (email,)).fetchone():
            raise Refused("That email already has an account. Tap \"I already have an account\" to sign in.")
        handle = claim[0] if claim else "u-" + secrets.token_hex(5)
        if claim and _db.execute("SELECT 1 FROM users WHERE handle=?", (handle,)).fetchone():
            raise Refused("That chain account already has a sign-in. Tap \"I already have an account\" to sign in.")
        _db.execute("INSERT INTO users(handle,email,pw,name,ref,verified,consent_text,consent_ms,created,kind,business,chain_proof) "
                    "VALUES(?,?,?,?,?,0,?,?,?,?,?,?)",
                    (handle, email, ph.hash(pw), name, ref, str(b.get("consent_text", ""))[:300], int(time.time() * 1000),
                     int(time.time()), kind, biz, claim[1] if claim else ""))
        _db.commit()
    _apply_grant(handle, email)
    _queue_code(handle, email, name)
    return handle


def signup(b):
    email = _norm_email(b.get("email"))
    pub, label = _seat(b.get("seat"), email)
    handle = _new_user(b, email, _chain(b, email, pub))
    _link(handle, pub, label)
    return {"token": _session(handle), "user": _public(_user(handle))}


def web_signup(b):
    """Sign up on the website, with no phone yet. Signing in on a phone later links that phone (and the
    chain account it runs as) to this account. Returns the new handle."""
    return _new_user(b, _norm_email(b.get("email")))


def login(b):
    email = _norm_email(b.get("email"))
    w = _login_rate.get(email)
    now = time.time()
    if w and now - w[0] < 3600 and w[1] >= 10:
        raise Refused("Too many tries. Please wait an hour and try again.")
    with _lock:
        r = _db.execute("SELECT handle, pw FROM users WHERE email=?", (email,)).fetchone()
    ok = False
    if r:
        try:
            ok = ph.verify(r[1], str(b.get("password", "")))
        except (VerifyMismatchError, InvalidHashError):
            ok = False
    if not ok:
        _login_rate[email] = [w[0], w[1] + 1] if w and now - w[0] < 3600 else [now, 1]
        raise Refused("Wrong email or password.")
    _login_rate.pop(email, None)
    if ph.check_needs_rehash(r[1]):
        with _lock:
            _db.execute("UPDATE users SET pw=? WHERE handle=?", (ph.hash(str(b.get("password", ""))), r[0])); _db.commit()
    pub, label = _seat(b.get("seat"), email)
    handle = r[0]
    claim = _chain(b, email, pub)
    if claim and claim[0] != handle:
        if not TMP.match(handle):
            raise Refused("This email is already tied to a different chain account.")
        _merge(handle, claim[0])
        handle = claim[0]
    if claim:
        with _lock:
            _db.execute("UPDATE users SET chain_proof=? WHERE handle=? AND (chain_proof='' OR ?='posting')", (claim[1], handle, claim[1]))
            _db.commit()
    _link(handle, pub, label)
    return {"token": _session(handle), "user": _public(_user(handle))}


def verify(handle, b):
    code = re.sub(r"\D", "", str(b.get("code", "")))
    with _lock:
        r = _db.execute("SELECT code_hash, expires, tries FROM user_codes WHERE handle=?", (handle,)).fetchone()
        if not r or r[1] < time.time() or r[2] >= 5:
            raise Refused("That code has expired. Tap \"Send a new code\".")
        if not hmac.compare_digest(r[0], _h(handle + code)):
            _db.execute("UPDATE user_codes SET tries=tries+1 WHERE handle=?", (handle,)); _db.commit()
            raise Refused("That code is wrong. Check the email and try again.")
        _db.execute("UPDATE users SET verified=1 WHERE handle=?", (handle,))
        _db.execute("DELETE FROM user_codes WHERE handle=?", (handle,))
        _db.commit()
    return _public(_user(handle))


def resend(handle):
    u = _user(handle)
    if u["verified"]:
        return {"ok": True, "verified": True}
    with _lock:
        r = _db.execute("SELECT expires FROM user_codes WHERE handle=?", (handle,)).fetchone()
    now = time.time()
    if r and r[0] - CODE_S > now - RESEND_GAP_S:
        raise Refused("A code was just sent. Please wait a minute.")
    w = _code_rate.get(handle)
    if w and now - w[0] < 3600 and w[1] >= RESEND_MAX_HOUR:
        raise Refused("Too many codes sent. Please wait an hour and try again.")
    _queue_code(handle, u["email"], u["name"])
    return {"ok": True}


def _public(u):
    return {k: u[k] for k in ("handle", "email", "name", "ref", "verified", "kind", "business", "plan", "plan_note", "chain_proof")}


def me(handle, device_latest):
    u = _user(handle)
    with _lock:
        seats = _db.execute("SELECT seat_pub, label, linked FROM user_seats WHERE handle=? ORDER BY linked", (handle,)).fetchall()
    devs = []
    for pub, label, linked in seats:
        online = device_latest(handle, pub[:16])
        devs.append({"device": pub[:16], "label": label, "linked": linked, "online": online})
    out = _public(u)
    out.update({"life_list": u["life_list"], "settings": u["settings"], "devices": devs})
    return out


def put_me(handle, b):
    sets, args = [], []
    if "name" in b:
        sets.append("name=?"); args.append(re.sub(r"[\x00-\x1f<>]", "", str(b["name"]))[:40].strip())
    if "life_list" in b:
        ll = [{"latin": x["latin"], "first_ms": int(x.get("first_ms", 0))} for x in (b["life_list"] or [])[:5000]
              if isinstance(x, dict) and LATIN.match(str(x.get("latin", "")))]
        sets.append("life_list=?"); args.append(json.dumps(ll))
    if "settings" in b:
        s = json.dumps(b["settings"] if isinstance(b["settings"], dict) else {})
        if len(s) > 4096:
            raise Refused("Settings too large.")
        sets.append("settings=?"); args.append(s)
    if "kind" in b:
        kind, biz = _kind(b)
        sets += ["kind=?", "business=?"]; args += [kind, biz]
    if sets:
        with _lock:
            _db.execute(f"UPDATE users SET {','.join(sets)} WHERE handle=?", (*args, handle)); _db.commit()
    return {"ok": True}


def logout(headers):
    a = headers.get("Authorization", "")
    with _lock:
        _db.execute("DELETE FROM user_sessions WHERE token_hash=?", (_h(a[7:].strip()),)); _db.commit()
    return {"ok": True}


# ---- chain identity: an email account can BE a chain account -------------------------------------------------

# every table that names an account handle: (table, column)
HANDLE_REFS = (("user_codes", "handle"), ("reset_codes", "handle"), ("user_sessions", "handle"), ("user_seats", "handle"),
               ("api_members", "handle"), ("api_console_sessions", "handle"), ("web_sessions", "handle"),
               ("friends", "requester"), ("friends", "target"), ("friend_shares", "owner"), ("friend_shares", "friend"),
               ("seat_keys", "account"))


def _on_chain(handle):
    if not REF.match(handle) or TMP.match(handle) or not _posting_key(handle):
        raise Refused("That chain account wasn't found.")


def _chain(b, email, seat_pub):
    """Verify an optional chain claim. Returns (handle, "posting"|"partner"), or None when none was made."""
    c = b.get("chain")
    if c in (None, "", {}):
        return None
    if not isinstance(c, dict):
        raise Refused("Couldn't verify the chain account.")
    handle = str(c.get("handle", "")).strip().lower()
    _on_chain(handle)
    now = time.time()
    if isinstance(c.get("proof"), dict):
        pr = c["proof"]
        try:
            ps, pub = pr["payload"], str(pr.get("pub", "")).lower()
            if pub != _posting_key(handle):
                raise ValueError
            VerifyKey(bytes.fromhex(pub)).verify(ps.encode(), bytes.fromhex(str(pr.get("sig", ""))))
            p = json.loads(ps)
        except Exception:
            raise Refused("Couldn't verify the chain account. Check the key and try again.")
        if p.get("kind") != "chain_link" or p.get("handle") != handle or p.get("email_sha") != _h(email) \
                or abs(int(p.get("ts", 0)) - now) > 900:
            raise Refused("Couldn't verify the chain account. Check the phone's date and time, then try again.")
        return handle, "posting"
    tok = str(c.get("attest", ""))
    if tok:
        with _lock:   # single use: the row goes whether or not it matches
            r = _db.execute("SELECT handle, email_sha, seat_pub FROM chain_attest WHERE token_hash=? AND expires>?",
                            (_h(tok), int(now))).fetchone()
            _db.execute("DELETE FROM chain_attest WHERE token_hash=?", (_h(tok),))
            _db.commit()
        if r and tuple(r) == (handle, _h(email), seat_pub):
            return handle, "partner"
        raise Refused("That link has expired. Please try again.")
    raise Refused("Couldn't verify the chain account.")


def attest(partner, b):
    """A partner server vouches that a player made this link from the HONE app on the same phone. One use, 15 min."""
    handle = str(b.get("handle", "")).strip().lower()
    _on_chain(handle)
    esha, seat = str(b.get("email_sha", "")).lower(), str(b.get("seat_pub", "")).lower()
    if not (re.fullmatch(r"[0-9a-f]{64}", esha) and re.fullmatch(r"[0-9a-f]{64}", seat)) or b.get("evidence") != "same-device":
        raise Refused('handle, email_sha, seat_pub and evidence "same-device" are required.')
    tok, now = secrets.token_urlsafe(24), int(time.time())
    with _lock:
        _db.execute("DELETE FROM chain_attest WHERE expires<?", (now,))
        _db.execute("INSERT INTO chain_attest VALUES(?,?,?,?,?,?)", (_h(tok), partner, handle, esha, seat, now + 900))
        _db.commit()
    return {"attest": tok, "expires_s": 900}


def _merge(old, new):
    """Fold the sign-up account `old` (u-...) into the chain handle `new`."""
    with _lock:
        if _db.execute("SELECT 1 FROM users WHERE handle=?", (new,)).fetchone():
            raise Refused("That chain account already has a sign-in.")
        _db.execute("UPDATE users SET handle=? WHERE handle=?", (new, old))
        for t, c in HANDLE_REFS:
            _db.execute(f"UPDATE OR IGNORE {t} SET {c}=? WHERE {c}=?", (new, old))
            _db.execute(f"DELETE FROM {t} WHERE {c}=?", (old,))
        _db.commit()
        seats = _db.execute("SELECT seat_pub FROM user_seats WHERE handle=?", (new,)).fetchall()
    for (pub,) in seats:
        _bind(new, pub, "app-account")


def delete_account(handle):
    """Remove the sign-in, its sessions, linked devices and friend links. Partner keys and chain data stay."""
    with _lock:
        for t, c in HANDLE_REFS:
            _db.execute(f"DELETE FROM {t} WHERE {c}=?", (handle,))
        _db.execute("DELETE FROM users WHERE handle=?", (handle,))
        _db.commit()
    return {"ok": True}


def delete_me(handle, b):
    with _lock:
        pw = _db.execute("SELECT pw FROM users WHERE handle=?", (handle,)).fetchone()
    try:
        ph.verify(pw[0], str(b.get("password", "")))
    except (VerifyMismatchError, InvalidHashError):
        raise Refused("That password is wrong.")
    return delete_account(handle)


def admin_delete(b):
    email = _norm_email(b.get("email"))
    with _lock:
        r = _db.execute("SELECT handle FROM users WHERE email=?", (email,)).fetchone()
    if r:
        delete_account(r[0])
    return {"ok": True, "deleted": bool(r)}


# ---- forgot password -----------------------------------------------------------------------------------------

def reset_request(b):
    """Always {ok:true}: never says whether the address has an account. Same limits as sign-up codes."""
    email = _norm_email(b.get("email"))
    with _lock:
        r = _db.execute("SELECT handle, name FROM users WHERE email=?", (email,)).fetchone()
        c = r and _db.execute("SELECT expires FROM reset_codes WHERE handle=?", (r[0],)).fetchone()
    if not r:
        return {"ok": True}
    handle, now = r[0], time.time()
    w = _code_rate.get(handle)
    if (c and c[0] - CODE_S > now - RESEND_GAP_S) or (w and now - w[0] < 3600 and w[1] >= RESEND_MAX_HOUR):
        return {"ok": True}
    code = f"{secrets.randbelow(1_000_000):06d}"
    _code_rate[handle] = [w[0], w[1] + 1] if w and now - w[0] < 3600 else [now, 1]
    body = (f"Hi {r[1] or 'there'},\n\nYour HONE password reset code is {code}. It works for 10 minutes.\n\n"
            "If you didn't ask to reset your password, ignore this email; your password hasn't changed.\n\n"
            "HONE · https://honemesh.net")
    with _lock:
        _db.execute("INSERT OR REPLACE INTO reset_codes VALUES(?,?,?,0)", (handle, _h(handle + code), int(now) + CODE_S))
        _db.execute("DELETE FROM mail_outbox WHERE to_email=? AND kind='reset' AND sent=0", (email,))
        _db.execute("INSERT INTO mail_outbox(to_email,subject,body,kind,created) VALUES(?,?,?,?,?)",
                    (email, f"Your HONE reset code is {code}", body, "reset", int(now)))
        _db.commit()
    if _agentmail_key():
        _mail_kick.set()
    elif os.environ.get("HONE_MAIL_WEBHOOK", ""):
        threading.Thread(target=_push_outbox, args=(os.environ["HONE_MAIL_WEBHOOK"],), daemon=True).start()
    return {"ok": True}


def reset_confirm(b):
    email = _norm_email(b.get("email"))
    code, pw = re.sub(r"\D", "", str(b.get("code", ""))), str(b.get("password", ""))
    if len(pw) < 10 or len(pw) > 200:
        raise Refused("Please use a password of at least 10 characters.")
    bad = Refused("That code is wrong or has expired. Ask for a new one.")
    with _lock:
        u = _db.execute("SELECT handle FROM users WHERE email=?", (email,)).fetchone()
        r = u and _db.execute("SELECT code_hash, expires, tries FROM reset_codes WHERE handle=?", (u[0],)).fetchone()
        if not r or r[1] < time.time() or r[2] >= 5:
            raise bad
        if not hmac.compare_digest(r[0], _h(u[0] + code)):
            _db.execute("UPDATE reset_codes SET tries=tries+1 WHERE handle=?", (u[0],)); _db.commit()
            raise bad
        _db.execute("UPDATE users SET pw=?, verified=1 WHERE handle=?", (ph.hash(pw), u[0]))
        _db.execute("DELETE FROM reset_codes WHERE handle=?", (u[0],))
        _db.execute("DELETE FROM user_sessions WHERE handle=?", (u[0],))
        _db.execute("DELETE FROM api_console_sessions WHERE handle=?", (u[0],))
        _db.commit()
    _login_rate.pop(email, None)
    return {"ok": True}
