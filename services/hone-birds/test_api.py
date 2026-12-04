"""HONE data API v1: keys, plans, metering, billing. Real server on a scratch data folder.
Usage: python3 test_api.py   (from the indexer copy's folder)"""
import json, os, subprocess, sys, tempfile, time, urllib.error, urllib.request

HERE = os.path.dirname(os.path.abspath(__file__))
PORT = 21460 + os.getpid() % 500
BASE = f"http://127.0.0.1:{PORT}"
ADMIN = "test-admin-token"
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


def raw(path, headers=None):
    try:
        with urllib.request.urlopen(urllib.request.Request(BASE + path, headers=headers or {}), timeout=20) as x:
            return x.status, x.headers.get("Content-Type"), x.read()
    except urllib.error.HTTPError as e:
        return e.code, e.headers.get("Content-Type"), e.read()


data = tempfile.mkdtemp(prefix="hb-api-")
env = dict(os.environ, HONE_BIRDS_DATA=data, HONE_BIRDS_PORT=str(PORT), HONE_BIRDS_ADMIN_TOKEN=ADMIN,
           HONE_DEVICES_ADMIN_TOKEN=ADMIN, HONE_NODE_URL="http://127.0.0.1:1", HONE_SEALS="0")
srv = subprocess.Popen([sys.executable, os.path.join(HERE, "hone_birds.py")], env=env, stderr=open(os.path.join(data, "server.log"), "wb"))
A = {"X-Hone-Admin": ADMIN}
try:
    for _ in range(50):
        try: urllib.request.urlopen(BASE + "/api/birds/health", timeout=1); break
        except Exception: time.sleep(0.2)
    c, r = call("GET", "/api/v1")
    check("index open, lists prices and plans", c == 200 and r["prices_hunits"]["index"] == 1000 and "native" in r["plans"])
    c, r = call("GET", "/api/v1/insects/health"); check("no key: 401", c == 401)
    c, r = call("GET", "/api/v1/insects/health", headers={"Authorization": "Bearer hk_n_nope"}); check("bad key: 401", c == 401)
    # admin is locked and never reachable through v1
    c, r = call("POST", "/api/birds/admin/api/partners", {"partner": "x", "plan": "paid"}); check("admin needs token", c == 403)
    for p, plan in (("birderlands", "native"), ("acme-insure", "paid"), ("trial-co", "test")):
        c, r = call("POST", "/api/birds/admin/api/partners", {"partner": p, "name": p, "plan": plan}, A); assert c == 200, r
    keys = {}
    for p in ("birderlands", "acme-insure", "trial-co"):
        c, r = call("POST", "/api/birds/admin/api/keys", {"partner": p, "label": "test"}, A)
        keys[p] = {"Authorization": "Bearer " + r["key"]}
    check("key prefix shows the plan", r["key"].startswith("hk_t_"))
    import sqlite3
    db = sqlite3.connect(os.path.join(data, "birds.db"))
    check("only the hash is stored", r["key"] not in json.dumps(db.execute("SELECT * FROM api_keys").fetchall()))
    c, r = call("GET", "/api/v1/birds/admin/held", headers=keys["birderlands"]); check("no admin through v1", c == 404)
    # native: metered, never charged
    for _ in range(3):
        c, r = call("GET", "/api/v1/insects/area?cell=876d24ab4ffffff", headers=keys["birderlands"])
    check("native reads the insect index", c == 200 and r["devices"] == 0)
    c, u = call("GET", "/api/v1/usage", headers=keys["birderlands"])
    check("native metered as would-cost, charged 0", u["today"]["index"] == {"calls": 3, "hunits": 0, "would_hunits": 3000} and u["balance_hunits"] == 0)
    # alias path works too
    c, r = call("GET", "/api/birds/v1/insects/health", headers=keys["birderlands"]); check("/api/birds/v1 alias", c == 200 and r["ok"] is True)
    # media: photo bytes and call recordings through v1 (raw, not JSON-wrapped)
    JPEG = bytes([0xFF, 0xD8, 0xFF, 0xE0]) + b"fakejpeg" + bytes([0xFF, 0xD9])
    for pid, hid in (("a" * 24, 0), ("b" * 24, 1)):
        db.execute("INSERT INTO photos(id,latin,t,license,account,pub,hidden,verified) VALUES(?,?,?,?,?,?,?,1)",
                   (pid, "Turdus merula", 1, "CC0", "acct", "pub", hid))
        open(os.path.join(data, "photos", pid + ".jpg"), "wb").write(JPEG)
    rec = [{"id": "1", "file": "https://xeno-canto.org/1/download", "lic": "CC-BY", "by": "x"}]
    db.execute("INSERT INTO xc_calls(latin,body,updated) VALUES(?,?,?)", ("Turdus merula", json.dumps(rec), int(time.time())))
    db.commit()
    H = keys["birderlands"]
    ph, cl = "/api/v1/birds/photos/" + "a" * 24 + ".jpg", "/api/v1/birds/call/Turdus%20merula"
    check("photo needs a key", raw(ph)[0] == 401)
    check("call needs a key", raw(cl)[0] == 401)
    c, t, b = raw(ph, H); check("photo: raw JPEG bytes, image/jpeg", c == 200 and t == "image/jpeg" and b == JPEG)
    c, r = call("GET", cl, headers=H)
    check("call: source and recordings", c == 200 and r["source"] == "xeno-canto.org" and r["recordings"] == rec)
    c, t, b = raw("/api/v1/birds/photos/" + "b" * 24 + ".jpg", H); check("hidden photo stays 404", c == 404)
    c, u = call("GET", "/api/v1/usage", headers=H)
    check("photo and call count as lookup", u["today"]["lookup"]["calls"] >= 3 and u["today"]["lookup"]["would_hunits"] >= 300)
    codes = [call("GET", cl, headers=H)[0] for _ in range(65)]
    check("per-IP 60/h limit does not apply to partners", set(codes) == {200})
    c, r = call("GET", "/api/birds/call/Turdus%20merula")
    check("keyless /api/birds/call still has the IP limit", c == 200)
    # paid: 402 with no balance, debited per successful call, ledger replays
    c, r = call("GET", "/api/v1/insects/area?cell=876d24ab4ffffff", headers=keys["acme-insure"]); check("paid, empty balance: 402", c == 402)
    c, r = call("POST", "/api/birds/admin/api/credit", {"partner": "acme-insure", "hunits": 1500, "note": "invoice 1"}, A)
    check("credit", r["balance_hunits"] == 1500)
    c, r = call("GET", "/api/v1/insects/area?cell=876d24ab4ffffff", headers=keys["acme-insure"]); check("paid call ok", c == 200)
    c, r = call("GET", "/api/v1/insects/health", headers=keys["acme-insure"]); check("lookup ok", c == 200)
    c, u = call("GET", "/api/v1/usage", headers=keys["acme-insure"]); check("debited 1000 + 100", u["balance_hunits"] == 400)
    c, r = call("GET", "/api/v1/insects/area?cell=876d24ab4ffffff", headers=keys["acme-insure"]); check("not enough for an index call: 402", c == 402)
    c, r = call("GET", "/api/v1/insects/area?cell=bad", headers=keys["acme-insure"])
    c2, u = call("GET", "/api/v1/usage", headers=keys["acme-insure"])
    check("failed calls are not charged", c in (400, 402) and u["balance_hunits"] == 400)
    led = db.execute("SELECT kind, hunits, balance_after FROM api_ledger WHERE partner='acme-insure' ORDER BY id").fetchall()
    check("ledger replays to the balance", led[0] == ("credit", 1500, 1500) and sum(x[1] for x in led) == 400 == led[-1][2])
    # contributing is free even on paid
    c, r = call("POST", "/api/v1/insects/reports", {"payload": "{}"}, keys["acme-insure"])
    check("contribute class costs 0 (bad payload just fails)", c == 400 and call("GET", "/api/v1/usage", headers=keys["acme-insure"])[1]["balance_hunits"] == 400)
    # test plan: rate limit 60/min
    codes = [call("GET", "/api/v1/insects/health", headers=keys["trial-co"])[0] for _ in range(62)]
    check("test plan rate-limited at 60/min", codes.count(200) == 60 and codes[-1] == 429)
    # partners never see each other's usage
    c, u = call("GET", "/api/v1/usage", headers=keys["trial-co"]); check("usage is per partner", u["partner"] == "trial-co" and "index" not in u["today"])
    # revoke
    pre = db.execute("SELECT prefix FROM api_keys WHERE partner='trial-co'").fetchone()[0]
    call("POST", "/api/birds/admin/api/keys/revoke", {"prefix": pre}, A)
    c, r = call("GET", "/api/v1/insects/health", headers=keys["trial-co"]); check("revoked key: 401", c == 401)
    # old unauthenticated paths still work (existing apps)
    c, r = call("GET", "/api/birds/insects/health"); check("legacy path unchanged", c == 200)
    print(f"ALL {ok} API TESTS PASSED")
finally:
    srv.terminate()
    err = open(os.path.join(data, "server.log"), errors="replace").read()  # a file, not a pipe: an undrained pipe stalls the server
    assert "hk_" not in err, "an API key leaked into the server log"
