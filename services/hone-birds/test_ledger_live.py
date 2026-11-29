"""Live test: the observation ledger fills from the running indexer, and its admin reads work.

Starts hone_birds.py on a temporary port and data dir, posts a signed sighting, inserts a stored row
between runs (backfill), and checks the ledger, first reporter and freshness through the admin API.
Run: python3 test_ledger_live.py
"""
import json, os, sqlite3, subprocess, sys, tempfile, time, urllib.error, urllib.request

import h3
from nacl.signing import SigningKey

HERE = os.path.dirname(os.path.abspath(__file__))
PORT = 20460 + os.getpid() % 400
BASE = "http://127.0.0.1:%d" % PORT
ADMIN = "test-admin-token"
LIVE = "livetest"
SEED = "seedacct"

ok = 0


def check(name, cond):
    global ok
    assert cond, name
    ok += 1
    print("ok", name)


def canon(o):
    return json.dumps(o, sort_keys=True, separators=(",", ":"), ensure_ascii=False)


def env(payload, sk):
    ps = canon(payload)
    return {"payload": ps, "pub": sk.verify_key.encode().hex(), "sig": sk.sign(ps.encode()).signature.hex()}


def call(method, path, body=None, headers=None):
    data = json.dumps(body).encode() if body is not None else None
    req = urllib.request.Request(BASE + path, data=data, method=method,
                                 headers={"Content-Type": "application/json", **(headers or {})})
    try:
        with urllib.request.urlopen(req, timeout=20) as x:
            return x.status, json.loads(x.read())
    except urllib.error.HTTPError as e:
        return e.code, json.loads(e.read() or b"{}")


def start(data):
    e = dict(os.environ, HONE_BIRDS_DATA=data, HONE_BIRDS_PORT=str(PORT), HONE_DEVICES_ADMIN_TOKEN=ADMIN,
             HONE_NODE_URL="http://127.0.0.1:1", HONE_SEALS="0")
    srv = subprocess.Popen([sys.executable, os.path.join(HERE, "hone_birds.py")], env=e, stderr=subprocess.PIPE)
    for _ in range(120):
        try:
            urllib.request.urlopen(BASE + "/api/birds/health", timeout=1)
            return srv
        except Exception:
            time.sleep(0.2)
    srv.kill()
    raise RuntimeError("indexer did not start")


def stop(srv):
    srv.terminate()
    try:
        srv.wait(10)
    except subprocess.TimeoutExpired:
        srv.kill()


def admin(path, body=None):
    h = {"X-Hone-Admin": ADMIN}
    if body is None:
        return call("GET", path, headers=h)
    return call("POST", path, body, headers=h)


data = tempfile.mkdtemp(prefix="ledger-live-")
live_key = SigningKey.generate()
seed_key = SigningKey.generate()
keys = {LIVE: live_key.verify_key.encode().hex(), SEED: seed_key.verify_key.encode().hex()}
keys.update({"filler%d" % i: SigningKey.generate().verify_key.encode().hex() for i in range(10)})
json.dump(keys, open(os.path.join(data, "posting_keys.json"), "w"))

now = int(time.time())
w = now // 900
cell = h3.latlng_to_cell(13.70, -89.20, 9)
seed_cell = h3.latlng_to_cell(13.60, -89.10, 9)
# ── run 1: a live signed sighting lands in the ledger ─────────────────────────────────
srv = start(data)
try:
    body = env({"v": 1, "sid": "live:0", "window": w, "cell": cell, "model": "test", "account": LIVE,
                "species": [{"name": "Turdus grayi", "conf_q8": 200, "frames": 4}]}, live_key)
    code, res = call("POST", "/api/birds/sightings", body)
    check("sighting accepted by the indexer", code == 200 and res["stored"] == 1)
    code, st = admin("/api/birds/admin/ledger/status")
    check("ledger status is admin-only data", code == 200 and st["records"] >= 1)
    check("live record is accepted with its weight", st["by_type_status"]["birds_noise"]["accepted"] >= 1)
    code, rows = admin("/api/birds/admin/ledger/verdicts?cell=" + cell + "&type=birds_noise")
    live = next(r for r in rows["verdicts"] if r["record_id"] == "live:0:0")
    check("live verdict: accepted, first reporter, carried",
          live["status"] == "accepted" and live["first_reporter"] is True and live["device_mode"] == "carried")
    check("live weight is 25 x 200/255", live["weight"] == round(25 * 200 / 255, 2))
    check("the first pass backfilled (empty history)", st["backfilled"] is not None)
finally:
    stop(srv)

# ── history: a row stored while the service was down is picked up and backfilled ──────
db = sqlite3.connect(os.path.join(data, "birds.db"))
db.execute("INSERT INTO sightings(sid, window, cell, res, latin, conf_q8, frames, account, pub, received, verified,"
           " show_name, source) VALUES(?,?,?,?,?,?,?,?,?,?,?,0,'phone')",
           ("seed:0", w, seed_cell, 9, "Turdus grayi", 255, 2, SEED, seed_key.verify_key.encode().hex(), now, 1))
db.commit()
db.close()

srv = start(data)
try:
    code, out = admin("/api/birds/admin/ledger/sync", {})
    check("incremental sync runs from the admin route", code == 200 and out["ok"] is True)
    code, rows = admin("/api/birds/admin/ledger/verdicts?cell=" + seed_cell)
    seed = next(r for r in rows["verdicts"] if r["record_id"] == "seed:0")
    check("a stored row is backfilled with its verdict", seed["status"] == "accepted" and seed["weight"] == 25.0)
    check("the stored row is the first reporter in its cell", seed["first_reporter"] is True)
    code, out = admin("/api/birds/admin/ledger/sync", {"full": True})
    check("a full backfill runs", code == 200 and out["sync"]["full"] is True
          and out["status"]["records"] >= 2)
    code, fresh = admin("/api/birds/admin/ledger/fresh?cell=" + seed_cell + "&type=birds_noise")
    row = fresh["freshness"][0]
    check("freshness is fresh for a just-accepted cell", row["state"] == "fresh" and row["devices"] >= 1)
    check("freshness names the Hone parameter", row["freshness_s"] == 7 * 86400 and row["by"] == "hour_of_week")
    code, st = admin("/api/birds/admin/ledger/status")
    check("reason codes and types are published", "duplicate" in st["reason_codes"]
          and "cell_coverage" in st["observation_types"])
    check("fresh, stale and never are all accounted for",
          st["fresh_cells"] >= 1 and st["never_cells"] >= 0 and st["stale_cells"] >= 0)
    check("the ledger status needs the admin token",
          call("GET", "/api/birds/admin/ledger/status")[0] == 403)
finally:
    stop(srv)

print("ALL %d LEDGER LIVE TESTS PASSED" % ok)

