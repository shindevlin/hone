"""HONE app accounts (email + password), served by the birds indexer process.

App profile only: name, life list, settings, linked devices. Nothing here goes on chain; the
email never leaves this database. Passwords: argon2id. Email verification by a 6-digit code,
sent from an outbox drained by AgentMail (AGENTMAIL_HONEHELP key, inbox HONE_MAIL_INBOX,
default honehelp@agentmail.to); without a key, by a webhook (HONE_MAIL_WEBHOOK) or the admin outbox API.
The log names outbox ids and HTTP codes only, never an address or a code.
Unverified accounts work; sign-in on another phone is the same either way.

API (JSON):
  POST /api/accounts/signup   {name,email,password,ref,ref_club?,consent:true,consent_text,seat:<seat envelope>,
                               kind?:"personal"|"business", business?:{name,places:[...]}}
                              ref is the sharer who invited the player; ref_club is the club owner whose club the
                              invite came through. Both are handles of existing chain accounts, both optional
                              ("none" when absent). The referral share is split between them (hone_referral.py,
                              HONE_REFERRAL_CLUB_SHARE, 50/50); neither may be this account or share its signing
                              key or a seat with it.
  POST /api/accounts/login    {email,password,seat}
  POST /api/accounts/google   {id_token,seat,ref?,consent?,consent_text?,kind?,business?,chain?} -> {token,user,new}
  (website sign-up, no phone: POST /api/v1/console/signup, hone_console.py)
  POST /api/accounts/verify   {code}                      (Bearer)
  POST /api/accounts/resend   {}                          (Bearer)
  GET  /api/accounts/me                                   (Bearer) profile + devices
  PUT  /api/accounts/me       {name?,life_list?,settings?,kind?,business?} (Bearer)
  POST /api/accounts/logout                               (Bearer)
  GET  /api/accounts/admin/outbox        (X-Hone-Admin)   unsent mail, for n8n
  POST /api/accounts/admin/outbox/ack    {ids:[...]}      (X-Hone-Admin)
  GET  /api/accounts/ref/<code>          is this invite code valid? {ok, ref}   (a sharer or a club owner)
  POST /api/accounts/admin/plan {email,plan,note}  (X-Hone-Admin) give an address a plan, now or at sign-up
  POST /api/accounts/reset/start  {email}                  always {ok}; a 6-digit code if the account exists
  POST /api/accounts/reset/finish {email,code,password}    new password; every session signed out
  POST /api/accounts/delete       {password | code}        (Bearer) delete this email account (no password: a fresh sign-in code)
  POST /api/accounts/code/start   {email,lang?}            always {ok}; emails a 6-digit sign-in code (10 min, one use)
  POST /api/accounts/code/finish  {email,code,seat,ref?,consent?,consent_text?,kind?,business?,name?,lang?,chain?}
                                  -> {token,user,new}: signs in, or creates a verified account with no password
  POST /api/accounts/chain        {chain: posting proof}   (Bearer) tie this signed-in email account to the chain account
  POST /api/accounts/admin/delete {email}                  (X-Hone-Admin)
  POST /api/v1/accounts/attest    {handle,email_sha,seat_pub,evidence:"same-device"}  (partner key) -> {attest}

One identity (16 Nov): signup and login take an optional "chain" claim. With proof, the email account IS the chain
account: same handle (e.g. "josh"), same data, same console membership; no second u-... identity. Proof, either:
  {"kind":"posting","payload":canonical {"kind":"chain_link","handle","email_sha","ts"},"pub","sig"}
      signed by the handle's posting key (the HONE app signs it on the phone). Full trust ("posting").
  {"kind":"partner","attest":"<id>"}  an attestation a trusted partner's server made with its API key for this
      handle, this email and this phone's seat key (evidence "same-device"). Weaker ("partner:<name>"): it is
      recorded, can be upgraded by a posting proof, and is never enough for anything that pays (needs_posting()).
A login with a proof merges an existing u-... email account into the chain handle (old handle kept as an alias,
so its data still counts). A chain handle holds one email account; a second email for it is refused.

Account kind: "personal" or "business", chosen at the first sign-up (null = older account, not asked
yet). A business has a public name and the kinds of place it is (restaurant, eco site, ...). Its
plan says what it pays; "free_partner" is a business that never pays (test partners).
The seat envelope: {"payload": canonical {"kind":"seat_link","seat_pub","email_sha","label","ts"},
"key":"seat","pub","sig"} signed by the phone's device key; it links that device to the account.

Google sign-in (25 Nov): the app sends the ID token Android Credential Manager obtained. It is checked against
Google's published certificates (cached only as long as their Cache-Control says), the audience list in
HONE_GOOGLE_CLIENT_IDS, Google's issuer, exp, and email_verified, and it is accepted once (a replayed token is
refused). Accounts are matched by Google's subject (sub), then by the verified email. Linking an email+password
account keeps the password and the same handle (never a duplicate). Google guarantees gmail.com and Workspace
(hd) addresses are current, so those are authoritative; for any other address Google may report an email it no
longer hosts, so an existing account is only linked when it already proved that address (Hone's own code) or no
account exists yet. New accounts follow signup's rules (consent, ref checked by ref_ok, handle u-...), are marked
verified only when Google is authoritative, and otherwise get the usual 6-digit code. Nothing about the token,
the email or the subject is logged.
"""
import hashlib, hmac, json, os, re, secrets, sqlite3, threading, time, urllib.error, urllib.parse, urllib.request

from argon2 import PasswordHasher
from argon2.exceptions import VerifyMismatchError, InvalidHashError
from nacl.signing import VerifyKey

ph = PasswordHasher()   # argon2id, library defaults (t=3, m=64 MiB, p=4)
EMAIL = re.compile(r"^[^@\s]{1,64}@[^@\s]{1,189}\.[^@\s]{2,}$")
REF = re.compile(r"^[a-z0-9][a-z0-9._-]{0,31}$")
LATIN = re.compile(r"^[A-Z][a-z]+ [a-z][a-z-]+$")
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
ACCT = re.compile(r"^[a-z0-9][a-z0-9._-]{0,31}$")
PROOF_S = 900             # chain proofs and partner attestations are good for 15 minutes
ATTEST_PARTNERS = {p.strip() for p in os.environ.get("HONE_ATTEST_PARTNERS", "birderlands").split(",") if p.strip()}
# Everything that points at an account handle; a merge or a delete walks this list (missing tables are skipped).
HANDLE_COLS = (("users", "handle"), ("user_codes", "handle"), ("user_resets", "handle"), ("user_sessions", "handle"),
               ("user_seats", "handle"), ("api_members", "handle"), ("api_console_sessions", "handle"),
               ("web_sessions", "handle"), ("friends", "requester"), ("friends", "target"),
               ("friend_shares", "owner"), ("friend_shares", "friend"))

_db = _lock = _bind = None
_posting_key = lambda _a: None
_ref_cache = {}
_login_rate = {}
_code_rate = {}   # handle (or "c:"+email sha) -> [window start, codes sent]
_new_ip = {}      # ip -> [window start, accounts made by code]
CODE_TRIES = 5
NEW_PER_IP_HOUR = 5


class AuthError(Exception):
    """Missing or expired session (401)."""


class Refused(ValueError):
    """A message safe to show the user (never contains the email or password)."""


def init(db, lock, bind, posting_key=None):
    global _db, _lock, _bind, _posting_key
    _db, _lock, _bind = db, lock, bind
    if posting_key:
        _posting_key = posting_key
    db.executescript("""
    CREATE TABLE IF NOT EXISTS users(handle TEXT PRIMARY KEY, email TEXT UNIQUE, pw TEXT, name TEXT, ref TEXT,
      verified INTEGER DEFAULT 0, consent_text TEXT, consent_ms INTEGER, created INTEGER,
      life_list TEXT DEFAULT '[]', settings TEXT DEFAULT '{}');
    CREATE TABLE IF NOT EXISTS user_codes(handle TEXT PRIMARY KEY, code_hash TEXT, expires INTEGER, tries INTEGER DEFAULT 0);
    CREATE TABLE IF NOT EXISTS user_sessions(token_hash TEXT PRIMARY KEY, handle TEXT, created INTEGER, expires INTEGER);
    CREATE TABLE IF NOT EXISTS user_seats(handle TEXT, seat_pub TEXT, label TEXT, linked INTEGER, PRIMARY KEY(handle, seat_pub));
    CREATE TABLE IF NOT EXISTS mail_outbox(id INTEGER PRIMARY KEY AUTOINCREMENT, to_email TEXT, subject TEXT, body TEXT,
      kind TEXT, created INTEGER, sent INTEGER DEFAULT 0);
    CREATE TABLE IF NOT EXISTS plan_grants(email_sha TEXT PRIMARY KEY, plan TEXT, note TEXT, created INTEGER);
    CREATE TABLE IF NOT EXISTS user_resets(handle TEXT PRIMARY KEY, code_hash TEXT, expires INTEGER, tries INTEGER DEFAULT 0);
    CREATE TABLE IF NOT EXISTS login_codes(email_sha TEXT PRIMARY KEY, salt TEXT, code_hash TEXT, expires INTEGER, tries INTEGER DEFAULT 0);
    CREATE TABLE IF NOT EXISTS chain_attests(id_hash TEXT PRIMARY KEY, partner TEXT, handle TEXT, email_sha TEXT,
      seat_pub TEXT, evidence TEXT, created INTEGER, used INTEGER DEFAULT 0);
    CREATE TABLE IF NOT EXISTS handle_aliases(old TEXT PRIMARY KEY, handle TEXT, merged INTEGER);
    """)
    cols = {r[1] for r in db.execute("PRAGMA table_info(users)")}
    for c, d in (("kind", "TEXT"), ("business", "TEXT DEFAULT '{}'"), ("plan", "TEXT DEFAULT ''"), ("plan_note", "TEXT DEFAULT ''"),
                 ("chain_proof", "TEXT DEFAULT ''"), ("ref_club", "TEXT DEFAULT 'none'")):
        if c not in cols:
            db.execute(f"ALTER TABLE users ADD COLUMN {c} {d}")
    if "google_sub" not in cols:
        db.execute("ALTER TABLE users ADD COLUMN google_sub TEXT")
    db.execute("CREATE UNIQUE INDEX IF NOT EXISTS users_google_sub ON users(google_sub)")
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


def _referrers(b, handle, seat_pub=None):
    """The (sharer, club owner) an invite names: 'none' or an existing chain account.

    Both are checked the same way: a well-formed code, a chain account that exists (`ref_ok`), and never this
    account itself, one sharing its signing (posting) key, or one sharing a seat key with this phone. A reference
    to the account being created is refused, not silently dropped, so a phone can't claim its own invite.
    """
    mine = _posting_key(handle) if handle and not handle.startswith("u-") else None
    seats = set()
    with _lock:
        if handle:
            seats |= {r[0] for r in _db.execute("SELECT seat_pub FROM user_seats WHERE handle=?", (handle,))}
    if seat_pub:
        seats.add(seat_pub)
    out = []
    for k in ("ref", "ref_club"):
        ref = str(b.get(k) or "none").strip().lower()
        if ref != "none":
            if not REF.match(ref) or not ref_ok(ref):
                raise Refused("That invite code wasn't found. Check it, or leave it empty.")
            with _lock:
                their_seats = {r[0] for r in _db.execute("SELECT seat_pub FROM user_seats WHERE handle=?", (ref,))}
            if ref == (handle or "").lower() or (mine and _posting_key(ref) == mine) or (seats & their_seats):
                raise Refused("You can't use your own invite code.")
        out.append(ref)
    return out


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


# ── one identity: email accounts tied to a chain account ─────────────────────────────────
def _chain(c, email, seat_pub):
    """Check a chain claim. Returns None (no claim) or (handle, proof); proof is "posting" or "partner:<name>"."""
    if c is None:
        return None
    if not isinstance(c, dict):
        raise Refused("Couldn't check the Hone account. Please update the app.")
    if c.get("kind", "posting") == "posting":
        ps, pub, sig = c.get("payload"), str(c.get("pub", "")).lower(), str(c.get("sig", ""))
        try:
            VerifyKey(bytes.fromhex(pub)).verify(ps.encode(), bytes.fromhex(sig))
            p = json.loads(ps)
        except Exception:
            raise Refused("Couldn't check the Hone account. Please try again.")
        handle = str(p.get("handle", ""))
        if p.get("kind") != "chain_link" or not ACCT.match(handle) or handle.startswith("u-") \
                or p.get("email_sha") != _h(email):
            raise Refused("Couldn't check the Hone account. Please try again.")
        if abs(int(p.get("ts", 0)) - time.time()) > PROOF_S:
            raise Refused("Couldn't check the Hone account. Check the phone's date and time, then try again.")
        known = _posting_key(handle)
        if not known or known.lower() != pub:
            raise Refused(f"That isn't the posting key of @{handle}.")
        return handle, "posting"
    if c.get("kind") == "partner":
        aid = str(c.get("attest", ""))
        with _lock:
            r = _db.execute("SELECT partner, handle, email_sha, seat_pub, created, used FROM chain_attests WHERE id_hash=?",
                            (_h(aid),)).fetchone()
            if not r or r[5] or time.time() - r[4] > PROOF_S or r[2] != _h(email) or (seat_pub and r[3] != seat_pub):
                raise Refused("That link has expired. Please try again.")
            _db.execute("UPDATE chain_attests SET used=? WHERE id_hash=?", (int(time.time()), _h(aid)))
            _db.commit()
        return r[1], "partner:" + r[0]
    raise Refused("Couldn't check the Hone account. Please update the app.")


def attest(partner, b):
    """A trusted partner's server vouches that this phone (seat key) runs as this chain handle and is signing in with
    this email. Returns a one-use id the phone passes as {"kind":"partner","attest":id} within 15 minutes."""
    if partner not in ATTEST_PARTNERS:
        raise PermissionError("this partner can't vouch for accounts")
    handle, email_sha = str(b.get("handle", "")), str(b.get("email_sha", "")).lower()
    seat_pub, evidence = str(b.get("seat_pub", "")).lower(), str(b.get("evidence", ""))
    if not ACCT.match(handle) or handle.startswith("u-") or not re.fullmatch(r"[0-9a-f]{64}", email_sha) \
            or not re.fullmatch(r"[0-9a-f]{64}", seat_pub) or evidence != "same-device":
        raise ValueError('handle, email_sha, seat_pub (hex) and evidence "same-device" required')
    if not _posting_key(handle):
        raise ValueError("no such chain account")
    aid, now = "at_" + secrets.token_urlsafe(24), int(time.time())
    with _lock:
        _db.execute("DELETE FROM chain_attests WHERE created < ?", (now - 86400,))
        _db.execute("INSERT INTO chain_attests VALUES(?,?,?,?,?,?,?,0)", (_h(aid), partner, handle, email_sha, seat_pub, evidence, now))
        _db.commit()
    return {"attest": aid, "expires": now + PROOF_S, "handle": handle}


def _tables():
    return {r[0] for r in _db.execute("SELECT name FROM sqlite_master WHERE type='table'")}


def _merge(old, new, proof):
    """Move the email account `old` (a u-... handle) onto the chain handle `new`. Signed rows keep their account;
    the old handle becomes an alias, so its data still shows as this account's."""
    now = int(time.time())
    with _lock:
        have = _tables()
        for t, c in HANDLE_COLS:
            if t in have:
                _db.execute(f"UPDATE OR IGNORE {t} SET {c}=? WHERE {c}=?", (new, old))
                _db.execute(f"DELETE FROM {t} WHERE {c}=?", (old,))
        _db.execute("UPDATE users SET chain_proof=? WHERE handle=?", (proof, new))
        # An invite that named the old handle now names the chain account it became (it stays payable).
        _db.execute("UPDATE users SET ref=? WHERE ref=?", (new, old))
        _db.execute("UPDATE users SET ref_club=? WHERE ref_club=?", (new, old))
        _db.execute("INSERT OR REPLACE INTO handle_aliases VALUES(?,?,?)", (old, new, now))
        _db.execute("UPDATE handle_aliases SET handle=? WHERE handle=?", (new, old))
        seats = [r[0] for r in _db.execute("SELECT seat_pub FROM user_seats WHERE handle=?", (new,))]
        _db.commit()
    for pub in seats:   # the phones linked to the old account now upload as the chain account too
        _bind(new, pub, "app-account")
    print(f"accounts: merged an email account into a chain handle ({proof.split(':')[0]})", flush=True)


def aliases(handle):
    """Old handles merged into this one (their signed rows count as this account's)."""
    with _lock:
        return [r[0] for r in _db.execute("SELECT old FROM handle_aliases WHERE handle=?", (handle,))]


def _claim(handle_now, email, ch):
    """Apply a proven chain claim to the email account `handle_now` (None = new account). Returns the handle to use."""
    chain, proof = ch
    with _lock:
        owner = _db.execute("SELECT handle, email, chain_proof FROM users WHERE handle=?", (chain,)).fetchone()
    if handle_now == chain:
        if proof == "posting" and owner[2] != "posting":   # a posting proof upgrades a partner-vouched link
            with _lock:
                _db.execute("UPDATE users SET chain_proof='posting' WHERE handle=?", (chain,)); _db.commit()
        return chain
    if owner:
        raise Refused(f"@{chain} already has an email account. Sign in with that email.")
    if handle_now and not handle_now.startswith("u-"):
        raise Refused(f"This email is already tied to @{handle_now}.")
    if handle_now:
        _merge(handle_now, chain, proof)
    return chain


def link_chain(handle, b):
    """A signed-in app ties its email account to the chain account on the phone (Settings › Account). Posting key only."""
    u = _user(handle)
    c = b.get("chain")
    if not isinstance(c, dict) or c.get("kind", "posting") != "posting":
        raise Refused("Tying needs the account's posting key on this phone.")
    new = _claim(handle, u["email"], _chain(c, u["email"], None))
    return {"user": _public(_user(new))}


def needs_posting(handle):
    """Anything that pays checks this: a partner-vouched link isn't enough."""
    u = _user(handle)
    if not u or (not u["handle"].startswith("u-") and u["chain_proof"] != "posting"):
        raise Refused("Confirm this account from the HONE app (posting key) first.")   # 400, not a sign-out


def _user(handle):
    with _lock:
        r = _db.execute("SELECT handle,email,name,ref,verified,life_list,settings,created,kind,business,plan,plan_note,"
                        "chain_proof,ref_club FROM users WHERE handle=?", (handle,)).fetchone()
    if not r:
        return None
    return {"handle": r[0], "email": r[1], "name": r[2], "ref": r[3], "verified": bool(r[4]),
            "life_list": json.loads(r[5] or "[]"), "settings": json.loads(r[6] or "{}"), "created": r[7],
            "kind": r[8], "business": json.loads(r[9] or "{}") or None, "plan": r[10] or "", "plan_note": r[11] or "",
            "chain_proof": r[12] or "", "ref_club": r[13] or "none", "chain": None if r[0].startswith("u-") else r[0]}


def auth(headers):
    a = headers.get("Authorization", "")
    if not a.startswith("Bearer "):
        raise AuthError("Please sign in again.")
    with _lock:
        r = _db.execute("SELECT handle FROM user_sessions WHERE token_hash=? AND expires>?", (_h(a[7:].strip()), int(time.time()))).fetchone()
    if not r:
        raise AuthError("Please sign in again.")
    return r[0]


def _queue_code(handle, email, name, kind="verify"):
    code = f"{secrets.randbelow(1_000_000):06d}"
    now = int(time.time())
    w = _code_rate.get(handle)
    _code_rate[handle] = [w[0], w[1] + 1] if w and now - w[0] < 3600 else [now, 1]
    if kind == "reset":
        body = (f"Hi {name or 'there'},\n\nYour HONE password reset code is {code}. Enter it with your new password.\n\n"
                "The code works for 10 minutes. If you didn't ask to reset your password, you can ignore this email; "
                "your password stays the same.\n\nHONE · https://honemesh.net")
        subject, table = f"Your HONE reset code is {code}", "user_resets"
    else:
        body = (f"Hi {name or 'there'},\n\nYour HONE code is {code}. Enter it in the app to finish signing up.\n\n"
                "The code works for 10 minutes. If you didn't sign up for HONE, you can ignore this email.\n\n"
                "HONE · https://honemesh.net")
        subject, table = f"Your HONE code is {code}", "user_codes"
    with _lock:
        _db.execute(f"INSERT OR REPLACE INTO {table} VALUES(?,?,?,0)", (handle, _h(handle + code), now + CODE_S))
        _db.execute("DELETE FROM mail_outbox WHERE to_email=? AND kind=? AND sent=0", (email, kind))
        _db.execute("INSERT INTO mail_outbox(to_email,subject,body,kind,created) VALUES(?,?,?,?,?)",
                    (email, subject, body, kind, now))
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


def _check_new(b, handle=None, seat_pub=None):
    """The sign-up rules (consent, invite code, name, kind). Returns (ref, ref_club, name, kind, business json)."""
    if b.get("consent") is not True:
        raise Refused("Please tick the box to continue.")
    name = re.sub(r"[\x00-\x1f<>]", "", str(b.get("name", "")))[:40].strip()
    ref, ref_club = _referrers(b, handle, seat_pub)
    return (ref, ref_club, name) + _kind(b)


def _new_user(b, email, ch=None, seat_pub=None, by_code=False):
    """Checks and creates the account row; the caller links a phone (app) or not (website).
    ch = (chain handle, proof): the account takes the chain handle instead of a new u-... one.
    by_code: made by an emailed sign-in code: no password, and the email is already verified."""
    pw = str(b.get("password", ""))
    if not by_code and (len(pw) < 10 or len(pw) > 200):
        raise Refused("Please use a password of at least 10 characters.")
    handle = ch[0] if ch else None
    ref, ref_club, name, kind, biz = _check_new(b, handle, seat_pub)
    with _lock:
        if _db.execute("SELECT 1 FROM users WHERE email=?", (email,)).fetchone():
            raise Refused("That email already has an account. Tap \"I already have an account\" to sign in.")
        if handle and _db.execute("SELECT 1 FROM users WHERE handle=?", (handle,)).fetchone():
            raise Refused(f"@{handle} already has an email account. Sign in with that email.")
        handle = handle or "u-" + secrets.token_hex(5)
        _db.execute("INSERT INTO users(handle,email,pw,name,ref,ref_club,verified,consent_text,consent_ms,created,kind,business,chain_proof) "
                    "VALUES(?,?,?,?,?,?,?,?,?,?,?,?,?)",
                    (handle, email, "" if by_code else ph.hash(pw), name, ref, ref_club, int(by_code), str(b.get("consent_text", ""))[:300],
                     int(time.time() * 1000), int(time.time()), kind, biz, ch[1] if ch else ""))
        _db.commit()
    _apply_grant(handle, email)
    if not by_code:
        _queue_code(handle, email, name)
    return handle


def signup(b):
    email = _norm_email(b.get("email"))
    pub, label = _seat(b.get("seat"), email)
    handle = _new_user(b, email, _chain(b.get("chain"), email, pub), pub)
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
    if r and r[1]:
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
    ch = _chain(b.get("chain"), email, pub)
    handle = _claim(r[0], email, ch) if ch else r[0]
    _link(handle, pub, label)
    return {"token": _session(handle), "user": _public(_user(handle))}


# Google's X.509 signing certificates are public; keep them only for the lifetime
# indicated by the response. Validation fails closed if keys cannot be obtained.
_google_certs = None
_google_certs_until = 0
_google_cert_lock = threading.Lock()
_google_used = {}          # sha256("purpose\0token") -> when that single use lapses
GOOGLE_TOKEN_MAX = 16384   # an ID token larger than this is not a Google token
GOOGLE_USE_S = 3600        # Google ID tokens last an hour; remember a spent one for at least that long
GOOGLE_HOME_DOMAINS = ("gmail.com", "googlemail.com")   # addresses Google itself hosts and keeps current


def _google_identity(token, fresh=False):
    """Verify a Google ID token. Returns (sub, email, name, authoritative): authoritative means Google hosts the
    address (gmail.com or a Workspace domain it names in `hd`), so the address is safe to trust for linking."""
    import jwt  # PyJWT with cryptography support
    global _google_certs, _google_certs_until
    clients = {x.strip() for x in os.environ.get("HONE_GOOGLE_CLIENT_IDS", "").split(",") if x.strip()}
    if not clients or not isinstance(token, str) or len(token) > GOOGLE_TOKEN_MAX:
        raise Refused("Google sign-in is unavailable. Please try again later.")
    try:
        with _google_cert_lock:
            if _google_certs is None or time.time() >= _google_certs_until:
                with urllib.request.urlopen("https://www.googleapis.com/oauth2/v1/certs", timeout=5) as response:
                    certs = json.loads(response.read(128 * 1024))
                    cache = response.headers.get("Cache-Control", "")
                    max_age = re.search(r"(?:^|,)\s*max-age=(\d+)", cache, re.I)
                    age = int(response.headers.get("Age", "0"))
                    _google_certs = certs
                    _google_certs_until = (time.time() + max(0, int(max_age.group(1)) - age)) if max_age else time.time()
            cert = _google_certs.get(jwt.get_unverified_header(token).get("kid"))
        if not cert:
            raise ValueError("unknown key")
        from cryptography import x509
        key = x509.load_pem_x509_certificate(cert.encode()).public_key()
        claims = jwt.decode(token, key, algorithms=["RS256"], audience=list(clients),
                            issuer=["accounts.google.com", "https://accounts.google.com"],
                            options={"require": ["exp", "iss", "aud", "sub", "email", "email_verified"]})
        aud = claims.get("aud")
        if isinstance(aud, list) and len(aud) > 1 and str(claims.get("azp") or "") not in clients:
            raise ValueError("ambiguous audience")   # Google: with several audiences, azp must be ours
        if fresh and (not isinstance(claims.get("iat"), int) or not 0 <= time.time() - claims["iat"] <= 300):
            raise ValueError("stale token")
        sub = claims.get("sub")
        if claims.get("email_verified") is not True or not isinstance(sub, str) or not sub or len(sub) > 255:
            raise ValueError("invalid identity")
        email = _norm_email(claims.get("email"))
        domain = email.rsplit("@", 1)[-1]
        hd = str(claims.get("hd") or "").strip().lower()
        authoritative = domain == hd if hd else domain in GOOGLE_HOME_DOMAINS
        return sub, email, str(claims.get("name", ""))[:40], authoritative
    except Exception:
        raise Refused("Couldn't verify Google sign-in. Please try again.") from None


def _google_consume(token, purpose):
    """A verified ID token works once (Google's replay guidance); a captured token cannot sign in again.
    Only a hash of the token is kept, and only until its hour is up."""
    now = time.time()
    key = hashlib.sha256((purpose + "\x00" + str(token)).encode()).hexdigest()
    with _google_cert_lock:
        if len(_google_used) > 20000:
            for k in [k for k, until in _google_used.items() if until <= now] or list(_google_used)[:10000]:
                _google_used.pop(k, None)
        if _google_used.get(key, 0) > now:
            return False
        _google_used[key] = now + GOOGLE_USE_S
    return True


def google(b):
    """Sign in (or sign up) with a Google ID token. The seat envelope links the phone exactly as signup/login
    do, and a chain claim works as in login. Same limits as login: per email and per IP."""
    token = b.get("id_token")
    sub, email, name, authoritative = _google_identity(token)
    if not _google_consume(token, "signin"):
        raise Refused("That Google sign-in was already used. Tap Continue with Google again.")
    now = time.time()
    w = _login_rate.get(email)
    if w and now - w[0] < 3600 and w[1] >= 10:
        raise Refused("Too many tries. Please wait an hour and try again.")
    # Count the attempt now; only a fully successful sign-in clears it, as a wrong password would not.
    _login_rate[email] = [w[0], w[1] + 1] if w and now - w[0] < 3600 else [now, 1]
    pub, label = _seat(b.get("seat"), email)
    with _lock:
        row = _db.execute("SELECT handle,email,google_sub,verified FROM users WHERE google_sub=?", (sub,)).fetchone()
        if row and row[1] != email:
            raise Refused("This Google account's email changed. Sign in with the email on your Hone account.")
        if not row:
            row = _db.execute("SELECT handle,email,google_sub,verified FROM users WHERE email=?", (email,)).fetchone()
            if row and row[2] and row[2] != sub:
                raise Refused("This account is already linked to a different Google account.")
            if row and not authoritative and not row[3]:
                # Google can report an address it no longer hosts; without Google as its authority an account is
                # only linked once it has proved the address itself (Hone's code, signup or a password reset).
                raise Refused("This email already has a Hone account. Sign in with your password, or reset it, "
                              "then use Google.")
    new = row is None
    if new:
        if b.get("consent") is not True:
            raise Refused("Please tick the box to continue.")
        kind, biz = _kind(b)
        name = re.sub(r"[\x00-\x1f<>]", "", str(b.get("name") or name)).strip()[:40]
    ch = _chain(b.get("chain"), email, pub)
    if new:
        ref, ref_club = _referrers(b, ch[0] if ch else None, pub)
        handle = _claim(None, email, ch) if ch else "u-" + secrets.token_hex(5)
        with _lock:
            try:
                _db.execute("INSERT INTO users(handle,email,pw,name,ref,ref_club,verified,consent_text,consent_ms,created,kind,"
                            "business,chain_proof,google_sub) VALUES(?,?,NULL,?,?,?,?,?,?,?,?,?,?,?)",
                            (handle, email, name, ref, ref_club, int(authoritative), str(b.get("consent_text", ""))[:300],
                             int(now * 1000), int(now), kind, biz, ch[1] if ch else "", sub))
                _db.commit()
            except sqlite3.IntegrityError:
                _db.rollback()
                raise Refused("That email already has an account. Tap \"I already have an account\" to sign in.") from None
        _apply_grant(handle, email)
        if not authoritative:      # not Google's to vouch for: prove the address with the usual code
            _queue_code(handle, email, name)
    else:
        handle = _claim(row[0], email, ch) if ch else row[0]
        with _lock:
            # Keep an account verified once it is; a non-authoritative email only proves itself through Hone.
            _db.execute("UPDATE users SET google_sub=?, verified=? WHERE handle=?",
                        (sub, 1 if (row[3] or authoritative) else 0, handle))
            _db.commit()
    _link(handle, pub, label)
    _login_rate.pop(email, None)
    return {"token": _session(handle), "user": _public(_user(handle)), "new": new}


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
    return {k: u[k] for k in ("handle", "email", "name", "ref", "ref_club", "verified", "kind", "business", "plan",
                              "plan_note", "chain", "chain_proof")}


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


# ── forgot password: a 6-digit code to the account's email ───────────────────────────────
def reset_start(b):
    """Always answers {ok:true}, so it never says whether an email has an account. Same limits as sign-up codes."""
    email = _norm_email(b.get("email"))
    with _lock:
        r = _db.execute("SELECT handle, name FROM users WHERE email=?", (email,)).fetchone()
    if r:
        now = time.time()
        with _lock:
            last = _db.execute("SELECT expires FROM user_resets WHERE handle=?", (r[0],)).fetchone()
        w = _code_rate.get(r[0])
        recent = last and last[0] - CODE_S > now - RESEND_GAP_S
        if not recent and not (w and now - w[0] < 3600 and w[1] >= RESEND_MAX_HOUR):
            _queue_code(r[0], email, r[1], kind="reset")
    return {"ok": True, "note": "If that email has a Hone account, a code is on its way. It works for 10 minutes."}


def reset_finish(b):
    email = _norm_email(b.get("email"))
    code = re.sub(r"\D", "", str(b.get("code", "")))
    pw = str(b.get("password", ""))
    if len(pw) < 10 or len(pw) > 200:
        raise Refused("Please use a password of at least 10 characters.")
    with _lock:
        u = _db.execute("SELECT handle FROM users WHERE email=?", (email,)).fetchone()
        r = _db.execute("SELECT code_hash, expires, tries FROM user_resets WHERE handle=?", (u[0],)).fetchone() if u else None
        if not r or r[1] < time.time() or r[2] >= 5:
            raise Refused("That code has expired. Ask for a new one.")
        if not hmac.compare_digest(r[0], _h(u[0] + code)):
            _db.execute("UPDATE user_resets SET tries=tries+1 WHERE handle=?", (u[0],)); _db.commit()
            raise Refused("That code is wrong. Check the email and try again.")
        h = u[0]
        _db.execute("UPDATE users SET pw=?, verified=1 WHERE handle=?", (ph.hash(pw), h))   # the code proves the email
        _db.execute("DELETE FROM user_resets WHERE handle=?", (h,))
        have = _tables()
        for t in ("user_sessions", "api_console_sessions", "web_sessions"):   # sign out everywhere
            if t in have:
                _db.execute(f"DELETE FROM {t} WHERE handle=?", (h,))
        _db.commit()
    _login_rate.pop(email, None)
    print("accounts: password reset", flush=True)
    return {"ok": True}


# ── sign in with an emailed code (no password) ───────────────────────────────────────────
# (subject, body) per app language; {c} is the code. Short on purpose: the code, 10 minutes, ignore if not you.
MAIL = {
    "en": ("Your HONE code is {c}", "Your HONE sign-in code is {c}.\n\nIt works for 10 minutes. If this wasn't you, ignore this email."),
    "es": ("Tu código de HONE es {c}", "Tu código para entrar a HONE es {c}.\n\nVale 10 minutos. Si no fuiste tú, ignora este correo."),
    "fr": ("Votre code HONE : {c}", "Votre code de connexion HONE est {c}.\n\nIl est valable 10 minutes. Si ce n'était pas vous, ignorez cet e-mail."),
    "de": ("Dein HONE-Code: {c}", "Dein HONE-Anmeldecode lautet {c}.\n\nEr gilt 10 Minuten. Falls du das nicht warst, ignoriere diese E-Mail."),
    "pt": ("Seu código HONE é {c}", "Seu código de acesso ao HONE é {c}.\n\nVale por 10 minutos. Se não foi você, ignore este e-mail."),
    "it": ("Il tuo codice HONE è {c}", "Il tuo codice di accesso a HONE è {c}.\n\nVale 10 minuti. Se non sei stato tu, ignora questa e-mail."),
    "nl": ("Je HONE-code is {c}", "Je HONE-inlogcode is {c}.\n\nHij is 10 minuten geldig. Was jij het niet? Negeer deze e-mail."),
    "ja": ("HONE の認証コード: {c}", "HONE のログインコードは {c} です。\n\n有効期限は10分です。心当たりがない場合は、このメールを無視してください。"),
    "zh": ("您的 HONE 验证码：{c}", "您的 HONE 登录验证码是 {c}。\n\n10 分钟内有效。如果不是您本人操作，请忽略此邮件。"),
    "ko": ("HONE 인증 코드: {c}", "HONE 로그인 코드는 {c} 입니다.\n\n10분 동안 유효합니다. 본인이 요청하지 않았다면 이 이메일을 무시하세요."),
    "ar": ("رمز HONE الخاص بك: {c}", "رمز تسجيل الدخول إلى HONE هو {c}.\n\nيصلح لمدة 10 دقائق. إذا لم تكن أنت، تجاهل هذه الرسالة."),
    "hi": ("आपका HONE कोड: {c}", "आपका HONE साइन-इन कोड {c} है।\n\nयह 10 मिनट तक मान्य है। अगर यह आप नहीं थे, तो इस ईमेल को अनदेखा करें।"),
}


def _lang(b, email):
    """The account's saved language, else the request's, else English."""
    with _lock:
        r = _db.execute("SELECT settings FROM users WHERE email=?", (email,)).fetchone()
    try:
        saved = json.loads(r[0] or "{}").get("lang") if r else None
    except ValueError:
        saved = None
    for l in (saved, b.get("lang")):
        l = str(l or "").lower().replace("_", "-").split("-")[0]
        if l in MAIL:
            return l
    return "en"


def code_start(b):
    """Always {ok:true}: never says whether the address has an account. 1 a minute, 5 an hour per address."""
    email = _norm_email(b.get("email"))
    k, now = _h(email), time.time()
    key = "c:" + k
    with _lock:
        last = _db.execute("SELECT expires FROM login_codes WHERE email_sha=?", (k,)).fetchone()
    w = _code_rate.get(key)
    recent = last and last[0] - CODE_S > now - RESEND_GAP_S
    if not recent and not (w and now - w[0] < 3600 and w[1] >= RESEND_MAX_HOUR):
        code = f"{secrets.randbelow(1_000_000):06d}"
        subject, body = MAIL[_lang(b, email)]
        salt = secrets.token_hex(8)
        _code_rate[key] = [w[0], w[1] + 1] if w and now - w[0] < 3600 else [now, 1]
        with _lock:
            _db.execute("INSERT OR REPLACE INTO login_codes VALUES(?,?,?,?,0)", (k, salt, _h(salt + k + code), int(now) + CODE_S))
            _db.execute("DELETE FROM login_codes WHERE expires < ?", (int(now) - 3600,))
            _db.execute("DELETE FROM mail_outbox WHERE to_email=? AND kind='code' AND sent=0", (email,))
            _db.execute("INSERT INTO mail_outbox(to_email,subject,body,kind,created) VALUES(?,?,?,?,?)",
                        (email, subject.format(c=code), body.format(c=code), "code", int(now)))
            _db.commit()
        if _agentmail_key():
            _mail_kick.set()
        elif os.environ.get("HONE_MAIL_WEBHOOK"):
            threading.Thread(target=_push_outbox, args=(os.environ["HONE_MAIL_WEBHOOK"],), daemon=True).start()
    return {"ok": True, "note": "If that address can get a code, one is on its way. It works for 10 minutes."}


def _code_ok(email, code):
    """Raises unless `code` is the live code for this address (wrong tries are counted; 5 void the code).
    Returns the stored hash; _code_use() then uses the code up."""
    k, code = _h(email), re.sub(r"\D", "", str(code or ""))
    with _lock:
        r = _db.execute("SELECT salt, code_hash, expires, tries FROM login_codes WHERE email_sha=?", (k,)).fetchone()
        if not r or r[2] < time.time() or r[3] >= CODE_TRIES:
            raise Refused("That code has expired. Ask for a new one.")
        if not hmac.compare_digest(r[1], _h(r[0] + k + code)):
            _db.execute("UPDATE login_codes SET tries=tries+1 WHERE email_sha=?", (k,)); _db.commit()
            raise Refused("That code is wrong. Check the email and try again.")
        return r[1]


def _code_use(email, ch):
    """Use the code up: one use, even for two requests at once."""
    with _lock:
        n = _db.execute("DELETE FROM login_codes WHERE email_sha=? AND code_hash=?", (_h(email), ch)).rowcount
        _db.commit()
    if not n:
        raise Refused("That code has expired. Ask for a new one.")


def code_finish(b, ip=""):
    email = _norm_email(b.get("email"))
    pub, label = _seat(b.get("seat"), email)
    ch = _code_ok(email, b.get("code"))
    with _lock:
        r = _db.execute("SELECT handle FROM users WHERE email=?", (email,)).fetchone()
    now = time.time()
    if not r:
        _check_new(b, None, pub)   # consent and invite code first, so a missed tick doesn't spend the code
        w = _new_ip.get(ip)
        if ip and w and now - w[0] < 3600 and w[1] >= NEW_PER_IP_HOUR:
            raise Refused("Too many new accounts from here. Please try again in an hour.")
    chain = _chain(b.get("chain"), email, pub)
    _code_use(email, ch)
    if r:
        handle = _claim(r[0], email, chain) if chain else r[0]
        with _lock:
            _db.execute("UPDATE users SET verified=1 WHERE handle=?", (handle,)); _db.commit()   # the code proves the email
    else:
        handle = _new_user(b, email, chain, pub, by_code=True)
        w = _new_ip.get(ip)
        _new_ip[ip] = [w[0], w[1] + 1] if w and now - w[0] < 3600 else [now, 1]
    _login_rate.pop(email, None)
    _link(handle, pub, label)
    return {"token": _session(handle), "user": _public(_user(handle)), "new": not r}


# ── delete my account ────────────────────────────────────────────────────────────────────
def _delete(handle):
    """Delete the email account: profile, sessions, linked phones, friends, console membership, unsent mail.
    Signed observations stay with Hone (they are the chain account's, or anonymous once the u-... handle is gone)."""
    u = _user(handle)
    if not u:
        raise LookupError("no such account")
    with _lock:
        have = _tables()
        for t, c in HANDLE_COLS:
            if t in have:
                _db.execute(f"DELETE FROM {t} WHERE {c}=?", (handle,))
        _db.execute("DELETE FROM mail_outbox WHERE to_email=?", (u["email"],))
        _db.execute("DELETE FROM handle_aliases WHERE handle=?", (handle,))
        if "seat_keys" in have:   # phones this email account linked stop counting as it
            _db.execute("DELETE FROM seat_keys WHERE account=? AND source='app-account'", (handle,))
        _db.commit()
    print("accounts: account deleted", flush=True)
    return {"ok": True, "deleted": True}


def delete_me(handle, b):
    with _lock:
        r = _db.execute("SELECT pw, google_sub, email FROM users WHERE handle=?", (handle,)).fetchone()
    if r and not r[0] and r[1]:
        token = b.get("id_token")
        sub, _, _, _ = _google_identity(token, fresh=True)
        if not _google_consume(token, "delete"):
            raise Refused("That confirmation was already used. Tap delete again.")
        if not hmac.compare_digest(sub, r[1]):
            raise Refused("Could not confirm this Google account.")
        return _delete(handle)
    if r and not r[0]:
        _code_use(r[2], _code_ok(r[2], b.get("code")))
        return _delete(handle)
    try:
        ok = bool(r and r[0]) and ph.verify(r[0], str(b.get("password", "")))
    except (VerifyMismatchError, InvalidHashError):
        ok = False
    if not ok:
        raise Refused("That password is wrong.")
    return _delete(handle)


def admin_delete(b):
    email = _norm_email(b.get("email"))
    with _lock:
        r = _db.execute("SELECT handle FROM users WHERE email=?", (email,)).fetchone()
    if not r:
        raise LookupError("no such account")
    return _delete(r[0])
