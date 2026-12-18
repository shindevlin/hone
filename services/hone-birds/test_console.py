"""Buyer console + payments, end to end on a real server with a scratch data folder.
Usage: python3 test_console.py   (from the indexer copy's folder; needs test_accounts.py for seat_proof)"""
import hashlib, hmac, json, os, subprocess, sys, tempfile, time, urllib.error, urllib.request

from nacl.signing import SigningKey

import test_accounts as T

HERE = os.path.dirname(os.path.abspath(__file__))
PORT = 22460 + os.getpid() % 500
BASE = f"http://127.0.0.1:{PORT}"
ADMIN, SECRET = "test-admin-token", "test-pay-secret"
ok = 0


def check(name, cond):
    global ok
    assert cond, name
    ok += 1
    print("ok", name)


def call(method, path, body=None, headers=None, raw=None):
    data = raw if raw is not None else (json.dumps(body).encode() if body is not None else None)
    r = urllib.request.Request(BASE + path, data=data, method=method, headers={"Content-Type": "application/json", **(headers or {})})
    try:
        with urllib.request.urlopen(r, timeout=20) as x:
            return x.status, json.loads(x.read())
    except urllib.error.HTTPError as e:
        return e.code, json.loads(e.read() or b"{}")


data = tempfile.mkdtemp(prefix="hb-console-")
env = dict(os.environ, HONE_BIRDS_DATA=data, HONE_BIRDS_PORT=str(PORT), HONE_BIRDS_ADMIN_TOKEN=ADMIN,
           HONE_DEVICES_ADMIN_TOKEN=ADMIN, HONE_NODE_URL="http://127.0.0.1:1", HONE_SEALS="0",
           HONE_PAY_TESTPAY_SECRET=SECRET, HONE_PAY_USD_PER_1000_HUNITS="0.5")
env.pop("HONE_MAIL_WEBHOOK", None)
srv = subprocess.Popen([sys.executable, os.path.join(HERE, "hone_birds.py")], env=env, stderr=subprocess.PIPE)
A = {"X-Hone-Admin": ADMIN}
V = "/api/v1"
try:
    for _ in range(50):
        try: urllib.request.urlopen(BASE + "/api/birds/health", timeout=1); break
        except Exception: time.sleep(0.2)
    pw = "correct horse battery"
    for email in ("buyer@example.org", "other@example.org"):
        c, r = call("POST", "/api/accounts/signup", {"name": "B", "email": email, "password": pw, "ref": "none", "consent": True,
                    "consent_text": "x", "seat": T.seat_proof(SigningKey.generate(), email)}); assert c == 200, r
    c, r = call("POST", V + "/console/login", {"email": "buyer@example.org", "password": "nope"}); check("wrong password refused", c == 400)
    c, r = call("POST", V + "/console/login", {"email": "buyer@example.org", "password": pw}); check("console login", c == 200 and r["token"].startswith("c_"))
    B = {"Authorization": "Bearer " + r["token"]}
    O = {"Authorization": "Bearer " + call("POST", V + "/console/login", {"email": "other@example.org", "password": pw})[1]["token"]}
    c, r = call("GET", V + "/console/me"); check("console needs a session", c == 401)
    # sign up on the website, no phone
    W = {"name": "Web", "email": "web@example.org", "password": pw, "consent": True, "consent_text": "x", "kind": "personal"}
    c, r = call("POST", V + "/console/signup", dict(W, consent=False)); check("website sign-up needs the tick", c == 400)
    c, r = call("POST", V + "/console/signup", W); check("website sign-up, no phone", c == 200 and r["token"].startswith("c_"))
    WS = {"Authorization": "Bearer " + r["token"]}
    c, r = call("POST", V + "/console/signup", W); check("one account per email", c == 400 and "already" in r["error"])
    c, r = call("GET", V + "/console/me", headers=WS); check("new account starts unverified", c == 200 and r["account"]["verified"] is False)
    c, r = call("POST", V + "/console/verify", {"code": "000000"}, WS); check("wrong code refused", c == 400)
    c, mail = call("GET", "/api/accounts/admin/outbox", headers=A)
    code = [m["subject"][-6:] for m in mail if m["to"] == "web@example.org"][0]
    c, r = call("POST", V + "/console/verify", {"code": code}, WS); check("email code verifies", c == 200 and r["account"]["verified"] is True)
    c, r = call("POST", V + "/console/login", {"email": "web@example.org", "password": pw}); check("website account signs in", c == 200)
    c, r = call("POST", "/api/accounts/login", {"email": "web@example.org", "password": pw, "seat": T.seat_proof(SigningKey.generate(), "web@example.org")})
    check("website account signs in on a phone (links it)", c == 200 and r["user"]["email"] == "web@example.org")
    c, r = call("GET", V + "/console/shares", headers=WS); check("sharing page works with no friends", c == 200 and r["friends"] == [] and "live" in r["levels"])
    c, r = call("GET", V + "/console/me", headers=B); check("me: no partners yet", c == 200 and r["partners"] == [] and "testpay" in r["providers"])
    c, r = call("POST", V + "/console/partners", {"name": "Acme Insure"}, B); check("create partner on test plan", r["partner"] == "acme-insure" and r["plan"] == "test")
    c, r = call("POST", V + "/console/partners/acme-insure/keys", {"label": "prod"}, B); key = r["key"]; check("self-serve key", key.startswith("hk_t_"))
    K = {"Authorization": "Bearer " + key}
    c, r = call("GET", V + "/insects/health", headers=K); check("key works", c == 200)
    c, r = call("GET", V + "/coverage/map", headers=K); check("coverage map in v1", c in (200, 400))
    c, r = call("GET", V + "/console/partners/acme-insure", headers=B)
    check("console shows usage and keys, never the key", r["usage"]["today"]["lookup"]["calls"] == 1 and r["keys"][0]["prefix"] == key[:12] and key not in json.dumps(r))
    c, r = call("GET", V + "/console/partners/acme-insure", headers=O); check("other account cannot see it", c == 404)
    c, r = call("POST", V + "/console/partners/acme-insure/keys", {"label": "x"}, O); check("other account cannot make keys", c == 404)
    # manual top-up, admin confirms payment
    c, r = call("POST", V + "/console/partners/acme-insure/topup", {"hunits": 5}, B); check("top-up minimum", c == 400)
    c, inv = call("POST", V + "/console/partners/acme-insure/topup", {"hunits": 5000}, B)
    check("manual invoice opened with a quote", inv["status"] == "open" and inv["usd_cents"] == 250 and "pay" in inv)
    c, r = call("POST", "/api/birds/admin/api/invoices/paid", {"invoice": inv["invoice"], "ref": "wire-1"}); check("mark paid needs admin", c == 403)
    c, r = call("POST", "/api/birds/admin/api/invoices/paid", {"invoice": inv["invoice"], "ref": "wire-1"}, A)
    check("paid: credited", r["balance_hunits"] == 5000)
    c, r = call("POST", "/api/birds/admin/api/invoices/paid", {"invoice": inv["invoice"], "ref": "wire-1"}, A); check("paying twice credits once", r.get("already") is True)
    c, r = call("GET", V + "/console/me", headers=B); check("first payment moves test -> paid", r["partners"][0]["plan"] == "paid" and r["partners"][0]["balance_hunits"] == 5000)
    c, r = call("GET", V + "/insects/area?cell=876d24ab4ffffff", headers=K); c2, u = call("GET", V + "/usage", headers=K)
    check("paid call debits", c == 200 and u["balance_hunits"] == 4000)
    # provider webhook
    c, inv2 = call("POST", V + "/console/partners/acme-insure/topup", {"hunits": 2000, "provider": "testpay"}, B)
    def hook(b, secret=SECRET):
        raw = json.dumps(b).encode()
        return call("POST", V + "/billing/webhook/testpay", raw=raw, headers={"X-Hone-Signature": hmac.new(secret.encode(), raw, hashlib.sha256).hexdigest()})
    c, r = hook({"invoice": inv2["invoice"], "status": "paid", "ref": "tp_1", "hunits": 2000}, secret="wrong"); check("bad signature refused", c == 401)
    c, r = hook({"invoice": inv2["invoice"], "status": "paid", "ref": "tp_1", "hunits": 1}); check("wrong amount refused", c == 400)
    c, r = hook({"invoice": inv2["invoice"], "status": "paid", "ref": "tp_1", "hunits": 2000}); check("webhook pays", r["balance_hunits"] == 6000)
    c, r = hook({"invoice": inv2["invoice"], "status": "paid", "ref": "tp_1", "hunits": 2000}); check("webhook replay credits once", r.get("already") is True)
    c, inv3 = call("POST", V + "/console/partners/acme-insure/topup", {"hunits": 2000}, B)
    c, r = hook({"invoice": inv3["invoice"], "status": "paid", "ref": "tp_2", "hunits": 2000}); check("manual invoice can't be paid by a provider", c == 404)
    c, r = call("POST", V + "/billing/webhook/nosuch", raw=b"{}"); check("unknown provider", c == 404)
    c, r = call("GET", V + "/console/partners/acme-insure", headers=B)
    check("invoices and ledger shown", {i["status"] for i in r["invoices"]} == {"paid", "open"} and r["ledger"][0]["kind"] in ("credit", "debit"))
    # keys: revoke own, not others'
    c, r = call("POST", V + "/console/partners/acme-insure/keys/revoke", {"prefix": key[:12]}, O); check("other account can't revoke", c == 404)
    c, r = call("POST", V + "/console/partners/acme-insure/keys/revoke", {"prefix": key[:12]}, B); check("revoke", r["revoked"] == 1)
    c, r = call("GET", V + "/insects/health", headers=K); check("revoked key stops working", c == 401)
    # admin adds a member (e.g. Josh on a native partner)
    call("POST", "/api/birds/admin/api/partners", {"partner": "birderlands", "name": "Birderlands", "plan": "native"}, A)
    c, r = call("POST", "/api/birds/admin/api/members", {"partner": "birderlands", "email": "other@example.org"}, A)
    c, r = call("GET", V + "/console/me", headers=O); check("member sees the native partner", [p["plan"] for p in r["partners"]] == ["native"])
    # live snapshot: keyless at res 5, res 7 needs a key; chain data only through v1
    c, r = call("GET", V + "/live"); check("live keyless res 5", c == 200 and r["res"] == 5)
    c, r = call("GET", V + "/live?res=7"); check("live res 7 keyless refused", c == 400)
    c, r = call("GET", "/api/birds/x/sensors"); check("chain data not reachable outside v1", c == 404)
    c, r = call("GET", V + "/sensors"); check("sensors need a key", c == 401)
    # provider and friends in the console
    c, r = call("GET", V + "/console/provider", headers=B); check("provider view", c == 200 and "totals" in r and "devices" in r)
    c, r = call("POST", V + "/console/friends/request", {"email": "other@example.org"}, B); check("friend request", c == 200)
    c, r = call("GET", V + "/console/friends", headers=O); check("friend sees request", c == 200 and len(r["incoming"]) == 1)
    c, r = call("POST", V + "/console/friends/answer", {"handle": r["incoming"][0]["handle"], "accept": True}, O); check("accept", r["status"] == "accepted")
    c, r = call("GET", V + "/console/circle", headers=B); check("circle", c == 200 and r["res"] == 7)
    c, r = call("POST", V + "/console/logout", {}, B); c, r = call("GET", V + "/console/me", headers=B); check("logout", c == 401)
    print(f"ALL {ok} CONSOLE TESTS PASSED")
finally:
    srv.terminate()
    err = srv.stderr.read().decode()
    assert "hk_" not in err and "c_" + "x" not in err and SECRET not in err, "secret in server log"
