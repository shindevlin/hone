"""Tests for the game-facing reads (N1-N3) and the insect reads (N8). Scratch data folder only.
Usage: HONE_BIRDS_DATA=<scratch> python3 test_game.py"""
import json, os, random, sys, time

sys.path.insert(0, os.getcwd())
import h3

import hone_birds as B
import hone_game as G
import hone_insects as I

ok = 0
def check(name, cond):
    global ok
    assert cond, name
    ok += 1
    print("ok", name)

B.verify = lambda body: (json.loads(body["payload"]), "pub", 1)
I._verify = B.verify
SS = (13.70, -89.20)

# N2: counts kept from the range pass, rank 0 = rarest, group key from the genus
c3 = B.area(h3.latlng_to_cell(*SS, 9))
names = ["Turdus grayi", "Amazona albifrons", "Megascops cooperi", "Anas discors"]
B.db.execute("INSERT OR REPLACE INTO ranges VALUES(?,?,?)", (c3, json.dumps(names), int(time.time()))); B.db.commit()
check("no counts yet -> None", G.with_counts(c3, names) is None)
G.save_counts(c3, {"Turdus grayi": 900, "Amazona albifrons": 40, "Megascops cooperi": 3, "Anas discors": 120})
rows = {r["latin"]: r for r in G.with_counts(c3, names)}
check("records kept", rows["Turdus grayi"]["records"] == 900)
check("rank: rarest 0, commonest 1", rows["Megascops cooperi"]["rank"] == 0.0 and rows["Turdus grayi"]["rank"] == 1.0)
check("group key from genus", rows["Amazona albifrons"]["group"] == "parrots" and rows["Anas discors"]["group"] == "ducks")
check("no group for a species outside the groups", rows["Turdus grayi"]["group"] is None)

# N1: country range builds in the background from GBIF facets
calls = []
def fake_gbif(url):
    calls.append(url)
    if "facet=gadmLevel1Gid" in url:   # a border region of a neighbour leaks into the facet; it must be dropped
        return {"facets": [{"counts": [{"name": "SLV.1_1", "count": 400}, {"name": "SLV.2_1", "count": 100},
                                       {"name": "HND.14_1", "count": 90}]}]}
    if "gadmLevel1Gid=SLV.2_1" in url:   # only 2 records of Amazona here (summed over the group queries): below
        n = 2 if not any("gadmLevel1Gid=SLV.2_1" in u for u in calls[:-1]) else 0   # REGION_MIN, not "lives here"
        return {"facets": [{"counts": [{"name": "1", "count": n}]}]}
    if "gadmLevel1Gid=" in url:
        return {"facets": [{"counts": [{"name": "1", "count": 40}]}]}
    if "month=" in url:
        m = int(url.split("month=")[1])
        return {"facets": [{"counts": [{"name": "1", "count": 30 if m in (11, 12, 1) else 1}, {"name": "2", "count": 3}]}]}
    return {"facets": [{"counts": [{"name": "1", "count": 500}, {"name": "2", "count": 3}]}]}
G._gbif = fake_gbif
G._gbif_name = lambda k: {1: "Amazona albifrons", 2: "Vagrantus rarus"}[k]
r = G.country_range("sv")
check("first call: building", r["status"] == "building")
for _ in range(50):
    if "SV" not in G._building: break
    time.sleep(0.1)
r = G.country_range("SV")
check("country ready", r["status"] == "ready" and r["country"] == "SV")
sp = {s["latin"]: s for s in r["species"]}
check("rare records dropped (<20)", "Vagrantus rarus" not in sp)
check("season months", sp["Amazona albifrons"]["months"] == [1, 11, 12] and sp["Amazona albifrons"]["group"] == "parrots")
check("regions per species (3+ records)", sp["Amazona albifrons"]["regions"] == ["SLV.1_1"])
check("regions_all: the country's own regions only", r["regions_all"] == ["SLV.1_1", "SLV.2_1"] and "GADM" in r["region_scheme"])
check("country filter used", all("country=SV" in u for u in calls))
G._db.execute("UPDATE country_ranges SET body=? WHERE cc='SV'", (json.dumps({"country": "SV", "species": []}),))
r = G.country_range("SV")
check("a range cached before regions is rebuilt", r["status"] == "refreshing")
for _ in range(50):
    if "SV" not in G._building: break
    time.sleep(0.1)
check("rebuilt with regions", "regions_all" in G.country_range("SV"))
for bad in ("S", "S1", "USA"):
    try: G.country_range(bad); check("bad country refused", False)
    except ValueError: check("bad country refused", True)

# N3: POST sightings returns ids + status; sightings/mine gives Hone's verdict, signed and fresh only
B.db.execute("INSERT OR REPLACE INTO ranges VALUES(?,?,?)", (c3, json.dumps(names), int(time.time()))); B.db.commit()
now_w = int(time.time()) // 900
cell = h3.latlng_to_cell(*SS, 9)
body = {"payload": json.dumps({"v": 1, "sid": "g1", "window": now_w, "cell": cell, "model": "t", "account": "pl",
        "species": [{"name": "Turdus grayi", "conf_q8": 220}, {"name": "Strix nebulosa", "conf_q8": 150}]})}
res = B.add_sighting(body)
st = {r["latin"]: r["status"] for r in res["rows"]}
check("ids returned", {r["id"] for r in res["rows"]} == {"g1:0", "g1:1"})
check("in range accepted, unlikely held", st["Turdus grayi"] == "accepted" and st["Strix nebulosa"] == "held")
p = {"kind": "sightings_mine", "account": "pl", "since": 0, "ts": int(time.time())}
mine = G.sightings_mine(p, 1)
check("mine lists both with status", {r["id"]: r["status"] for r in mine["rows"]} == {"g1:0": "accepted", "g1:1": "held"})
check("reason given for held", [r for r in mine["rows"] if r["id"] == "g1:1"][0]["reason"] == "unlikely here")
for bad, v in ((dict(p, ts=1), 1), (dict(p, kind="x"), 1), (p, 0)):
    try: G.sightings_mine(bad, v); check("bad mine request refused", False)
    except ValueError: check("bad mine request refused", True)
check("another account sees nothing of pl", G.sightings_mine(dict(p, account="other"), 1)["rows"] == [])

# N8: per-genus index, trend, verdict by session, my week
END = int(time.time()) - 60; START = END - 8 * 3600
LL = (13.49, -89.32); c7 = h3.latlng_to_cell(*LL, 7)
def rep(acct, n, genus="Aedes aegypti", sid=None, integrity="strong", end=END):
    passes = [{"t": end - 8 * 3600 + 60 * j + 5, "windows": 3, "p_max": 0.9, "species_mix": {genus: 0.9}, "env_cv": 0.3}
              for j in range(n)]
    passes.append({"t": end - 100, "windows": 30, "p_max": 0.9, "species_mix": {genus: 0.9}, "env_cv": 0.3})
    return I.add_report({"payload": json.dumps({"v": 1, "sid": sid or f"{acct}-{random.random()}", "account": acct,
        "cell": h3.latlng_to_cell(*LL, 10), "model": "t",
        "session": {"start": end - 8 * 3600, "end": end, "minutes_listened": 480, "still": True, "integrity": integrity},
        "passes": passes})})
for k, n in enumerate([3, 4, 2, 5, 3]):
    rep(f"m{k}", n, sid=f"s-m{k}")
    rep(f"m{k}", 2, genus="Culex quinquefasciatus")
out = I.area(c7)
check("genera indexes", out["genera"]["aedes"] is not None and out["genera"]["culex"] is not None and out["genera"]["anopheles"] == 0.0)
check("8-week trend, newest last", len(out["trend"]) == 8 and out["trend"][-1]["week"] == out["week"] and out["trend"][-1]["index"] is not None)
check("no reduction without BACI", out["reduction"] is None and "BACI" in out["reduction_method"])
v = I.verdict("s-m0")
check("session verdict", v["counted"] == 3 and v["set_aside"] == 1 and v["reasons"] == {"long": 1} and v["index_ok"] is True)
try: I.verdict("nope"); check("unknown session", False)
except LookupError: check("unknown session", True)
rep("m0", 2, sid="s-weak", integrity="basic")
mw = I.mine({"payload": json.dumps({"kind": "insects_mine", "account": "m0", "ts": int(time.time())})})
check("my week: counted and held", mw["sessions_counted"] == 2 and mw["sessions_held"] == 1)
check("held session says why", [s for s in mw["sessions"] if s["sid"] == "s-weak"][0]["session_note"].startswith("integrity"))
check("mine shows only my sessions", all(s["sid"] in ("s-m0", "s-weak") or s["sid"].startswith("m0-") for s in mw["sessions"]))
print(f"ALL {ok} GAME TESTS PASSED")
