"""Cross-collector dedupe (hone-hub-1123): (account, minute, latin, cell) counts once, every via kept.
Usage: HONE_BIRDS_DATA=<scratch> python3 test_hub_dedupe.py   (run from services/hone-birds/)"""
import json
import os
import sys
import time

sys.path.insert(0, os.getcwd())
import h3

import hone_birds as B

ok = 0


def check(name, cond):
    global ok
    assert cond, name
    ok += 1
    print("ok", name)


B.verify = lambda body: (json.loads(body["payload"]), "pub-" + json.loads(body["payload"])["account"], 1)

SS = (13.70, -89.20)
cell = h3.latlng_to_cell(*SS, 9)
now_w = int(time.time()) // 900


def sighting(account, species, sid, window=now_w):
    body = {"payload": json.dumps({"v": 1, "sid": sid, "window": window, "cell": cell,
                                   "species": species, "model": "test", "account": account})}
    return B.add_sighting(body)


# Seed the range so the species is local (not held as unlikely-here).
c3 = h3.latlng_to_cell(*SS, 3)
B.db.execute("INSERT OR REPLACE INTO ranges VALUES(?,?,?)", (c3, json.dumps(["Turdus grayi"]), int(time.time())))
B.db.commit()

# 1. Hone's own row first, then Birderlands the same minute+cell: counted once, both vias kept.
r1 = sighting("a1", [{"name": "Turdus grayi", "conf_q8": 200}], sid="h1")                 # via -> hone
r2 = sighting("a1", [{"name": "Turdus grayi", "conf_q8": 200, "via": "birderlands"}], sid="b1")
n = B.db.execute("SELECT COUNT(*) FROM sightings WHERE account='a1' AND latin='Turdus grayi' AND cell=?", (cell,)).fetchone()[0]
check("same account/minute/name/cell counted once", n == 1)
check("first response stores one row", r1["stored"] == 1)
check("second response is a dedupe merge", r2["stored"] == 0 and r2["deduped"] == 1)
def all_vias(sid):
    """Every collector on a row: the sightings.via column (NULL = Hone) plus the extra sighting_vias."""
    col = B.db.execute("SELECT COALESCE(via,'hone') FROM sightings WHERE sid=?", (sid,)).fetchone()[0]
    extra = [r[0] for r in B.db.execute("SELECT via FROM sighting_vias WHERE sid=?", (sid,)).fetchall()]
    return sorted([col] + extra)


# Hone's own row is the owner (column NULL); the Birderlands row adds only its extra via.
check("every via kept", all_vias("h1:0") == ["birderlands", "hone"])
check("extra via stored in sighting_vias only", [r[0] for r in B.db.execute(
    "SELECT via FROM sighting_vias WHERE sid='h1:0'").fetchall()] == ["birderlands"])
check("first via on the row is Hone's own (NULL)",
      B.db.execute("SELECT via FROM sightings WHERE sid='h1:0'").fetchone()[0] is None)

# 2. Fieldwork Scout then Birderlands also merge onto one row.
sighting("a2", [{"name": "Turdus grayi", "conf_q8": 200, "via": "fieldwork_scout"}], sid="f1")
sighting("a2", [{"name": "Turdus grayi", "conf_q8": 200, "via": "birderlands"}], sid="b2")
n = B.db.execute("SELECT COUNT(*) FROM sightings WHERE account='a2' AND latin='Turdus grayi' AND cell=?", (cell,)).fetchone()[0]
check("two partners merge to one row", n == 1)
sid_a2 = B.db.execute("SELECT sid FROM sightings WHERE account='a2' AND latin='Turdus grayi'").fetchone()[0]
check("both partner vias kept on one row", all_vias(sid_a2) == ["birderlands", "fieldwork_scout"])

# 3. A different minute counts again (the dedupe key is per minute).
sighting("a3", [{"name": "Turdus grayi", "conf_q8": 200}], sid="m1", window=now_w)
sighting("a3", [{"name": "Turdus grayi", "conf_q8": 200}], sid="m2", window=now_w + 1)
n = B.db.execute("SELECT COUNT(*) FROM sightings WHERE account='a3' AND latin='Turdus grayi'").fetchone()[0]
check("different minute counts again", n == 2)

# 4. A different account counts again (credit is per account).
sighting("a4", [{"name": "Turdus grayi", "conf_q8": 200}], sid="x1")
sighting("a5", [{"name": "Turdus grayi", "conf_q8": 200}], sid="x2")
n = B.db.execute("SELECT COUNT(*) FROM sightings WHERE latin='Turdus grayi' AND account IN ('a4','a5')").fetchone()[0]
check("different accounts each count", n == 2)

# 5. A row stored before the via column existed (via NULL, i.e. Hone's own app) still owns the
#    sighting: a partner row the same minute+cell merges onto it instead of counting twice.
B.db.execute("INSERT OR REPLACE INTO sightings(sid,window,cell,res,latin,conf_q8,frames,model,account,pub,"
             "received,verified,show_name,source) VALUES(?,?,?,?,?,?,?,?,?,?,?,?,?,?)",
             ("legacy:0", now_w, cell, 9, "Turdus grayi", 200, 1, "", "a6", "pub-a6", int(time.time()), 1, 0, "phone"))
B.db.commit()
r6 = sighting("a6", [{"name": "Turdus grayi", "conf_q8": 200, "via": "birderlands"}], sid="b6")
n = B.db.execute("SELECT COUNT(*) FROM sightings WHERE account='a6' AND latin='Turdus grayi' AND cell=?",
                 (cell,)).fetchone()[0]
check("partner row merges onto a pre-via Hone row", n == 1 and r6["deduped"] == 1)
vias = [r[0] for r in B.db.execute("SELECT via FROM sighting_vias WHERE sid='legacy:0'").fetchall()]
check("merge onto a pre-via row keeps the partner via", vias == ["birderlands"])

print(f"all ok ({ok} checks)")
