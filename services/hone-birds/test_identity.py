"""One identity (hone-bl-app-accounts-1116): email accounts tied to a chain account, merges, partner attestations,
password reset, delete my account, admin member by handle, map config. Real server, scratch data folder.
Usage: python3 test_identity.py   (needs test_accounts.py for seat_proof and canon)"""
import hashlib, json, os, sqlite3, subprocess, sys, tempfile, time, urllib.error, urllib.request

from nacl.signing import SigningKey

import test_accounts as T

HERE = os.path.dirname(os.path.abspath(__file__))
PORT = 23460 + os.getpid() % 500
BASE = f"http://127.0.0.1:{PORT}"
ADMIN = "test-admin-token"
V = "/api/v1"
A = {"X-Hone-Admin": ADMIN}
ok = 0


def check(name, cond):
    global ok
    assert cond, name
    ok += 1
    print("ok", name)


def call(method, path, body=None, headers=None):
    data = json.dumps(body).encode() if body is not None else None
    r = urllib.request.Request(BASE + path, data=data, method=method, headers={"Content-Type": "application/json", **(headers or {})})
    try:
        with urllib.request.urlopen(r, timeout=20) as x:
            return x.status, json.loads(x.read())
    except urllib.error.HTTPError as e:
        return e.code, json.loads(e.read() or b"{}")


def sha(s):
    return hashlib.sha256(s.encode()).hexdigest()


def chain_proof(sk, handle, email, ts=None):
    ps = T.canon({"kind": "chain_link", "handle": handle, "email_sha": sha(email), "ts": ts or int(time.time())})
    return {"kind": "posting", "payload": ps, "pub": sk.verify_key.encode().hex(), "sig": sk.sign(ps.encode()).signature.hex()}


def code_for(email, kind="reset"):
    _c, mail = call("GET", "/api/accounts/admin/outbox", headers=A)
    word = "reset code" if kind == "reset" else "code is"
    return [m["subject"][-6:] for m in mail if m["to"] == email and word in m["subject"]][-1]


data = tempfile.mkdtemp(prefix="hb-ident-")
JOSH, ANA, CYK = SigningKey.generate(), SigningKey.generate(), SigningKey.generate()
keys = {f"filler{i}": SigningKey.generate().verify_key.encode().hex() for i in range(11)}
keys.update({"josh": JOSH.verify_key.encode().hex(), "ana": ANA.verify_key.encode().hex(), "bo": SigningKey.generate().verify_key.encode().hex(),
             "cy": CYK.verify_key.encode().hex()})
json.dump(keys, open(os.path.join(data, "posting_keys.json"), "w"))
env = dict(os.environ, HONE_BIRDS_DATA=data, HONE_BIRDS_PORT=str(PORT), HONE_BIRDS_ADMIN_TOKEN=ADMIN,
           HONE_DEVICES_ADMIN_TOKEN=ADMIN, HONE_NODE_URL="http://127.0.0.1:1", HONE_SEALS="0")
for k in ("HONE_MAIL_WEBHOOK", "AGENTMAIL_HONEHELP", "HONE_MAP_TILES", "HONE_ATTEST_PARTNERS"):
    env.pop(k, None)
srv = subprocess.Popen([sys.executable, os.path.join(HERE, "hone_birds.py")], env=env, stderr=subprocess.DEVNULL)
pw = "correct horse battery"
try:
    for _ in range(50):
        try: urllib.request.urlopen(BASE + "/api/birds/health", timeout=1); break
        except Exception: time.sleep(0.2)

    # ── the map basemap comes from config, never a key in the page ──
    c, r = call("GET", "/api/birds/mapconfig"); check("map config: keyless OSM by default", c == 200 and "openstreetmap" in r["url"] and "OpenStreetMap" in r["attribution"])

    # ── a website account (u-...) that Josh later ties to @josh ──
    W = {"name": "Josh", "email": "josh@example.org", "password": pw, "consent": True, "consent_text": "x", "kind": "personal"}
    c, r = call("POST", V + "/console/signup", W); WS = {"Authorization": "Bearer " + r["token"]}
    c, me = call("GET", V + "/console/me", headers=WS); check("website account is a u- handle, no chain", me["account"]["handle"].startswith("u-") and me["account"]["chain"] is None)
    old = me["account"]["handle"]
    c, r = call("POST", "/api/birds/admin/api/partners", {"partner": "birderlands", "name": "Birderlands", "plan": "native"}, A); check("partner made", c == 200)
    c, r = call("POST", "/api/birds/admin/api/members", {"partner": "birderlands", "handle": "josh"}, A)
    check("admin adds a chain handle as owner before it has an email account", c == 200 and r["handle"] == "josh")

    phone = SigningKey.generate()
    bad = dict(chain_proof(SigningKey.generate(), "josh", "josh@example.org"))
    c, r = call("POST", "/api/accounts/login", {"email": "josh@example.org", "password": pw, "seat": T.seat_proof(phone, "josh@example.org"), "chain": bad})
    check("a key that isn't josh's posting key is refused", c == 400 and "posting key" in r["error"])
    c, r = call("POST", "/api/accounts/login", {"email": "josh@example.org", "password": pw, "seat": T.seat_proof(phone, "josh@example.org"),
                                                "chain": chain_proof(JOSH, "josh", "other@example.org")})
    check("a proof for another email is refused", c == 400)
    c, r = call("POST", "/api/accounts/login", {"email": "josh@example.org", "password": pw, "seat": T.seat_proof(phone, "josh@example.org"),
                                                "chain": chain_proof(JOSH, "josh", "josh@example.org", ts=int(time.time()) - 3600)})
    check("a stale proof is refused", c == 400 and "time" in r["error"])
    c, r = call("POST", "/api/accounts/login", {"email": "josh@example.org", "password": pw, "seat": T.seat_proof(phone, "josh@example.org"),
                                                "chain": chain_proof(JOSH, "josh", "josh@example.org")})
    check("login with the posting-key proof merges the u- account into @josh", c == 200 and r["user"]["handle"] == "josh" and r["user"]["chain_proof"] == "posting")
    APP = {"Authorization": "Bearer " + r["token"]}
    c, me = call("GET", V + "/console/me", headers=WS)
    check("the website session carried over to @josh", c == 200 and me["account"]["handle"] == "josh" and me["account"]["chain"] == "josh")
    check("the console shows the birderlands partner", [p["partner"] for p in me["partners"]] == ["birderlands"])
    db = sqlite3.connect(os.path.join(data, "birds.db")) if os.path.exists(os.path.join(data, "birds.db")) else None
    if db is None:
        dbs = [f for f in os.listdir(data) if f.endswith(".db")]
        db = sqlite3.connect(os.path.join(data, dbs[0]))
    check("no u- row left; the old handle is an alias", db.execute("SELECT COUNT(*) FROM users WHERE handle=?", (old,)).fetchone()[0] == 0
          and db.execute("SELECT handle FROM handle_aliases WHERE old=?", (old,)).fetchone()[0] == "josh")
    check("the phone's seat counts as @josh", db.execute("SELECT 1 FROM seat_keys WHERE account='josh' AND pub=?", (phone.verify_key.encode().hex(),)).fetchone() is not None)
    c, r = call("POST", V + "/console/login", {"email": "josh@example.org", "password": pw}); check("console sign-in with the email lands on @josh", c == 200)
    c, me = call("GET", "/api/accounts/me", headers=APP); check("app /me shows the chain account", me["handle"] == "josh" and me["chain"] == "josh")

    # ── a second email can't take @josh ──
    c, r = call("POST", "/api/accounts/signup", {"name": "X", "email": "x@example.org", "password": pw, "ref": "none", "consent": True, "consent_text": "x",
                                                 "seat": T.seat_proof(SigningKey.generate(), "x@example.org"), "chain": chain_proof(JOSH, "josh", "x@example.org")})
    check("one email account per chain handle", c == 400 and "already has an email account" in r["error"])

    # ── signing up in the app straight onto a chain account (no u- ever) ──
    c, r = call("POST", "/api/accounts/signup", {"name": "Ana", "email": "ana@example.org", "password": pw, "ref": "none", "consent": True, "consent_text": "x",
                                                 "seat": T.seat_proof(SigningKey.generate(), "ana@example.org"), "chain": chain_proof(ANA, "ana", "ana@example.org")})
    check("app sign-up with a posting proof takes the chain handle", c == 200 and r["user"]["handle"] == "ana")

    # ── an app already signed in with email ties it later (Settings › Account) ──
    c, r = call("POST", "/api/accounts/signup", {"name": "Cy", "email": "cy@example.org", "password": pw, "ref": "none", "consent": True, "consent_text": "x",
                                                 "seat": T.seat_proof(SigningKey.generate(), "cy@example.org")})
    CY = {"Authorization": "Bearer " + r["token"]}
    c, r = call("POST", "/api/accounts/chain", {"chain": chain_proof(ANA, "ana", "cy@example.org")}, CY)
    check("tying to a handle that has an email account is refused", c == 400 and "already" in r["error"])
    c, r = call("POST", "/api/accounts/chain", {"chain": chain_proof(CYK, "cy", "cy@example.org")}, CY)
    check("a signed-in app ties its account to the chain account", c == 200 and r["user"]["handle"] == "cy" and r["user"]["chain_proof"] == "posting")
    c, r = call("GET", "/api/accounts/me", headers=CY); check("the app session carried over", c == 200 and r["handle"] == "cy")

    # ── partner attestation (Birderlands, same device) ──
    c, r = call("POST", "/api/birds/admin/api/keys", {"partner": "birderlands", "label": "server"}, A); BK = {"Authorization": "Bearer " + r["key"]}
    call("POST", "/api/birds/admin/api/partners", {"partner": "acme", "name": "Acme", "plan": "test"}, A)
    c, r = call("POST", "/api/birds/admin/api/keys", {"partner": "acme", "label": "k"}, A); AK = {"Authorization": "Bearer " + r["key"]}
    bo_phone = SigningKey.generate(); bo_pub = bo_phone.verify_key.encode().hex()
    att = {"handle": "bo", "email_sha": sha("bo@example.org"), "seat_pub": bo_pub, "evidence": "same-device"}
    c, r = call("POST", V + "/accounts/attest", att); check("attest needs a partner key", c == 401)
    c, r = call("POST", V + "/accounts/attest", att, AK); check("only trusted partners can vouch", c == 403)
    c, r = call("POST", V + "/accounts/attest", dict(att, handle="nobody-here"), BK); check("attest refuses an unknown chain account", c == 400)
    c, r = call("POST", V + "/accounts/attest", att, BK); check("birderlands vouches", c == 200 and r["attest"].startswith("at_")); aid = r["attest"]
    base_bo = {"name": "Bo", "email": "bo@example.org", "password": pw, "ref": "none", "consent": True, "consent_text": "x"}
    c, r = call("POST", "/api/accounts/signup", dict(base_bo, seat=T.seat_proof(SigningKey.generate(), "bo@example.org"), chain={"kind": "partner", "attest": aid}))
    check("an attestation is for that phone's seat only", c == 400)
    c, r = call("POST", V + "/accounts/attest", att, BK); aid = r["attest"]
    c, r = call("POST", "/api/accounts/signup", dict(base_bo, seat=T.seat_proof(bo_phone, "bo@example.org"), chain={"kind": "partner", "attest": aid}))
    check("sign-up with the attestation takes @bo, marked partner", c == 200 and r["user"]["handle"] == "bo" and r["user"]["chain_proof"] == "partner:birderlands")
    BO = {"Authorization": "Bearer " + call("POST", V + "/console/login", {"email": "bo@example.org", "password": pw})[1]["token"]}
    c, r = call("POST", V + "/console/partners", {"name": "Bo Data"}, BO)
    c, r = call("POST", V + "/console/partners/bo-data/topup", {"hunits": 1000}, BO)
    check("a partner-vouched link can't pay", c == 400 and "HONE app" in r["error"])
    c, r = call("POST", "/api/accounts/signup", dict(base_bo, email="bo2@example.org", seat=T.seat_proof(bo_phone, "bo2@example.org"), chain={"kind": "partner", "attest": aid}))
    check("an attestation works once", c == 400)

    # ── forgot password ──
    c, r = call("POST", V + "/console/reset/start", {"email": "nobody@example.org"}); check("reset never says whether an email exists", c == 200 and r["ok"])
    c, r = call("POST", V + "/console/reset/start", {"email": "josh@example.org"}); check("reset start", c == 200)
    code = code_for("josh@example.org")
    c, r = call("POST", V + "/console/reset/start", {"email": "josh@example.org"})
    check("a second code within the minute isn't sent", code_for("josh@example.org") == code)
    c, r = call("POST", V + "/console/reset/finish", {"email": "josh@example.org", "code": "000000" if code != "000000" else "111111", "password": "a new password!"})
    check("wrong reset code refused", c == 400 and "wrong" in r["error"])
    c, r = call("POST", V + "/console/reset/finish", {"email": "josh@example.org", "code": code, "password": "short"}); check("reset needs a real password", c == 400)
    c, r = call("POST", V + "/console/reset/finish", {"email": "josh@example.org", "code": code, "password": "a new password!"}); check("reset finish", c == 200)
    c, r = call("GET", V + "/console/me", headers=WS); check("reset signs out the console", c == 401)
    c, r = call("GET", "/api/accounts/me", headers=APP); check("reset signs out the apps", c == 401)
    c, r = call("POST", V + "/console/login", {"email": "josh@example.org", "password": pw}); check("old password stops working", c == 400)
    c, r = call("POST", V + "/console/login", {"email": "josh@example.org", "password": "a new password!"}); check("new password works", c == 200)
    c, r = call("POST", V + "/console/reset/finish", {"email": "josh@example.org", "code": code, "password": "another password"}); check("a reset code works once", c == 400)
    c, r = call("POST", "/api/accounts/reset/start", {"email": "ana@example.org"}); check("app route for reset too", c == 200 and code_for("ana@example.org"))

    # ── friends with chain handles ──
    J = {"Authorization": "Bearer " + call("POST", V + "/console/login", {"email": "josh@example.org", "password": "a new password!"})[1]["token"]}
    AN = {"Authorization": "Bearer " + call("POST", V + "/console/login", {"email": "ana@example.org", "password": pw})[1]["token"]}
    call("POST", V + "/console/friends/request", {"email": "ana@example.org"}, J); call("POST", V + "/console/friends/request", {"email": "josh@example.org"}, AN)
    c, r = call("GET", V + "/console/friends/ana/provider", headers=J); check("a friend's view by chain handle", c == 200)

    # ── delete my account ──
    c, r = call("POST", V + "/console/delete", {"password": "wrong password"}, AN); check("delete needs the password", c == 400)
    c, r = call("POST", V + "/console/delete", {"password": pw}, AN); check("delete my account", c == 200 and r["deleted"])
    c, r = call("POST", V + "/console/login", {"email": "ana@example.org", "password": pw}); check("deleted account can't sign in", c == 400)
    c, r = call("GET", V + "/console/friends", headers=J); check("friendship gone with it", c == 200 and r["friends"] == [])
    c, r = call("POST", V + "/console/signup", dict(W, email="ana@example.org")); check("the email is free again", c == 200)
    c, r = call("POST", "/api/accounts/admin/delete", {"email": "ana@example.org"}); check("admin delete needs the admin token", c in (400, 401, 403))
    c, r = call("POST", "/api/accounts/admin/delete", {"email": "ana@example.org"}, A); check("admin delete by email", c == 200 and r["deleted"])
    print(f"ALL {ok} IDENTITY TESTS PASSED")
finally:
    srv.kill()
