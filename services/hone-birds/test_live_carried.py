"""Acceptance simulation for carried devices (Josh, 6 Dec 2026): Josh and Shin are out with their Flipper and radio,
both have devices at home. /live must show one area per place a relayer heard them: 2 to 4 cells.
Each relayer (a phone away, a home node) reports the device-signed commit it heard with its own cell (res <= 7)
and the taken time; /live shows res 5 areas only.
Usage: HONE_BIRDS_DATA=<scratch> python3 test_live_carried.py"""
import os, sys, time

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

now = int(time.time()); t_min = now // 60
def c7(lat, lon): return h3.latlng_to_cell(lat, lon, 7)
JOSH_OUT, SHIN_OUT = c7(13.69, -89.19), c7(14.07, -87.19)     # San Salvador, Tegucigalpa
JOSH_HOME, SHIN_HOME = c7(13.48, -88.18), c7(15.50, -88.03)   # San Miguel, San Pedro Sula

def heard(batch, gw, dev, cell, t=t_min):
    B.db.execute("INSERT OR IGNORE INTO flipper_heard VALUES(?,?,?,?,?,?,?,?)", (batch, gw, dev, 1, t, cell, -60, now))

# Josh's Flipper heard by Josh's phone while out; Shin's by Shin's phone; each home device by that home's node.
heard("b-josh-carried", "josh", "pixel", JOSH_OUT)
heard("b-shin-carried", "shin", "shin-phone", SHIN_OUT)
heard("b-josh-home", "josh", "grouchly-relay", JOSH_HOME)
heard("b-shin-home", "shin", "shin-home-node", SHIN_HOME)
B.db.commit()

live = P.live(5, 1)
cells = {c["cell"] for c in live["cells"]}
check("four places, four areas on /live", cells == {h3.cell_to_parent(c, 5) for c in (JOSH_OUT, SHIN_OUT, JOSH_HOME, SHIN_HOME)})
check("/live never finer than res 5", all(h3.get_resolution(c) == 5 for c in cells))
check("every area counts its Flipper reports", all(c["kinds"].get("flipper") == 1 for c in live["cells"]))

# Josh comes home: his carried Flipper is now heard at home too, so it adds no new area (3 places).
heard("b-josh-carried-2", "josh", "pixel", JOSH_HOME)
B.db.commit()
check("Josh at home: still four areas over the hour, his home area counts 2",
      {c["cell"]: c["kinds"]["flipper"] for c in P.live(5, 1)["cells"]}[h3.cell_to_parent(JOSH_HOME, 5)] == 2)

# A reading taken 2 h ago and posted now is dated when it was taken: outside the 1 h window.
heard("b-late", "shin", "shin-phone", c7(14.6, -90.5), t=t_min - 120)
B.db.commit()
check("late reading counted at its taken time", h3.cell_to_parent(c7(14.6, -90.5), 5) not in {c["cell"] for c in P.live(5, 1)["cells"]})

# Node heard records (GET /api/sensor/heard/recent): home bridges, phones without the Flipper post, second relayers.
LORA_WITNESS = c7(13.9, -88.9)
node = [
    # nebra heard Josh's home mesh board (bridge key stamp) at home.
    {"sensor_id": "josh/mesh-a35ac7e4-heard", "batch_hash": "m1", "gw": "josh", "cell": JOSH_HOME, "observed_at": now * 1000,
     "device": {"id": "nebra"}},
    # Shin's phone, driving past, heard the same signed batch: a duplicate entry, kept as a witness at its own place.
    {"sensor_id": "josh/mesh-a35ac7e4-heard", "batch_hash": "m1", "gw": "shin", "cell": LORA_WITNESS, "observed_at": now * 1000,
     "device": {"id": "shin-phone"}},
    # A phone with no account relayed Josh's Flipper.
    {"sensor_id": "flipper-0a1b-env", "batch_hash": "f9", "gw": "anon-0123456789abcdef", "cell": JOSH_OUT, "observed_at": now * 1000},
    # The same relay a phone already posted to /api/flipper/frames: counted once.
    {"sensor_id": "flipper-0a1b-env", "batch_hash": "b-josh-carried", "gw": "josh", "cell": JOSH_OUT, "observed_at": now * 1000},
    # Stale and no-fix records are not shown.
    {"sensor_id": "josh/mesh-a35ac7e4-heard", "batch_hash": "m0", "gw": "josh", "cell": JOSH_HOME, "observed_at": (now - 7200) * 1000},
    {"sensor_id": "josh/mesh-a35ac7e4-heard", "batch_hash": "m2", "gw": "josh", "no_fix": True, "observed_at": now * 1000},
]
P._node_get = lambda path: {"heard": node} if path.startswith("/api/sensor/heard/recent") else {"sensors": []}
by = {c["cell"]: c["kinds"] for c in P.live(5, 1)["cells"]}
p5 = lambda c: h3.cell_to_parent(c, 5)
check("home mesh board heard by nebra shows as mesh at home", by[p5(JOSH_HOME)].get("mesh") == 1)
check("second relayer of the same batch adds its own place", by.get(p5(LORA_WITNESS), {}).get("mesh") == 1)
check("anon phone relay counted; the posted duplicate is not", by[p5(JOSH_OUT)]["flipper"] == 2)
check("mesh is its own category in the totals", P.live(5, 1)["totals"].get("mesh") == 2)
P._node_get = lambda path: (_ for _ in ()).throw(OSError("node down"))
check("node down: /live still serves the posted reports", by[p5(SHIN_OUT)] == {c["cell"]: c["kinds"] for c in P.live(5, 1)["cells"]}[p5(SHIN_OUT)])
print(ok, "checks passed")
