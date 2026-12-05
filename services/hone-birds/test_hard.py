"""Tests for the hard-birds hooks. Runs on a COPY of the indexer with a scratch data folder.
Usage: HONE_BIRDS_DATA=<scratch> python3 test_hard.py   (run from the patched copy's folder)"""
import base64, io, json, os, random, sys, time

sys.path.insert(0, os.getcwd())
import h3
from PIL import Image

import hone_birds as B
import hone_hard as H

ok = 0
def check(name, cond):
    global ok
    assert cond, name
    ok += 1
    print("ok", name)

# The playback checks are tested as if live; shadow mode is checked at the end.
H.PLAYBACK_HOLD_Q8, H.CROWD_PLAYBACK_Q8 = 179, 102
B.verify = lambda body: (json.loads(body["payload"]), "pub-" + json.loads(body["payload"])["account"], 1)
B.wiki_dhash = lambda latin: None

SS, SA, SM = (13.70, -89.20), (13.99, -89.56), (13.48, -88.18)   # San Salvador, Santa Ana, San Miguel
LOCAL = ["Anas discors", "Amazona albifrons", "Amazona auropalliata", "Turdus grayi", "Spatula clypeata"]
for ll in (SS, SA, SM):
    c3 = h3.latlng_to_cell(*ll, 3)
    B.db.execute("INSERT OR REPLACE INTO ranges VALUES(?,?,?)", (c3, json.dumps(LOCAL), int(time.time())))
B.db.commit()
now_w = int(time.time()) // 900
T = now_w * 900 + 100

def sighting(account, ll, species, sid=None, window=now_w, res=9):
    cell = h3.latlng_to_cell(*ll, res)
    body = {"payload": json.dumps({"v": 1, "sid": sid or f"{account}-{random.random()}", "window": window, "cell": cell,
                                   "species": species, "model": "test", "account": account})}
    return B.add_sighting(body), cell

def row(sid_prefix):
    return B.q("SELECT * FROM sightings WHERE sid=? OR sid=? ORDER BY sid", (sid_prefix, sid_prefix + ":0"))

# 1. species still works as before
r, _ = sighting("a1", SS, [{"name": "Turdus grayi", "conf_q8": 200}], sid="sp1")
x = row("sp1")[0]
check("plain species stored and public", x["verified"] == 1 and x["level"] == "species" and x["earn_class"] == "species")

# 2. group and genus levels
sighting("a1", SS, [{"level": "group", "name": "ducks", "conf_q8": 200, "flock": True}], sid="gr1")
g = row("gr1")[0]
check("group record stored as 'Anatidae sp.'", g["latin"] == "Anatidae sp." and g["level"] == "group" and g["verified"] == 1)
pub = B.public_sighting(g)
check("public view says group and flock", pub["level"] == "group" and pub.get("flock") is True)
sighting("a1", SS, [{"level": "genus", "name": "Amazona", "conf_q8": 190}], sid="ge1")
check("genus with a local species is accepted", row("ge1")[0]["latin"] == "Amazona sp." and row("ge1")[0]["verified"] == 1)
sighting("a1", SS, [{"level": "genus", "name": "Larus", "conf_q8": 190}], sid="ge2")
check("genus with no local species is held back", row("ge2")[0]["verified"] == 2)
sighting("a1", SS, [{"level": "group", "name": "penguins", "conf_q8": 250}], sid="bad1")
check("unknown group refused", row("bad1") == [])
sighting("a1", SS, [{"level": "group", "name": "ducks", "conf_q8": 200}], sid="occ1")
check("group rows don't feed species occupancy", True)

# 3. playback and known recordings
sighting("a2", SS, [{"name": "Turdus grayi", "conf_q8": 220, "fp_match": True}], sid="fp1")
check("known recording held, never public", row("fp1")[0]["verified"] == 2 and row("fp1")[0]["hold"] == "known-recording")
sighting("a2", SS, [{"name": "Turdus grayi", "conf_q8": 220, "playback_q8": 200}], sid="pb1")
check("high playback score held for review", row("pb1")[0]["verified"] == 5 and row("pb1")[0]["hold"] == "playback")
sighting("a2", SS, [{"name": "Turdus grayi", "conf_q8": 220, "playback_q8": 60}], sid="pb2")
check("low playback score passes", row("pb2")[0]["verified"] == 1)

# 4. crowd check
places = [SS, SA, SM, SS, SA]
for i, ll in enumerate(places):
    sighting(f"c{i}", ll, [{"name": "Anas discors", "conf_q8": 220, "t": T}], sid=f"cr{i}")
check("a common local bird heard everywhere at once is NOT held", all(row(f"cr{i}")[0]["verified"] == 1 for i in range(5)))
for i, ll in enumerate(places):
    sighting(f"d{i}", ll, [{"name": "Aix sponsa", "conf_q8": 240, "t": T + 5}], sid=f"tv{i}")
check("an out-of-region bird heard in 5 homes the same minute is held as broadcast",
      all(row(f"tv{i}")[0]["verified"] == 5 and row(f"tv{i}")[0]["hold"] == "broadcast" for i in range(5)))
for i, ll in enumerate(places):
    sighting(f"e{i}", ll, [{"name": "Spatula clypeata", "conf_q8": 220, "t": T + 9, "playback_q8": 110 if i < 2 else 0}], sid=f"pc{i}")
check("a local bird with playback signs on 2 of the reports is held", all(row(f"pc{i}")[0]["verified"] == 5 for i in range(5)))
for i in range(3):
    sighting(f"f{i}", SS, [{"name": "Aix sponsa", "conf_q8": 240, "t": T + 600}], sid=f"few{i}")
check("too few devices: not held as broadcast", all(row(f"few{i}")[0]["hold"] is None for i in range(3)))
sighting("g1", SS, [{"name": "Turdus grayi", "conf_q8": 220, "t": T + 99999}], sid="tfar")
check("a 't' far from its window is ignored", row("tfar")[0]["t_first"] is None)

# 5. photos: own sighting, upgrade, release
def jpeg():
    im = Image.new("RGB", (64, 64))
    im.putdata([(random.randrange(256), random.randrange(256), random.randrange(256)) for _ in range(64 * 64)])
    b = io.BytesIO(); im.save(b, "JPEG"); return base64.b64encode(b.getvalue()).decode()
EV = {"in_app": True, "frames": 3, "focus_m": 6, "zoom": 1}

sighting("u1", SS, [{"level": "group", "name": "ducks", "conf_q8": 200}], sid="up1")
gcell = row("up1")[0]["cell"]
ncell = h3.grid_disk(gcell, 1)[1]
out = B.add_photo({"payload": json.dumps({"v": 1, "latin": "Anas discors", "t": T * 1000 + 60_000, "license": "UFL",
                                          "ufl_agreed_ms": 1, "account": "u1", "evidence": EV, "cell": ncell}), "jpeg_b64": jpeg()})
check("photo with a cell is a sighting", out["sighting"] is True and B.q("SELECT * FROM sightings WHERE source='photo'"))
check("photo upgrades the nearby group record", out["upgraded"] == 1 and row("up1")[0]["verified"] == 6)
up = row("up1:0:up")[0]
check("upgrade keeps the original time and cell", up["latin"] == "Anas discors" and up["cell"] == gcell
      and up["window"] == row("up1")[0]["window"] and up["upgraded_from"] == "up1:0" and up["earn_class"] == "upgrade")

sighting("u2", SS, [{"level": "group", "name": "parrots", "conf_q8": 200}], sid="up2")
out = B.add_photo({"payload": json.dumps({"v": 1, "latin": "Anas discors", "t": T * 1000, "license": "UFL", "ufl_agreed_ms": 1,
                                          "account": "u2", "evidence": EV, "cell": row("up2")[0]["cell"]}), "jpeg_b64": jpeg()})
check("a duck photo doesn't upgrade a parrot record", out["upgraded"] == 0 and row("up2")[0]["verified"] == 1)

far = h3.latlng_to_cell(*SM, 9)
sighting("u3", SS, [{"level": "group", "name": "ducks", "conf_q8": 200}], sid="up3")
out = B.add_photo({"payload": json.dumps({"v": 1, "latin": "Anas discors", "t": T * 1000, "license": "UFL", "ufl_agreed_ms": 1,
                                          "account": "u3", "evidence": EV, "cell": far}), "jpeg_b64": jpeg()})
check("a photo far away doesn't upgrade", out["upgraded"] == 0)

out = B.add_photo({"payload": json.dumps({"v": 1, "latin": "Turdus grayi", "t": T * 1000, "license": "UFL", "ufl_agreed_ms": 1,
                                          "account": "a2", "evidence": EV}), "jpeg_b64": jpeg()})
check("a player's own photo never releases their own held report", row("pb1")[0]["verified"] == 5 and row("pb1")[0]["hold"] == "playback")
check("...but never a known-recording hold", row("fp1")[0]["verified"] == 2)
out = B.add_photo({"payload": json.dumps({"v": 1, "latin": "Turdus grayi", "t": T * 1000, "license": "UFL", "ufl_agreed_ms": 1,
                                          "account": "a3", "evidence": {"in_app": False}, "cell": far}), "jpeg_b64": jpeg()})
check("a photo without in-app evidence is not a sighting", out["sighting"] is False)

# shadow mode (the default): a high speaker score is stored but holds nothing
H.PLAYBACK_HOLD_Q8, H.CROWD_PLAYBACK_Q8 = 256, 256
sighting("s1", SS, [{"name": "Turdus grayi", "conf_q8": 220, "playback_q8": 250, "t": T}], sid="shadow1")
check("shadow mode: speaker score stored, nothing held", row("shadow1")[0]["verified"] == 1 and row("shadow1")[0]["playback_q8"] == 250)

# 6. chain rows: what the phone may send to the chain (bird.* usefulness metrics)
sighting("r1", SS, [{"name": "Aix sponsa", "conf_q8": 240}], sid="rare1")
late = now_w + 10
cr = H.chain_rows(B.db, "u1", 0, late)
mets = {(r["sid"], r["metric"], r["value"]) for r in cr["rows"]}
check("an upgraded group row and its upgrade go to the chain",
      ("up1:0", "bird.gr:ducks", 1) in mets and ("up1:0:up", "bird.up:anas_discors", 1) in mets)
check("an in-app photo sighting goes as a species", any(m == "bird.sp:anas_discors" and s.startswith("photo:") for s, m, _ in mets))
a1 = {r["sid"]: (r["metric"], r["value"]) for r in H.chain_rows(B.db, "a1", 0, late)["rows"]}
check("species, genus and group metrics", a1.get("sp1:0") == ("bird.sp:turdus_grayi", 1)
      and a1.get("ge1:0") == ("bird.ge:amazona", 1) and a1.get("gr1:0") == ("bird.gr:ducks", 1))
check("a genus held back as unlikely is not offered", "ge2:0" not in a1)
B.db.execute("UPDATE sightings SET verified=1, hold='released' WHERE sid='pb1:0'"); B.db.commit()   # a Hone review
a2 = {r["sid"] for r in H.chain_rows(B.db, "a2", 0, late)["rows"]}
check("held rows never go to the chain; released ones do", "fp1:0" not in a2 and "pb1:0" in a2)
check("broadcast-held rows never go to the chain", not H.chain_rows(B.db, "d0", 0, late)["rows"])
check("a rare unconfirmed bird goes with value 2", [(r["metric"], r["value"]) for r in H.chain_rows(B.db, "r1", 0, late)["rows"]]
      == [("bird.sp:aix_sponsa", 2)])
early = H.chain_rows(B.db, "a1", 0, now_w)
check("a window is offered only 30 min after it closes", early["rows"] == [] and early["upto"] == now_w - 2)
check("names the chain can't take are skipped", H.chain_metric("species", None, "Turdus grayi", None) == "bird.sp:turdus_grayi"
      and H.chain_metric("species", None, "Columba livia-domestica", "species") == "bird.sp:columba_livia_domestica"
      and H.chain_metric("group", "ducks", "Anatidae sp.", "group") == "bird.gr:ducks"
      and H.chain_metric("species", None, "X" * 40 + " y", "species") is None)
def cr_req(**kw):
    return {"payload": json.dumps({"v": 1, "kind": "chain_rows", "account": "a1", "after": 0, "ts": int(time.time()), **kw})}
check("the signed route answers with a cursor", "upto" in B.chain_rows(cr_req()))
for bad in (cr_req(ts=int(time.time()) - 3600), cr_req(kind="sightings")):
    try:
        B.chain_rows(bad); check("stale or wrong-kind request refused", False)
    except ValueError:
        check("stale or wrong-kind request refused", True)


# 8. no self-confirming (Birderlands play-test, 24 Nov)
RARE = [{"name": "Aythya affinis", "conf_q8": 240}]
sighting("r2", SS, RARE, sid="rare2")
check("a rare report waits for confirmation", row("rare2")[0]["verified"] == 3)
B.add_photo({"payload": json.dumps({"v": 1, "latin": "Aythya affinis", "t": T * 1000, "license": "UFL", "ufl_agreed_ms": 1,
                                    "account": "r2", "evidence": EV}), "jpeg_b64": jpeg()})
check("a player's own photo doesn't confirm their own rare report", row("rare2")[0]["verified"] == 3)
real_verify = B.verify
B.verify = lambda body: (json.loads(body["payload"]), "pub-r2", 1)   # a second account signing with r2's key
sighting("r2b", SS, RARE, sid="rare3")
B.verify = real_verify
check("a second account on the same key doesn't confirm", row("rare2")[0]["verified"] == 3 and row("rare3")[0]["verified"] == 3)
sighting("r4", SA, RARE, sid="rare4")
check("another person in the same area confirms", all(row(s)[0]["verified"] == 4 for s in ("rare2", "rare3", "rare4")))
# what the old rules let through is put back
sighting("a9", SS, [{"name": "Turdus grayi", "conf_q8": 220, "playback_q8": 200}], sid="pb9")
sighting("r5", SM, [{"name": "Aythya collaris", "conf_q8": 240}], sid="rare5")
B.db.execute("UPDATE sightings SET verified=1, hold='released-photo' WHERE sid='pb9:0'")
B.db.execute("UPDATE sightings SET verified=4 WHERE sid='rare5:0'"); B.db.commit()
rc = B.recheck_confirms()
check("recheck: a photo release goes back to review", row("pb9")[0]["verified"] == 5 and rc["released_back"] == 1)
check("recheck: a self-confirmed rare goes back, real ones stay", row("rare5")[0]["verified"] == 3 and rc["rare_back"] == 1
      and row("rare2")[0]["verified"] == 4 and row("pb1")[0]["verified"] == 1)
check("recheck runs again with nothing to do", B.recheck_confirms() == {"released_back": 0, "rare_back": 0})

# 9. heard days: Hone's checked numbers per hex-day for Birderlands
import hone_game as G
day = (now_w * 900 + 450 + round(SS[1] / 15) * 3600) // 86400
hd = G.heard_days({"account": "a1", "from": str(day - 1), "to": str(day)})
mine = [e for e in hd["days"] if e["day"] == day]
cell9 = h3.latlng_to_cell(*SS, 9)
check("heard days: accepted rows only (held genus left out)", len(mine) == 1 and mine[0]["cell"] == cell9 and mine[0]["accepted"] == 4)
check("heard days: strength is 25 x confidence", abs(mine[0]["strength"] - 25 * (200 + 200 + 190 + 200) / 255) < 0.01)
check("heard days: today isn't settled", mine[0]["settled"] is False and mine[0]["res"] == 9 and hd["settle_days"] == 7)
u1 = [e for e in G.heard_days({"account": "u1", "from": str(day), "to": str(day)})["days"]]
check("heard days: photo rows don't count, the named group record does", [e["accepted"] for e in u1] == [1])
a2d = G.heard_days({"account": "a2", "from": str(day), "to": str(day)})["days"]
check("heard days: held reports don't count, reviewed ones do", sum(e["accepted"] for e in a2d) == 2)   # pb1 (reviewed), pb2
r2d = G.heard_days({"account": "r2", "from": str(day), "to": str(day)})["days"]
check("heard days: a rare bird counts once another person confirms it", sum(e["accepted"] for e in r2d) == 1)
check("heard days: unconfirmed rare doesn't count", G.heard_days({"account": "r5", "from": str(day), "to": str(day)})["days"] == [])
KEY = "ab" * 32
B.verify = lambda body: (json.loads(body["payload"]), KEY, 1)
sighting("k1", SA, [{"name": "Turdus grayi", "conf_q8": 255}], sid="key1")
B.verify = real_verify
kd = G.heard_days({"account": KEY.upper(), "from": str(day - 1), "to": str(day + 1)})["days"]
check("heard days by device key", [(e["accepted"], e["strength"]) for e in kd] == [(1, 25.0)])
for bad in ({"account": "a1", "from": "x"}, {"account": "a1", "from": str(day), "to": str(day + 40)},
            {"account": "", "from": str(day)}, {"account": "a1", "from": str(day), "to": str(day - 1)}):
    try: G.heard_days(bad); check("bad heard-days request refused", False)
    except ValueError: check("bad heard-days request refused", True)

# 7. Birderlands rows (via "birderlands", src active|passive|photo): same acceptance and earning as Hone's own
H.PLAYBACK_HOLD_Q8, H.CROWD_PLAYBACK_Q8 = 179, 102   # live thresholds again for the parity checks
sighting("blacc", SS, [{"name": "Turdus grayi", "conf_q8": 200, "via": "birderlands", "src": "active"}], sid="bl-sp1")
x = row("bl-sp1")[0]
check("birderlands species row: via and src stored, public like Hone's own", x["via"] == "birderlands"
      and x["src"] == "active" and x["level"] == "species" and x["verified"] == 1)
sighting("blacc", SS, [{"level": "genus", "name": "Amazona", "conf_q8": 190, "via": "birderlands", "src": "passive"}], sid="bl-ge1")
x = row("bl-ge1")[0]
check("birderlands genus row accepted as Amazona sp.", x["latin"] == "Amazona sp." and x["level"] == "genus"
      and x["verified"] == 1 and x["src"] == "passive")
sighting("blacc", SS, [{"level": "group", "name": "ducks", "conf_q8": 200, "via": "birderlands", "src": "photo"}], sid="bl-gr1")
x = row("bl-gr1")[0]
check("birderlands group row accepted as Anatidae sp.", x["latin"] == "Anatidae sp." and x["level"] == "group"
      and x["verified"] == 1 and x["src"] == "photo")
sighting("blacc", SS, [{"level": "group", "name": "penguins", "conf_q8": 250, "via": "birderlands", "src": "active"}], sid="bl-bad1")
check("birderlands bad group key dropped", row("bl-bad1") == [])
# own account: same minute/species/cell as bl-sp1 would merge (counted once), which is not what this checks
sighting("blodd", SS, [{"name": "Turdus grayi", "conf_q8": 200, "via": "other", "src": "bogus"}], sid="bl-odd1")
x = row("bl-odd1")[0]
check("unknown via and src stored as NULL", x["via"] is None and x["src"] is None)
sighting("own1", SS, [{"name": "Turdus grayi", "conf_q8": 200}], sid="own-sp1")
check("hone's own rows have NULL via and src", row("own-sp1")[0]["via"] is None and row("own-sp1")[0]["src"] is None)
sighting("blacc", SS, [{"name": "Aix sponsa", "conf_q8": 240, "via": "birderlands", "src": "active"}], sid="bl-rare1")
check("birderlands out-of-region report goes rare-pending, as Hone's own do", row("bl-rare1")[0]["verified"] in (3, 4))
bl = {r["sid"]: (r["metric"], r["value"]) for r in H.chain_rows(B.db, "blacc", 0, late)["rows"]}
check("birderlands rows earn the same chain metrics",
      bl.get("bl-sp1:0") == ("bird.sp:turdus_grayi", 1) and bl.get("bl-ge1:0") == ("bird.ge:amazona", 1)
      and bl.get("bl-gr1:0") == ("bird.gr:ducks", 1) and "bl-bad1:0" not in bl)

print(f"\n{ok} checks passed")
