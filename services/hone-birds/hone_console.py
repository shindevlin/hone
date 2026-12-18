"""HONE data console: the buyer dashboard's backend (16 Nov 2026).

Buyers sign in with a Hone account (email + password, the same accounts as the apps). A console session is its own
token ("c_..."), separate from the read-only /me web sessions. A signed-in account can:
  create a data partner (starts on the "test" plan), see each partner it belongs to, create and revoke keys
  (shown once), read usage, invoices and the ledger, and open a top-up invoice. The first paid invoice moves a
  test partner to "paid". Partners never see each other; an account sees only partners it is a member of.

Routes (under /api/v1, also /api/birds/v1):
  POST console/login {email,password} -> {token}      POST console/logout
  POST console/signup {name,email,password,consent:true,consent_text,kind?,business?,ref?} -> {token}
       (a new Hone account made on the website, no phone needed; signing in on a phone later links it)
  POST console/verify {code}                            POST console/resend   (the email code)
  GET  console/me                                       POST console/partners {name}
  GET  console/partners/<p>                             POST console/partners/<p>/keys {label}
  POST console/partners/<p>/keys/revoke {prefix}        POST console/partners/<p>/topup {hunits, provider?}
Admin (X-Hone-Admin): POST /api/birds/admin/api/members {partner,email}  (e.g. Josh on the birderlands partner)
"""
import hashlib, re, secrets, time

from argon2.exceptions import VerifyMismatchError, InvalidHashError

import hone_accounts as accounts

SESSION_S = 30 * 86400
MAX_PARTNERS, MAX_KEYS = 3, 10
_db = _lock = _api = _pay = None


def init(db, lock, api, pay):
    global _db, _lock, _api, _pay
    _db, _lock, _api, _pay = db, lock, api, pay
    db.executescript("""
    CREATE TABLE IF NOT EXISTS api_members(partner TEXT, handle TEXT, role TEXT, added INTEGER, PRIMARY KEY(partner, handle));
    CREATE TABLE IF NOT EXISTS api_console_sessions(token_hash TEXT PRIMARY KEY, handle TEXT, created INTEGER, expires INTEGER);
    """)
    db.commit()


def _h(s):
    return hashlib.sha256(s.encode()).hexdigest()


def login(b):
    email = accounts._norm_email(b.get("email"))
    w, now = accounts._login_rate.get(email), time.time()
    if w and now - w[0] < 3600 and w[1] >= 10:
        raise accounts.Refused("Too many tries. Please wait an hour and try again.")
    with _lock:
        r = _db.execute("SELECT handle, pw FROM users WHERE email=?", (email,)).fetchone()
    ok = False
    if r and r[1]:
        try:
            ok = accounts.ph.verify(r[1], str(b.get("password", "")))
        except (VerifyMismatchError, InvalidHashError):
            ok = False
    if not ok:
        accounts._login_rate[email] = [w[0], w[1] + 1] if w and now - w[0] < 3600 else [now, 1]
        raise accounts.Refused("Wrong email or password.")
    accounts._login_rate.pop(email, None)
    return {"token": _new_session(r[0])}


def _new_session(handle):
    tok, now = "c_" + secrets.token_urlsafe(32), int(time.time())
    with _lock:
        _db.execute("INSERT INTO api_console_sessions VALUES(?,?,?,?)", (_h(tok), handle, now, now + SESSION_S))
        _db.execute("DELETE FROM api_console_sessions WHERE expires < ?", (now,))
        _db.commit()
    return tok


def signup(b):
    return {"token": _new_session(accounts.web_signup(b))}


def verify(handle, b):
    return {"account": {"verified": accounts.verify(handle, b)["verified"]}}


def resend(handle, _b=None):
    return accounts.resend(handle)


def auth(headers):
    a = headers.get("Authorization", "")
    if not a.startswith("Bearer c_"):
        raise accounts.AuthError("Please sign in to the console.")
    with _lock:
        r = _db.execute("SELECT handle FROM api_console_sessions WHERE token_hash=? AND expires>?",
                        (_h(a[7:].strip()), int(time.time()))).fetchone()
    if not r:
        raise accounts.AuthError("Please sign in to the console again.")
    return r[0]


def logout(headers):
    with _lock:
        _db.execute("DELETE FROM api_console_sessions WHERE token_hash=?", (_h(headers.get("Authorization", "")[7:].strip()),))
        _db.commit()
    return {"ok": True}


def _member(handle, partner):
    with _lock:
        if not _db.execute("SELECT 1 FROM api_members WHERE partner=? AND handle=?", (partner, handle)).fetchone():
            raise LookupError("no such partner")


def me(handle):
    u = accounts._user(handle)
    with _lock:
        rows = _db.execute("SELECT p.partner, p.name, p.plan, p.balance, m.role FROM api_members m JOIN api_partners p "
                           "ON p.partner=m.partner WHERE m.handle=? ORDER BY p.created", (handle,)).fetchall()
    return {"account": {"name": u["name"], "email": u["email"], "verified": u["verified"], "handle": u["handle"],
                        "chain": u["chain"], "chain_proof": u["chain_proof"]},
            "partners": [{"partner": r[0], "name": r[1], "plan": r[2], "balance_hunits": r[3], "role": r[4]} for r in rows],
            "providers": _pay.providers()}


def create_partner(handle, b):
    name = re.sub(r"[\x00-\x1f<>]", "", str(b.get("name", ""))).strip()[:80]
    slug = re.sub(r"[^a-z0-9]+", "-", name.lower()).strip("-")[:28]
    if len(slug) < 2:
        raise ValueError("Please give the partner a name (your company or app).")
    with _lock:
        n = _db.execute("SELECT COUNT(*) FROM api_members WHERE handle=? AND role='owner'", (handle,)).fetchone()[0]
        if n >= MAX_PARTNERS:
            raise ValueError(f"An account can own up to {MAX_PARTNERS} partners.")
        base, i = slug, 2
        while _db.execute("SELECT 1 FROM api_partners WHERE partner=?", (slug,)).fetchone():
            slug = f"{base}-{i}"; i += 1
    _api.admin_partner({"partner": slug, "name": name, "plan": "test", "note": "self-serve"})
    with _lock:
        _db.execute("INSERT INTO api_members VALUES(?,?,?,?)", (slug, handle, "owner", int(time.time())))
        _db.commit()
    return {"ok": True, "partner": slug, "plan": "test"}


def partner_view(handle, partner):
    _member(handle, partner)
    with _lock:
        p = _db.execute("SELECT plan, balance FROM api_partners WHERE partner=?", (partner,)).fetchone()
    return {"usage": _api.usage({"partner": partner, "plan": p[0], "balance": p[1]}), "keys": _api.keys(partner),
            "invoices": _pay.invoices(partner), "ledger": _api.ledger(partner), "prices_hunits": _api.PRICES,
            "plans": _api.PLANS}


def new_key(handle, partner, b):
    _member(handle, partner)
    if sum(1 for k in _api.keys(partner) if not k["revoked"]) >= MAX_KEYS:
        raise ValueError(f"Up to {MAX_KEYS} active keys. Revoke one first.")
    return _api.admin_key({"partner": partner, "label": b.get("label", "")})


def revoke_key(handle, partner, b):
    _member(handle, partner)
    prefix = str(b.get("prefix", ""))
    if prefix not in {k["prefix"] for k in _api.keys(partner)}:
        raise LookupError("no such key")
    return _api.admin_revoke({"prefix": prefix})


def topup(handle, partner, b):
    _member(handle, partner)
    accounts.needs_posting(handle)   # paying needs the full chain proof, not a partner-vouched link
    return _pay.open_invoice(partner, b.get("hunits", 0), str(b.get("provider") or "manual"), by="console:" + handle)


def admin_member(b):
    """{partner, email} or {partner, handle}. A chain handle may be added before it has an email account: the
    membership is by handle, so it shows as soon as that account signs in to the console."""
    partner = str(b.get("partner", ""))
    with _lock:
        if not _db.execute("SELECT 1 FROM api_partners WHERE partner=?", (partner,)).fetchone():
            raise ValueError("unknown partner")
    if b.get("handle"):
        handle = str(b["handle"])
        if not accounts.ACCT.match(handle) or (handle.startswith("u-") and not accounts._user(handle)):
            raise ValueError("bad handle")
    else:
        email = accounts._norm_email(b.get("email"))
        with _lock:
            r = _db.execute("SELECT handle FROM users WHERE email=?", (email,)).fetchone()
        if not r:
            raise ValueError("no Hone account with that email")
        handle = r[0]
    with _lock:
        _db.execute("INSERT OR REPLACE INTO api_members VALUES(?,?,?,?)", (partner, handle, "owner", int(time.time())))
        _db.commit()
    return {"ok": True, "partner": partner, "handle": handle}
