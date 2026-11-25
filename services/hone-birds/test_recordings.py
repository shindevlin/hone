"""Library recordings intake (hone-bl-recordings-1116), end to end on a real server with a scratch data folder.
Usage: python3 test_recordings.py   (with the indexer's venv, the voice check runs for real: set TEST_VOICECHECK=1)"""
import hashlib, json, math, os, sqlite3, struct, subprocess, sys, tempfile, time, urllib.error, urllib.request, uuid

import h3
from nacl.signing import SigningKey

import test_accounts as T

HERE = os.path.dirname(os.path.abspath(__file__))
PORT = 24460 + os.getpid() % 500
BASE = f"http://127.0.0.1:{PORT}"
ADMIN = "test-admin-token"
A = {"X-Hone-Admin": ADMIN}
ok = 0


def check(name, cond):
    global ok
    assert cond, name
    ok += 1
    print("ok", name)


def req(method, path, data=None, headers=None):
    r = urllib.request.Request(BASE + path, data=data, method=method, headers=headers or {})
    try:
        with urllib.request.urlopen(r, timeout=30) as x:
            return x.status, json.loads(x.read())
    except urllib.error.HTTPError as e:
        return e.code, json.loads(e.read() or b"{}")


def jcall(method, path, body=None, headers=None):
    return req(method, path, json.dumps(body).encode() if body is not None else None, {"Content-Type": "application/json", **(headers or {})})


def wav(seconds=3.0, rate=32000, ch=1, hz=2500.0):
    n = int(seconds * rate)
    pcm = b"".join(struct.pack("<h", int(8000 * math.sin(2 * math.pi * hz * i / rate))) * ch for i in range(n))
    return (b"RIFF" + struct.pack("<I", 36 + len(pcm)) + b"WAVE" + b"fmt " + struct.pack("<IHHIIHH", 16, 1, ch, rate, rate * 2 * ch, 2 * ch, 16)
            + b"data" + struct.pack("<I", len(pcm)) + pcm)


def env(sk, payload):
    ps = T.canon(payload)
    return {"payload": ps, "pub": sk.verify_key.encode().hex(), "sig": sk.sign(ps.encode()).signature.hex()}


def payload(account, audio, **kw):
    p = {"kind": "recording", "account": account, "sha256": hashlib.sha256(audio).hexdigest(), "seconds": 3.0, "latin": "Turdus grayi",
         "grade": "A", "cell": CELL, "t": int(time.time() // 60), "model": "perch-v2", "terms": "library-terms@1.2", "voices_removed": True}
    p.update(kw)
    return p


def multipart(envelope, audio, ctype="audio/wav"):
    b = uuid.uuid4().hex
    body = (f"--{b}\r\nContent-Disposition: form-data; name=\"envelope\"\r\nContent-Type: application/json\r\n\r\n".encode()
            + json.dumps(envelope).encode() + f"\r\n--{b}\r\nContent-Disposition: form-data; name=\"audio\"; filename=\"clip.wav\"\r\n"
            f"Content-Type: {ctype}\r\n\r\n".encode() + audio + f"\r\n--{b}--\r\n".encode())
    return body, {"Content-Type": f"multipart/form-data; boundary={b}"}


def post_rec(sk, p, audio, path="/api/birds/recordings", headers=None):
    body, h = multipart(env(sk, p), audio)
    return req("POST", path, body, {**h, **(headers or {})})


CELL = h3.latlng_to_cell(13.70, -89.20, 9)
data = tempfile.mkdtemp(prefix="hb-rec-")
PL, OT = SigningKey.generate(), SigningKey.generate()
keys = {f"filler{i}": SigningKey.generate().verify_key.encode().hex() for i in range(11)}
keys.update({"pl": PL.verify_key.encode().hex(), "ot": OT.verify_key.encode().hex()})
json.dump(keys, open(os.path.join(data, "posting_keys.json"), "w"))
envv = dict(os.environ, HONE_BIRDS_DATA=data, HONE_BIRDS_PORT=str(PORT), HONE_BIRDS_ADMIN_TOKEN=ADMIN,
            HONE_DEVICES_ADMIN_TOKEN=ADMIN, HONE_NODE_URL="http://127.0.0.1:1", HONE_SEALS="0")
srv = subprocess.Popen([sys.executable, os.path.join(HERE, "hone_birds.py")], env=envv, stderr=subprocess.DEVNULL)
try:
    for _ in range(50):
        try: urllib.request.urlopen(BASE + "/api/birds/health", timeout=1); break
        except Exception: time.sleep(0.2)
    db = sqlite3.connect(os.path.join(data, "birds.db"))
    db.execute("INSERT OR REPLACE INTO ranges VALUES(?,?,?)", (h3.latlng_to_cell(*h3.cell_to_latlng(CELL), 3), json.dumps(["Turdus grayi"]), int(time.time())))
    db.commit()

    a = wav()
    c, r = post_rec(PL, payload("pl", a), a); check("intake: a signed clip is taken", c == 200 and r["id"].startswith("rec_") and r["status"] in ("checking", "accepted"))
    rid = r["id"]
    check("Hone keeps the only copy", os.path.exists(os.path.join(data, "recordings", hashlib.sha256(a).hexdigest()[:2], hashlib.sha256(a).hexdigest() + ".wav")))
    c, r = post_rec(PL, payload("pl", a), a); check("a resend gets the same id", c == 200 and r["id"] == rid and r["duplicate"])
    c, r = jcall("GET", f"/api/birds/recordings/{rid}"); check("status by id, no account or place", c == 200 and r["id"] == rid and "account" not in r and "cell" not in r and r["terms"] == "library-terms@1.2")
    c, r = jcall("GET", "/api/birds/recordings/rec_" + "0" * 20); check("unknown id is 404", c == 404)

    x = wav(hz=1234)   # a new clip (a known one would just come back as a duplicate)
    bad = [("sha256 must match", payload("pl", x, sha256="0" * 64)),
           ("voices_removed required", payload("pl", x, voices_removed=False)),
           ("terms version required", payload("pl", x, terms="v1")),
           ("cell res <= 9", payload("pl", x, cell=h3.latlng_to_cell(13.7, -89.2, 10))),
           ("seconds must match", payload("pl", x, seconds=9)),
           ("latin must be a name", payload("pl", x, latin="<b>")),
           ("t not in the future", payload("pl", x, t=int(time.time() // 60) + 600))]
    for name, p in bad:
        c, r = post_rec(PL, p, x); check(name, c == 400)
    st = wav(ch=2); c, r = post_rec(PL, payload("pl", st), st); check("stereo refused", c == 400 and "mono" in r["error"])
    lo = wav(rate=16000); c, r = post_rec(PL, payload("pl", lo), lo); check("16 kHz refused", c == 400 and "32 kHz" in r["error"])
    lg = wav(seconds=61); c, r = post_rec(PL, payload("pl", lg, seconds=61), lg); check("over 60 s refused", c in (400, 413))
    c, r = post_rec(OT, payload("pl", a), a); check("another account's key is refused", c == 400)
    nk = SigningKey.generate(); b2 = wav(hz=3000)
    c, r = post_rec(nk, payload("newbie", b2), b2); check("an unknown account is held until its key is known", c == 200 and r["status"] == "held" and "linked" in r["reason"])
    held = r["id"]

    import base64
    b3 = wav(hz=3500)
    c, r = jcall("POST", "/api/birds/recordings", {"envelope": env(PL, payload("pl", b3)), "audio_b64": base64.b64encode(b3).decode()})
    check("JSON body works too", c == 200 and r["status"] in ("checking", "accepted"))

    # the player's own list, signed and fresh
    m = {"kind": "recordings_mine", "account": "pl", "since": 0, "ts": int(time.time())}
    c, r = jcall("POST", "/api/birds/recordings/mine", env(PL, m)); check("mine: my rows", c == 200 and len(r["rows"]) == 2 and {x["id"] for x in r["rows"]} >= {rid})
    c, r = jcall("POST", "/api/birds/recordings/mine", env(PL, dict(m, ts=int(time.time()) - 3600))); check("mine: stale refused", c == 400)
    c, r = jcall("POST", "/api/birds/recordings/mine", env(OT, dict(m, account="ot"))); check("mine: only mine", c == 200 and r["rows"] == [])

    # partner import (server to server, the testers' existing clips)
    jcall("POST", "/api/birds/admin/api/partners", {"partner": "birderlands", "name": "Birderlands", "plan": "native"}, A)
    jcall("POST", "/api/birds/admin/api/partners", {"partner": "acme", "name": "Acme", "plan": "test"}, A)
    BK = {"Authorization": "Bearer " + jcall("POST", "/api/birds/admin/api/keys", {"partner": "birderlands"}, A)[1]["key"]}
    AK = {"Authorization": "Bearer " + jcall("POST", "/api/birds/admin/api/keys", {"partner": "acme"}, A)[1]["key"]}
    b4 = wav(hz=4000)
    c, r = post_rec(PL, payload("pl", b4, t=int(time.time() // 60) - 4 * 1440), b4, "/api/v1/birds/recordings/import"); check("import needs a partner key", c == 401)
    c, r = post_rec(PL, payload("pl", b4), b4, "/api/v1/birds/recordings/import", AK); check("only Birderlands imports", c == 403)
    c, r = post_rec(PL, payload("pl", b4, t=int(time.time() // 60) - 4 * 1440), b4, "/api/v1/birds/recordings/import", BK)
    check("import with the player's original signature", c == 200 and r["status"] in ("checking", "accepted"))
    c, r = post_rec(PL, payload("pl", b4, t=int(time.time() // 60) - 4 * 1440), b4, "/api/v1/birds/recordings/import", BK)
    check("import is idempotent", c == 200 and r.get("duplicate"))

    # N4: accepted listening per account per day at res 7, server to server
    w_now = int(time.time() // 900)
    c7 = h3.cell_to_parent(CELL, 7)
    for i, (sk, acct) in enumerate([(PL, "pl"), (PL, "pl"), (nk, "newbie")]):
        win = {"v": 1, "sid": f"w{i}", "window": w_now - i, "cell": c7, "frames": 100, "human": 0, "silenced": 0, "tz_min": 0,
               "source": "phone", "account": acct, "species": []}
        c, r = jcall("POST", "/api/birds/windows", env(sk, win)); assert c == 200, r
    today = time.strftime("%Y-%m-%d", time.gmtime())
    c, r = jcall("GET", f"/api/v1/birds/listening/daily?account=pl&from={today}"); check("listening/daily needs a partner key", c == 401)
    c, r = jcall("GET", f"/api/v1/birds/listening/daily?account=pl&from={today}", headers=AK); check("listening/daily: trusted partners only", c == 403)
    c, r = jcall("GET", f"/api/v1/birds/listening/daily?account=pl&from={today}", headers=BK)
    mins = sum(d["minutes"] for d in r.get("days", []))
    check("listening/daily: accepted minutes at res 7", c == 200 and mins == 30 and all(x["cell"] == c7 for d in r["days"] for x in d["cells"]))
    c, r = jcall("GET", f"/api/v1/birds/listening/daily?from={today}", headers=dict(BK, **{"X-Hone-Account": "pl"}))
    check("listening/daily: account in a header", c == 200 and sum(d["minutes"] for d in r["days"]) == 30)
    hd = int(time.time()) // 86400
    c, r = jcall("GET", f"/api/v1/birds/heard-days?from={hd - 1}&to={hd + 1}"); check("heard-days needs a partner key", c == 401)
    c, r = jcall("GET", f"/api/v1/birds/heard-days?from={hd - 1}&to={hd + 1}", headers=dict(AK, **{"X-Hone-Account": "pl"}))
    check("heard-days: trusted partners only", c == 403)
    c, r = jcall("GET", f"/api/v1/birds/heard-days?from={hd - 1}&to={hd + 1}", headers=dict(BK, **{"X-Hone-Account": "pl"}))
    check("heard-days: account in a header", c == 200 and r["account"] == "pl" and "days" in r)
    c, r = jcall("GET", f"/api/v1/birds/heard-days?from={hd - 1}&to={hd + 1}", headers=BK); check("heard-days: no account refused", c == 400)
    c, r = jcall("GET", f"/api/v1/birds/listening/daily?account=newbie&from={today}", headers=BK)
    check("listening/daily: an unknown key's windows aren't accepted", c == 200 and r["days"] == [])

    # the key becomes known: the held clip gets checked
    keys["newbie"] = nk.verify_key.encode().hex()
    c, r = jcall("POST", "/api/birds/admin/posting-keys", keys, A); check("posting keys refreshed", c == 200)
    c, r = jcall("GET", f"/api/birds/recordings/{held}"); check("held clip moves on once its key is known", r["status"] in ("checking", "accepted"))

    if os.environ.get("TEST_VOICECHECK") == "1":   # the real speech check (needs av + onnxruntime + the model)
        for _ in range(120):
            if jcall("GET", f"/api/birds/recordings/{rid}")[1]["status"] != "checking": break
            time.sleep(1)
        c, r = jcall("GET", f"/api/birds/recordings/{rid}"); check("no speech + in range -> accepted", r["status"] == "accepted")

    # withdraw: signed by the owner, deletes the audio
    w = {"kind": "recording_withdraw", "account": "ot", "id": rid, "ts": int(time.time())}
    c, r = jcall("POST", f"/api/birds/recordings/{rid}/withdraw", env(OT, w)); check("someone else can't withdraw it", c == 404)
    c, r = jcall("POST", f"/api/birds/recordings/{rid}/withdraw", env(PL, dict(w, account="pl"))); check("withdraw", c == 200 and r["status"] == "withdrawn")
    check("the audio is gone", not os.path.exists(os.path.join(data, "recordings", hashlib.sha256(a).hexdigest()[:2], hashlib.sha256(a).hexdigest() + ".wav")))
    c, r = jcall("GET", f"/api/birds/recordings/{rid}"); check("the verdict record stays", r["status"] == "withdrawn")
    c, r = jcall("POST", "/api/birds/recordings/admin/review", {"id": held, "status": "accepted"}); check("review needs admin", c == 403)
    c, r = jcall("POST", "/api/birds/recordings/admin/review", {"id": held, "status": "accepted"}, A); check("admin review settles one", c == 200 and r["status"] == "accepted")
    c, r = jcall("GET", "/api/birds/recordings/health"); check("health counts", c == 200 and r["by_status"].get("withdrawn") == 1)
    print(f"ALL {ok} RECORDINGS TESTS PASSED")
finally:
    srv.kill()
