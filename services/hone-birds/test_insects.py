"""Tests for the insect intake. Runs on a COPY of the indexer with a scratch data folder.
Usage: HONE_BIRDS_DATA=<scratch> python3 test_insects.py   (run from the copy's folder)"""
import json, os, random, sys, time

sys.path.insert(0, os.getcwd())
import h3

import hone_birds as B
import hone_insects as I

ok = 0
def check(name, cond):
    global ok
    assert cond, name
    ok += 1
    print("ok", name)

I._verify = lambda body: (json.loads(body["payload"]), "pub", 1)
SS, SA, SM, AH = (13.70, -89.20), (13.99, -89.56), (13.48, -88.18), (13.92, -89.84)
END = int(time.time()) - 60
START = END - 8 * 3600

def report(account, ll, passes, integrity="strong", sid=None, start=START, end=END, minutes=480):
    body = {"payload": json.dumps({"v": 1, "sid": sid or f"{account}-{random.random()}", "account": account,
            "cell": h3.latlng_to_cell(*ll, 11), "model": "test",
            "session": {"start": start, "end": end, "minutes_listened": minutes, "still": True, "integrity": integrity},
            "passes": passes})}
    return I.add_report(body)

def flyby(t, **kw):
    p = {"t": t, "windows": 3, "p_max": 0.95, "species_mix": {"Aedes aegypti": 0.9}, "env_cv": 0.3,
         "playback_score": 0.1, "fingerprint_match": False, "set_aside": False}
    p.update(kw); return p

# 1. Hone re-judges every pass; the phone's flag is evidence only
r = report("a1", SS, [flyby(START + 100), flyby(START + 200, windows=34, set_aside=False),
                      flyby(START + 300, windows=7, env_cv=0.08), flyby(START + 400, fingerprint_match=True),
                      flyby(START + 500, p_max=0.3), flyby(START + 600, set_aside=True, reason="flat")])
check("only the real flyby counts", r["counted"] == 1 and r["set_aside"] == 5)
rows = {x["i"]: json.loads(x["reasons"]) for x in B.q("SELECT i, reasons FROM insect_passes WHERE sid LIKE 'a1-%'")}
check("long", rows[1] == ["long"]); check("flat", rows[2] == ["flat"]); check("known recording", rows[3] == ["known-recording"])
check("weak", rows[4] == ["weak"]); check("phone set-aside kept", rows[5] == ["phone"])
check("6-window pass with real variation counts", I.judge(flyby(0, windows=6, env_cv=0.4)) == [])
check("10 windows ok, 11 long", I.judge(flyby(0, windows=10, env_cv=0.4)) == [] and I.judge(flyby(0, windows=11, env_cv=0.4)) == ["long"])
check("playback in shadow mode holds nothing", I.judge(flyby(0, playback_score=0.99)) == [])

# 2. Stored at res 7 only, duplicates ignored
c = B.q("SELECT cell7 FROM insect_sessions WHERE sid LIKE 'a1-%'")[0]["cell7"]
check("cell stored at res 7", h3.get_resolution(c) == 7)
r = report("a1", SS, [flyby(START + 10)], sid="dup"); r2 = report("a1", SS, [flyby(START + 10)], sid="dup")
check("duplicate sid ignored", r2.get("duplicate") is True)

# 3. Diurnal weight
noon_utc = (END // 86400) * 86400 + 18 * 3600            # ~noon solar in El Salvador (UTC-6)
check("Aedes at noon full weight", I.weight("Aedes", noon_utc, c) == 1.0)
check("Anopheles at noon half weight", I.weight("Anopheles", noon_utc, c) == 0.5)
check("Aedes at 2 a.m. half weight", I.weight("Aedes", noon_utc + 14 * 3600, c) == 0.5)

# 4. Broadcast: same genus same minute, 5 accounts, 3+ far-apart areas -> held
T = START + 5000
places = [SS, SA, SM, AH, SS]
res = [report(f"b{k}", ll, [flyby(T + k)]) for k, ll in enumerate(places)]
held = B.q("SELECT COUNT(*) AS n FROM insect_passes WHERE held='broadcast'")[0]["n"]
check("broadcast passes held", held == 5 and res[-1]["held"] >= 1)
check("held passes do not count", B.q("SELECT SUM(counted) AS s FROM insect_passes WHERE held='broadcast'")[0]["s"] == 0)

# 5. Integrity gates the index, not the listening
r = report("weak1", SS, [flyby(START + 900)], integrity="basic")
check("basic integrity: stored, not index-eligible", r["index_ok"] is False and r["counted"] == 1)

# 6. Area index: needs 5 devices; outliers two weeks running are left out
LL = (13.49, -89.32)                                      # a fresh area (La Libertad), nothing else reported there
cell = h3.latlng_to_cell(*LL, 7)
week = I.week_of(END)
out = I.area(cell, week)
check("fewer than 5 devices: no index", out["index"] is None and out["pool_eligible"] is False)
prev_end = END - 7 * 86400
for k, n in enumerate([3, 4, 2, 5, 60]):                  # natural spread, one device inflated 10x+
    for e in (END, prev_end):
        report(f"z{k}", LL, [flyby(e - 8 * 3600 + 60 * j + 5) for j in range(n)], start=e - 8 * 3600, end=e)
out = I.area(cell, week)
check("index with 5 devices", out["devices"] >= 5 and out["index"] is not None)
check("outlier left out", out["devices_excluded"] == 1 and abs(out["index"] - 14 / 4 / 8) < 0.25)
check("no per-device data in the area output", "accounts" not in json.dumps(out) and "z4" not in json.dumps(out))
check("pool never eligible without ground truth", out["pool_eligible"] is False)
for bad in ("zz", h3.latlng_to_cell(*AH, 9)):
    try:
        I.area(bad); check("bad cell refused", False)
    except ValueError:
        check("bad cell refused", True)
z = I.robust_z({"a": 1.0, "b": 1.2, "c": 0.9, "d": 1.1, "e": 1.0, "f": 9.0})
check("robust z flags the inflated device only", abs(z["f"]) > 3.5 and all(abs(z[k]) < 3.5 for k in "abcde"))
z = I.robust_z({"a": 1.0, "b": 1.4, "c": 0.7, "d": 1.2, "e": 0.8, "f": 2.6})
check("robust z leaves natural spread alone", all(abs(v) < 3.5 for v in z.values()))
h = I.health()
check("health counts", h["sessions"] > 10 and h["held"] == 5)
print(f"ALL {ok} INSECT TESTS PASSED")
