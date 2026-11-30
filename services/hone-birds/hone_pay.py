"""HONE data API payments: invoices, providers and webhooks (16 Nov 2026).

Provider-agnostic on purpose (Josh: "build the backend for payments, and as we are ready, we will tie in to a
payment provider"). A buyer asks for a top-up of N hunits; Hone opens an invoice; a provider takes the money; the
provider (or an admin) marks the invoice paid; Hone credits the partner's balance through the API ledger.
Credits happen exactly once per invoice (idempotent), and a partner's first paid invoice moves it to the paid plan.

Providers:
  manual   live today. The invoice shows payment instructions; an admin marks it paid with the payment reference.
  webhook  any provider that can call us: POST /api/v1/billing/webhook/<provider> with an HMAC-SHA256 signature of
           the raw body in X-Hone-Signature, keyed by HONE_PAY_<PROVIDER>_SECRET (env, never logged).
           Body: {"invoice":"inv_...","status":"paid","ref":"<provider payment id>","hunits":N}.
           Provider-specific adapters (Stripe, BTCPay/Lightning, HONE on chain) translate their events into this.
Price: HONE_PAY_USD_PER_1000_HUNITS (env) turns hunits into a fiat quote; unset means "price to be set" and only
manual invoices can be opened. Amounts are always stored in hunits.
"""
import hashlib, hmac, json, os, secrets, time

STATUSES = ("open", "paid", "void")
MIN_TOPUP, MAX_TOPUP = 1_000, 1_000_000_000
_db = _lock = _credit = _set_plan = None


def init(db, lock, credit, set_plan):
    global _db, _lock, _credit, _set_plan
    _db, _lock, _credit, _set_plan = db, lock, credit, set_plan
    db.executescript("""
    CREATE TABLE IF NOT EXISTS api_invoices(id TEXT PRIMARY KEY, partner TEXT, hunits INTEGER, usd_cents INTEGER,
      provider TEXT, status TEXT, ref TEXT, created INTEGER, paid_at INTEGER, by TEXT);
    CREATE INDEX IF NOT EXISTS inv_partner ON api_invoices(partner, created);
    """)
    db.commit()


def quote(hunits):
    rate = os.environ.get("HONE_PAY_USD_PER_1000_HUNITS", "").strip()
    try:
        return round(float(rate) * hunits / 10)   # cents
    except ValueError:
        return None


def providers():
    out = ["manual"]
    for k in os.environ:
        if k.startswith("HONE_PAY_") and k.endswith("_SECRET"):
            out.append(k[len("HONE_PAY_"):-len("_SECRET")].lower())
    return out


def open_invoice(partner, hunits, provider="manual", by=""):
    hunits = int(hunits)
    if not MIN_TOPUP <= hunits <= MAX_TOPUP:
        raise ValueError(f"top-up must be between {MIN_TOPUP:,} and {MAX_TOPUP:,} hunits")
    if provider not in providers():
        raise ValueError(f"provider must be one of {providers()}")
    inv = "inv_" + secrets.token_hex(8)
    cents = quote(hunits)
    with _lock:
        _db.execute("INSERT INTO api_invoices VALUES(?,?,?,?,?,?,?,?,?,?)",
                    (inv, partner, hunits, cents, provider, "open", None, int(time.time()), None, by[:60]))
        _db.commit()
    out = {"invoice": inv, "partner": partner, "hunits": hunits, "usd_cents": cents, "provider": provider, "status": "open"}
    if provider == "manual":
        out["pay"] = ("Pay by arrangement with Hone (hello@fungibility.group), quoting this invoice id. "
                      "Your balance is credited when the payment is confirmed.")
    return out


def mark_paid(inv, ref, by, hunits=None):
    """Idempotent: the first call credits, later calls report the existing state."""
    with _lock:
        r = _db.execute("SELECT partner, hunits, status FROM api_invoices WHERE id=?", (inv,)).fetchone()
        if not r:
            raise LookupError("no such invoice")
        partner, n, status = r
        if status == "paid":
            return {"ok": True, "invoice": inv, "status": "paid", "already": True}
        if status != "open":
            raise ValueError(f"invoice is {status}")
        if hunits is not None and int(hunits) != n:
            raise ValueError("amount does not match the invoice")
        _db.execute("UPDATE api_invoices SET status='paid', ref=?, paid_at=?, by=? WHERE id=? AND status='open'",
                    (str(ref)[:120], int(time.time()), by[:60], inv))
        _db.commit()
    bal = _credit(partner, n, f"invoice {inv} ({by})")
    _set_plan(partner, "paid", only_from="test")
    return {"ok": True, "invoice": inv, "status": "paid", "partner": partner, "balance_hunits": bal}


def void(inv, by):
    with _lock:
        n = _db.execute("UPDATE api_invoices SET status='void', by=? WHERE id=? AND status='open'", (by[:60], inv)).rowcount
        _db.commit()
    return {"ok": True, "voided": n}


def webhook(provider, raw, headers):
    secret = os.environ.get(f"HONE_PAY_{provider.upper()}_SECRET", "")
    if not secret or not provider.isalnum():
        raise LookupError("unknown provider")
    sig = headers.get("X-Hone-Signature", "")
    good = hmac.new(secret.encode(), raw, hashlib.sha256).hexdigest()
    if not hmac.compare_digest(sig, good):
        raise PermissionError("bad signature")
    b = json.loads(raw)
    if b.get("status") != "paid":
        return {"ok": True, "ignored": b.get("status")}
    with _lock:
        r = _db.execute("SELECT provider FROM api_invoices WHERE id=?", (str(b.get("invoice")),)).fetchone()
    if not r or r[0] != provider:
        raise LookupError("invoice not opened with this provider")
    return mark_paid(str(b["invoice"]), str(b.get("ref", "")), "webhook:" + provider, b.get("hunits"))


def invoices(partner, limit=50):
    with _lock:
        rows = _db.execute("SELECT id, hunits, usd_cents, provider, status, ref, created, paid_at FROM api_invoices "
                           "WHERE partner=? ORDER BY created DESC LIMIT ?", (partner, limit)).fetchall()
    return [{"invoice": r[0], "hunits": r[1], "usd_cents": r[2], "provider": r[3], "status": r[4],
             "ref": r[5], "created": r[6], "paid_at": r[7]} for r in rows]
