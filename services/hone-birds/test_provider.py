"""Live snapshot, provider view, friends. Scratch data folder only.
Usage: HONE_BIRDS_DATA=<scratch> python3 test_provider.py"""
import json, os, sys, time

sys.path.insert(0, os.getcwd())
import h3

import hone_birds as B
import hone_provider as P

ok = 0
def check(name, cond):
    global ok
    assert cond, name
    ok += 1
    print("ok", name)

now = int(time.time()); w = now // 900
SS, SA, LL = (13.70, -89.20), (13.99, -89.56), (13.49, -89.32)
def cell(ll, r): return h3.latlng_to_cell(*ll, r)
def user(h, email, name):
    B.db.execute("INSERT INTO users(handle,email,pw,name,ref,verified,created) VALUES(?,?,?,?,?,1,?)", (h, email, "x", name, "none", now))
for h, e, n in (("u-000000000a", "ana@example.org", "Ana"), ("u-000000000b", "ben@example.org", "Ben"),
                ("u-000000000c", "cy@example.org", "Cy"), ("u-000000000d", "dee@example.org", "Dee")):
    user(h, e, n)
# Ana: birds + listening + insects near San Salvador; Ben, Cy: birds in the same res-7 area; Dee: coverage far away
c9 = cell(SS, 9); c7 = cell(SS, 7)
for i, acct in enumerate(["u-000000000a", "u-000000000b", "u-000000000c"]):
    B.db.execute("INSERT INTO sightings(sid,window,cell,res,latin,conf_q8,frames,model,account,pub,received,verified,show_name) "
                 "VALUES(?,?,?,?,?,?,?,?,?,?,?,?,?)", (f"s{i}", w, c9, 9, "Turdus grayi", 220, 3, "t", acct, "p", now, 1, 0))
B.db.execute("INSERT INTO sightings(sid,window,cell,res,latin,conf_q8,frames,model,account,pub,received,verified,show_name) "
             "VALUES(?,?,?,?,?,?,?,?,?,?,?,?,?)", ("held", w, c9, 9, "Turdus grayi", 220, 3, "t", "u-000000000a", "p", now, 2, 0))
B.db.execute("INSERT INTO occ_windows(wid,account,listener,window,cell7,frames,human,silenced,tz_min,source,received) "
             "VALUES(?,?,?,?,?,?,?,?,?,?,?)", ("w1", "u-000000000a", "l", w, c7, 720, 0, 0, 0, "phone", now))
B.db.execute("INSERT INTO insect_sessions VALUES(?,?,?,?,?,?,?,?,?,?,?,?,?,?)",
             ("i1", "u-000000000a", "p", 1, c7, now - 3600, now - 60, 60.0, 1, "strong", "t", now, 1, "2026-W47"))
check("live works before any coverage table exists", P.live(5, 24)["res"] == 5)
B.db.execute("CREATE TABLE IF NOT EXISTS coverage(cell TEXT, window INTEGER, account TEXT, device TEXT, verified INTEGER, metrics TEXT, received INTEGER, PRIMARY KEY(cell, window, device))")
B.db.execute("INSERT INTO coverage VALUES(?,?,?,?,?,?,?)", (cell(SA, 9), w, "u-000000000d", "dev", 1, "{}", now))
B.db.execute("INSERT INTO device_latest VALUES(?,?,?,?,?,?,?,?)", ("u-000000000a", "abcdef0123456789", now, now, "seat", "p", 1, "{}"))
B.db.commit()
P._node_get = lambda path: {"sensors": [{"sensor_id": "josh/gnss-base", "owner": "josh"}, {"sensor_id": "x", "owner": "u-000000000a"}]}

# live: public res 5, keyed res 7 with k-anonymity
L = P.live(5, 24)
check("public live at res 5", L["res"] == 5 and all(h3.get_resolution(c["cell"]) == 5 for c in L["cells"]))
k = {c["cell"]: c["kinds"] for c in L["cells"]}[h3.cell_to_parent(c7, 5)]
check("kinds counted, held rows left out", k["birds"] == 3 and k["listening"] == 1.0 and k["insects"] == 1.0)
check("no account names in live", "u-0000" not in json.dumps(L) and "Ana" not in json.dumps(L))
check("chain sensors counted", L["chain_sensors"] == 2)
for bad in ((7, 24, False), (5, 5, False), (9, 24, True)):
    try: P.live(*bad); check("bad live request refused", False)
    except ValueError: check("bad live request refused", True)
L7 = P.live(7, 24, keyed=True); cs = {c["cell"]: c for c in L7["cells"]}
check("res 7: 3 providers shown", cs[c7]["providers"] == 3)
check("res 7: lone provider hidden", cell(SA, 7) not in cs and L7["cells_hidden_for_privacy"] == 1)

# provider: my own data at res 9, devices, chain sensors I own
P._scope = lambda h: ([h], [], {"abcdef0123456789": "Pixel"})
me = P.provider("u-000000000a")
check("my totals", me["totals"]["24h"] == {"birds": 1, "listening": 1.0, "insects": 1.0})
check("my cells at res 9 and 7", {h3.get_resolution(c["cell"]) for c in me["cells"]} <= {7, 9} and any(c["cell"] == c9 for c in me["cells"]))
check("my devices", me["devices"][0]["label"] == "Pixel" and me["devices"][0]["online"] is True)
check("my chain sensors", [s["sensor_id"] for s in me["chain_sensors"]] == ["x"])

# friends: request by email, accept, view at res 7 without devices, circle, remove
r = P.friend_request("u-000000000a", {"email": "ben@example.org"})
check("request never reveals if an account exists", "If that email" in P.friend_request("u-000000000a", {"email": "nobody@example.org"})["note"])
check("Ben sees the request", P.friends("u-000000000b")["incoming"][0]["name"] == "Ana")
try: P.friend_view("u-000000000a", "u-000000000b"); check("no view before accept", False)
except LookupError: check("no view before accept", True)
P.friend_answer("u-000000000b", {"handle": "u-000000000a", "accept": True})
check("friends both ways", P.friends("u-000000000a")["friends"][0]["name"] == "Ben" and P.friends("u-000000000b")["friends"][0]["name"] == "Ana")
fv = P.friend_view("u-000000000a", "u-000000000b")
check("friend view by default: res 7 areas, no devices, no account list",
      {h3.get_resolution(c["cell"]) for c in fv["cells"]} == {7} and fv["devices"] == [] and "accounts" not in fv and fv["totals"]["24h"]["birds"] == 1)
P.friend_request("u-000000000c", {"email": "ana@example.org"}); P.friend_request("u-000000000a", {"email": "cy@example.org"})
check("mutual requests accept each other", "Cy" in [f["name"] for f in P.friends("u-000000000a")["friends"]])
ci = {c["cell"]: c for c in P.circle("u-000000000a")["cells"]}
check("circle shows me and friends", ci[c7]["me"] is True and ci[c7]["friends"] == 2)

# sharing: Ana decides, per friend and per device, what Cy sees
A, C = "u-000000000a", "u-000000000c"
sh = P.shares(A)
check("shares list my devices", {d["device"] for d in sh["devices"]} >= {"p", "l", "abcdef0123456789"})
check("shares start at the default", [(f["name"], f["all"], f["devices"]) for f in sh["friends"] if f["handle"] == C] == [("Cy", "area", {})])
P.share_set(A, {"friend": C, "device": "*", "level": "off"})
v = P.friend_view(C, A)
check("all off: Cy sees nothing of Ana", v["totals"]["30d"] == {} and v["cells"] == [] and v["devices"] == [])
check("all off: circle drops Ana", not any(c["friends"] for c in P.circle(C)["cells"]))
P.share_set(A, {"friend": C, "device": "p", "level": "spots"})
v = P.friend_view(C, A)
check("one device back on, at spots", set(v["totals"]["30d"]) == {"birds", "insects"} and any(c["cell"] == c9 for c in v["cells"]))
P.share_set(A, {"friend": C, "device": "abcdef0123456789", "level": "live"})
v = P.friend_view(C, A)
check("live device shows name and online", [(d["label"], d["online"]) for d in v["devices"]] == [("Pixel", True)])
check("Ben unaffected by Ana's choices for Cy", P.friend_view("u-000000000b", A)["totals"]["30d"].get("listening") == 1.0)
P.share_set(A, {"friend": C, "device": "p", "level": None}); P.share_set(A, {"friend": C, "device": "*", "level": "area"})
check("back to default clears the rows", [f for f in P.shares(A)["friends"] if f["handle"] == C][0] == {"handle": C, "name": "Cy", "all": "area", "devices": {"abcdef0123456789": "live"}})
for bad, exc in (({"friend": "u-000000000d", "device": "*", "level": "off"}, LookupError),
                 ({"friend": C, "device": "*", "level": "everything"}, ValueError),
                 ({"friend": C, "device": "bad device!", "level": "off"}, ValueError)):
    try: P.share_set(A, bad); check("bad share refused", False)
    except exc: check("bad share refused", True)
try: P.friend_view("u-000000000a", "u-000000000d"); check("strangers hidden", False)
except LookupError: check("strangers hidden", True)
P.friend_remove("u-000000000b", {"handle": "u-000000000a"})
check("remove ends it both ways", "Ben" not in [f["name"] for f in P.friends("u-000000000a")["friends"]])
P.friend_remove(C, {"handle": A})
check("remove clears shares", B.db.execute("SELECT COUNT(*) FROM friend_shares WHERE owner=? AND friend=?", (A, C)).fetchone()[0] == 0)
print(f"ALL {ok} PROVIDER TESTS PASSED")
