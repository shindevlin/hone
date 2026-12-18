"""Sign in with an emailed code: in-process checks of hone_accounts, then the HTTP routes on a temp server."""
import hashlib, json, os, re, sqlite3, subprocess, sys, tempfile, threading, time, urllib.error, urllib.request

from nacl.signing import SigningKey

HERE = os.path.dirname(os.path.abspath(__file__))
sys.path.insert(0, HERE)
os.environ.pop("AGENTMAIL_HONEHELP", None)
os.environ.pop("HONE_MAIL_WEBHOOK", None)
os.environ["HONE_NODE_URL"] = "http://127.0.0.1:1"
import hone_accounts as A  # noqa: E402

PORT = 21460 + os.getpid() % 500
BASE = f"http://127.0.0.1:{PORT}"


def canon(o):
    return json.dumps(o, sort_keys=True, separators=(",", ":"), ensure_ascii=False)


def seat_proof(sk, email, ts=None):
    pub = sk.verify_key.encode().hex()
    ps = canon({"kind": "seat_link", "seat_pub": pub, "email_sha": hashlib.sha256(email.encode()).hexdigest(),
                "label": "test phone", "ts": ts or int(time.time())})
    return {"payload": ps, "key": "seat", "pub": pub, "sig": sk.sign(ps.encode()).signature.hex()}


def refused(fn, *a, text=""):
    try:
        fn(*a)
    except A.Refused as e:
        assert text in str(e), (text, str(e))
        return str(e)
    raise AssertionError("expected Refused: " + text)


def last_code(email):
    """Pull the newest mail for this address out of the outbox (what AgentMail would send)."""
    rows = [m for m in A.outbox() if m["to"] == email]
    m = rows[-1]
    A.ack([m["id"]])
    return re.search(r"\b(\d{6})\b", m["subject"]).group(1), m


def fresh_gap(email):
    """Skip the one-a-minute wait: pretend the last code went out 2 minutes ago."""
    A._db.execute("UPDATE login_codes SET expires=expires-120 WHERE email_sha=?", (A._h(email),)); A._db.commit()


def unit():
    db = sqlite3.connect(":memory:", check_same_thread=False)
    A.init(db, threading.RLock(), lambda *a: None)
    base = {"consent": True, "consent_text": "pool", "ref": "none"}
    sk = SigningKey.generate()

    # new account: code in the mail, only a hash stored, account made verified with no password
    e = "new@example.org"
    assert A.code_start({"email": e}) == A.code_start({"email": "NEW@example.org "}) and A.code_start({"email": e})["ok"]
    code, m = last_code(e)
    assert "10" in m["text"] and code in m["text"] and m["subject"].count(code) == 1
    assert A.outbox() == []                    # the 2nd/3rd start in the same minute sent nothing new
    row = db.execute("SELECT salt, code_hash FROM login_codes").fetchone()
    assert code not in row[1] and code not in json.dumps(row) and len(row[1]) == 64
    refused(A.code_finish, dict(base, email=e, code=code), text="update HONE")                      # seat missing
    refused(A.code_finish, dict(base, email=e, code=code, seat=seat_proof(sk, "other@x.org")), text="phone")   # seat for another email
    refused(A.code_finish, dict(base, email=e, code=code, seat=seat_proof(sk, e, ts=int(time.time()) - 5000)), text="date and time")
    refused(A.code_finish, dict(base, email=e, code=code, consent=False, seat=seat_proof(sk, e)), text="tick")   # code NOT spent by this
    refused(A.code_finish, dict(base, email=e, code=code, ref="nosuchuser", seat=seat_proof(sk, e)), text="invite")
    assert db.execute("SELECT tries FROM login_codes").fetchone()[0] == 0
    r = A.code_finish(dict(base, email=e, code=code, seat=seat_proof(sk, e)), ip="1.1.1.1")
    assert r["new"] is True and r["token"] and r["user"]["verified"] is True and r["user"]["handle"].startswith("u-")
    assert db.execute("SELECT pw FROM users WHERE email=?", (e,)).fetchone()[0] == ""
    refused(A.code_finish, dict(base, email=e, code=code, seat=seat_proof(sk, e)), text="expired")   # reused
    # password login can't use the empty hash
    refused(A.login, {"email": e, "password": "", "seat": seat_proof(sk, e)}, text="Wrong email or password")
    refused(A.login, {"email": e, "password": "anything at all", "seat": seat_proof(sk, e)}, text="Wrong email or password")

    # existing code-only account signs in again: same handle, not new
    fresh_gap(e); A.code_start({"email": e}); code2, _ = last_code(e)
    r2 = A.code_finish({"email": e, "code": code2, "seat": seat_proof(SigningKey.generate(), e)})
    assert r2["new"] is False and r2["user"]["handle"] == r["user"]["handle"]

    # a password account signs in by code too, and it becomes verified
    pe = "pw@example.org"
    h = A._new_user(dict(base, password="correct horse battery"), pe)
    last_code(pe)
    assert A._user(h)["verified"] is False
    A.code_start({"email": pe}); c3, _ = last_code(pe)
    r3 = A.code_finish({"email": pe, "code": c3, "seat": seat_proof(sk, pe)})
    assert r3["new"] is False and r3["user"]["handle"] == h and r3["user"]["verified"] is True
    assert A.login({"email": pe, "password": "correct horse battery", "seat": seat_proof(sk, pe)})["user"]["handle"] == h   # password still works

    # wrong code, then 5 wrong tries void the code (even the right one)
    we = "wrong@example.org"
    A.code_start({"email": we}); good, _ = last_code(we)
    bad = "000000" if good != "000000" else "111111"
    refused(A.code_finish, {"email": we, "code": "", "seat": seat_proof(sk, we)}, text="wrong")
    for _ in range(4):
        refused(A.code_finish, dict(base, email=we, code=bad, seat=seat_proof(sk, we)), text="")
    refused(A.code_finish, dict(base, email=we, code=good, seat=seat_proof(sk, we)), text="expired")
    assert db.execute("SELECT 1 FROM users WHERE email=?", (we,)).fetchone() is None
    # a nonexistent address gets the same treatment (no existence signal)
    A.code_start({"email": "nobody@example.org"})
    refused(A.code_finish, dict(base, email="nobody@example.org", code="123456x", seat=seat_proof(sk, "nobody@example.org")), text="")

    # expired code
    xe = "late@example.org"
    A.code_start({"email": xe}); cx, _ = last_code(xe)
    db.execute("UPDATE login_codes SET expires=? WHERE email_sha=?", (int(time.time()) - 1, A._h(xe))); db.commit()
    refused(A.code_finish, dict(base, email=xe, code=cx, seat=seat_proof(sk, xe)), text="expired")

    # rate limits: 1 a minute, 5 an hour; start never says so
    le = "rate@example.org"
    for i in range(7):
        assert A.code_start({"email": le}) ["ok"]
        fresh_gap(le)
    sent = [m for m in A.outbox() if m["to"] == le]
    assert len(sent) == 1, len(sent)   # outbox keeps one unsent code per address; the hour limit stopped the rest:
    assert A._code_rate["c:" + A._h(le)][1] == A.RESEND_MAX_HOUR
    # per-IP limit on new accounts
    for i in range(A.NEW_PER_IP_HOUR):
        ee = f"ip{i}@example.org"
        A.code_start({"email": ee}); c, _ = last_code(ee)
        A.code_finish(dict(base, email=ee, code=c, seat=seat_proof(sk, ee)), ip="9.9.9.9")
    ee = "ip9@example.org"
    A.code_start({"email": ee}); c, _ = last_code(ee)
    try:
        A.code_finish(dict(base, email=ee, code=c, seat=seat_proof(sk, ee)), ip="9.9.9.9"); raise AssertionError("ip limit")
    except A.Refused as ex:
        assert "Too many new accounts" in str(ex)

    # language: request's lang, the account's saved lang first, unknown -> English
    for lang, word in (("es", "Tu código"), ("de", "Dein HONE"), ("zh-CN", "验证码"), ("xx", "Your HONE"), (None, "Your HONE")):
        le2 = f"l{lang}@example.org".replace("-", "").lower()
        A.code_start({"email": le2, "lang": lang}); _, m = last_code(le2)
        assert word in m["subject"] + m["text"], (lang, m)
    assert len(A.MAIL) == 12
    db.execute("UPDATE users SET settings=? WHERE email=?", (json.dumps({"lang": "fr"}), e)); db.commit()
    fresh_gap(e); A.code_start({"email": e, "lang": "es"}); c4, m = last_code(e)
    assert "Votre" in m["subject"]

    # delete without a password needs a fresh code
    h2 = r["user"]["handle"]
    refused(A.delete_me, h2, {"password": "x"}, text="")   # a password doesn't open a no-password account
    fresh_gap(e); A.code_start({"email": e}); c5, _ = last_code(e)
    refused(A.delete_me, h2, {"code": "000000" if c5 != "000000" else "111111"}, text="wrong")
    assert A.delete_me(h2, {"code": c5})["deleted"] is True
    assert A._user(h2) is None
    print("unit: ok")


def call(method, path, body=None):
    r = urllib.request.Request(BASE + path, data=json.dumps(body).encode() if body is not None else None, method=method,
                               headers={"Content-Type": "application/json"})
    try:
        with urllib.request.urlopen(r, timeout=20) as x:
            return x.status, json.loads(x.read())
    except urllib.error.HTTPError as e:
        return e.code, json.loads(e.read() or b"{}")


def http():
    data = tempfile.mkdtemp(prefix="hb-code-")
    json.dump({f"f{i}": SigningKey.generate().verify_key.encode().hex() for i in range(11)}, open(os.path.join(data, "posting_keys.json"), "w"))
    env = dict(os.environ, HONE_BIRDS_DATA=data, HONE_BIRDS_PORT=str(PORT), HONE_DEVICES_ADMIN_TOKEN="adm", HONE_SEALS="0")
    srv = subprocess.Popen([sys.executable, os.path.join(HERE, "hone_birds.py")], env=env, stderr=subprocess.PIPE)
    email, sk = "http.user@example.org", SigningKey.generate()
    try:
        for _ in range(50):
            try: urllib.request.urlopen(BASE + "/api/birds/health", timeout=1); break
            except Exception: time.sleep(0.2)
        for em in (email, "ghost@example.org"):   # same answer whether or not an account exists
            c, r = call("POST", "/api/accounts/code/start", {"email": em, "lang": "es"}); assert c == 200 and r["ok"] is True, r
        ob = urllib.request.urlopen(urllib.request.Request(BASE + "/api/accounts/admin/outbox", headers={"X-Hone-Admin": "adm"}))
        mails = {m["to"]: m for m in json.loads(ob.read())}
        code = re.search(r"\b(\d{6})\b", mails[email]["subject"]).group(1)
        c, r = call("POST", "/api/accounts/code/finish", {"email": email, "code": code, "seat": seat_proof(sk, email)}); assert c == 400 and "tick" in r["error"], r
        c, r = call("POST", "/api/accounts/code/finish", {"email": email, "code": code, "seat": seat_proof(sk, email), "consent": True, "consent_text": "pool"})
        assert c == 200 and r["new"] is True and r["token"], r
        tok = {"Authorization": "Bearer " + r["token"]}
        c, r = call("POST", "/api/accounts/code/finish", {"email": email, "code": code, "seat": seat_proof(sk, email), "consent": True}); assert c == 400, r
        assert urllib.request.urlopen(urllib.request.Request(BASE + "/api/accounts/me", headers=tok)).status == 200
        print("http: ok")
    finally:
        srv.terminate()
        err = srv.stderr.read().decode().lower()
        assert email not in err and "ghost@example.org" not in err and code not in err, "address or code in server log"
        print("server log clean of address and code")


if __name__ == "__main__":
    unit()
    http()
    print("ALL CODE SIGN-IN TESTS PASSED")
