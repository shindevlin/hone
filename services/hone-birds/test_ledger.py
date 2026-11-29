"""Tests for the observation ledger (game-data phase 1). Scratch DB only.

Covers every reason code, first-reporter ties, device mode, corroboration, the usefulness weights and
the freshness states. Run: python3 test_ledger.py
"""
import json, math, os, sqlite3, sys, tempfile, time

import h3

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
import hone_ledger as L

ok = 0


def check(name, cond):
    global ok
    assert cond, name
    ok += 1
    print("ok", name)


T0 = 1_800_000_000
W = T0 // 900
A = h3.latlng_to_cell(13.70, -89.20, 9)
B = h3.latlng_to_cell(14.50, -90.50, 9)      # ~120 km from A
C7 = h3.latlng_to_cell(13.70, -89.20, 7)

tmp = tempfile.mkdtemp(prefix="ledger-test-")
db = sqlite3.connect(os.path.join(tmp, "birds.db"), check_same_thread=False)
db.executescript("""
CREATE TABLE sightings(sid TEXT PRIMARY KEY, window INTEGER, cell TEXT, res INTEGER, latin TEXT, conf_q8 INTEGER,
  frames INTEGER, model TEXT, account TEXT, pub TEXT, received INTEGER, verified INTEGER, show_name INTEGER,
  source TEXT, tier TEXT, station TEXT, level TEXT, earn_class TEXT, hold TEXT, taxon TEXT, t_first INTEGER,
  playback_q8 INTEGER, fp_match INTEGER, flock INTEGER);
CREATE TABLE coverage(cell TEXT, window INTEGER, account TEXT, device TEXT, verified INTEGER, metrics TEXT,
  received INTEGER, PRIMARY KEY(cell, window, device));
CREATE TABLE flipper_frames(batch_hash TEXT PRIMARY KEY, sensor_id TEXT, owner TEXT, reading_count INTEGER,
  sensor_type TEXT, signature TEXT, device_pubkey TEXT, chain_ok INTEGER, first_t_min INTEGER, received INTEGER);
CREATE TABLE flipper_heard(batch_hash TEXT, gw_account TEXT, gw_device TEXT, gw_verified INTEGER, t_min INTEGER,
  cell TEXT, rssi INTEGER, received INTEGER, PRIMARY KEY(batch_hash, gw_device));
CREATE TABLE device_latest(account TEXT, device TEXT, received INTEGER, ts INTEGER, keytype TEXT, pub TEXT,
  verified INTEGER, payload TEXT, PRIMARY KEY(account, device));
""")
L.init(db, same_owner=lambda a, b: str(a).split("@")[0] == str(b).split("@")[0])


def sighting(sid, acct="o1", pub="a" * 16, cell=A, window=W, conf=255, verified=1, source="phone",
             tier=None, station=None, hold=None, received=None, latin="Turdus grayi"):
    db.execute("INSERT OR REPLACE INTO sightings(sid, window, cell, res, latin, conf_q8, frames, account, pub,"
               " received, verified, source, tier, station, level, hold) VALUES(?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?)",
               (sid, window, cell, h3.get_resolution(cell), latin, conf, 3, acct, pub,
                received if received is not None else T0, verified, source, tier, station, "species", hold))


def coverage(cell, acct, dev, metrics, verified=1, window=W, received=None):
    db.execute("INSERT OR REPLACE INTO coverage VALUES(?,?,?,?,?,?,?)",
               (cell, window, acct, dev, verified, json.dumps(metrics), received if received is not None else T0))


def frame(batch, owner="o1", dev="b" * 16, kind="subghz", count=9, stype="continuous", t_min=None,
          chain_ok=1, heard=1, cell=C7, received=None):
    db.execute("INSERT OR REPLACE INTO flipper_frames VALUES(?,?,?,?,?,?,?,?,?,?)",
               (batch, "flipper-%s-%s" % (dev, kind), owner, count, stype, "", dev, chain_ok,
                t_min if t_min is not None else T0 // 60, received if received is not None else T0))
    db.execute("INSERT OR REPLACE INTO flipper_heard VALUES(?,?,?,?,?,?,?,?)",
               (batch, "gw", "c" * 16, heard, T0 // 60, cell, -60, T0))


def run(full=True, now=None):
    return L.sync(full=full, now=now or T0)


def v(rid):
    return next((x for x in L.verdicts(limit=5000) if x["record_id"] == rid), None)


# ── accepted record: weight, mode, first reporter ──────────────────────────────────────
sighting("s1:0", conf=255)
run()
r = v("s1:0")
check("accepted sighting recorded", r and r["status"] == "accepted" and r["reason"] is None)
check("bird weight is 25 x conf/255", r["weight"] == 25.0)
check("carried by default", r["device_mode"] == "carried")
check("first reporter flag on the only accepted record", r["first_reporter"] is True)
check("cell is res 9 and type is birds_noise", h3.get_resolution(r["cell"]) == 9 and r["obs_type"] == "birds_noise")
check("first_of agrees", L.first_of(r["cell"], W, "birds_noise")["record_id"] == "s1:0")

# ── reason codes, one fixture each ─────────────────────────────────────────────────────
sighting("oor:0", cell=C7, verified=2)
run()
check("out_of_range", v("oor:0")["status"] == "rejected" and v("oor:0")["reason"] == "out_of_range")

sighting("known:0", cell=C7, verified=2, hold="known-recording")
run()
check("known_recording", v("known:0")["status"] == "rejected" and v("known:0")["reason"] == "known_recording")

sighting("pb:0", cell=C7, verified=5, hold="playback")
run()
check("playback", v("pb:0")["status"] == "held" and v("pb:0")["reason"] == "playback")

sighting("bc:0", cell=C7, verified=5, hold="broadcast")
run()
check("broadcast", v("bc:0")["status"] == "held" and v("bc:0")["reason"] == "broadcast")

sighting("rv:0", cell=C7, verified=5, hold=None)
run()
check("review", v("rv:0")["status"] == "held" and v("rv:0")["reason"] == "review")

sighting("rare:0", cell=C7, verified=3)
run()
check("rare_unconfirmed", v("rare:0")["status"] == "held" and v("rare:0")["reason"] == "rare_unconfirmed")

sighting("unlinked:0", cell=C7, verified=0)
run()
check("device_unlinked", v("unlinked:0")["status"] == "held" and v("unlinked:0")["reason"] == "device_unlinked")

sighting("coarse:0", pub="d" * 16, cell=C7, tier="C")
run()
check("location_confidence_too_low", v("coarse:0")["status"] == "rejected"
      and v("coarse:0")["reason"] == "location_confidence_too_low")

# duplicate: the same owner, device, cell, window and reading under a second id
D = h3.latlng_to_cell(13.75, -89.25, 9)
sighting("dup-a:0", pub="e" * 16, cell=D)
sighting("dup-b:0", pub="e" * 16, cell=D)
run()
check("first copy accepted", v("dup-a:0")["status"] == "accepted")
check("duplicate", v("dup-b:0")["status"] == "rejected" and v("dup-b:0")["reason"] == "duplicate")

# not_novel: the same owner's other device in the same window
sighting("nov-a:0", acct="own@a", pub="f" * 16, cell=h3.latlng_to_cell(13.80, -89.30, 9))
sighting("nov-b:0", acct="own@b", pub="9" * 16, cell=h3.latlng_to_cell(13.80, -89.30, 9))
run()
check("other device of the same owner is not novel", v("nov-b:0")["status"] == "rejected"
      and v("nov-b:0")["reason"] == "not_novel")

# replay: identical content, sent again more than a day later
E = h3.latlng_to_cell(13.85, -89.35, 9)
sighting("rep-a:0", pub="1" * 16, cell=E, received=T0)
sighting("rep-b:0", pub="1" * 16, cell=E, received=T0 + 2 * 86400)
run()
check("replay", v("rep-b:0")["status"] == "rejected" and v("rep-b:0")["reason"] == "replay")

# teleport: the same device >50 km away 15 minutes later
sighting("tp-a:0", pub="2" * 16, cell=A, latin="Amazona albifrons")
sighting("tp-b:0", pub="2" * 16, cell=B, window=W + 1, latin="Amazona albifrons")
run()
check("teleport", v("tp-b:0")["status"] == "rejected" and v("tp-b:0")["reason"] == "teleport")

# late: accepted, but received 8 days after the window closed
F = h3.latlng_to_cell(13.90, -89.40, 9)
sighting("late:0", pub="3" * 16, cell=F, received=(W + 1) * 900 + 8 * 86400)
run()
check("late is accepted and flagged", v("late:0")["status"] == "accepted" and v("late:0")["reason"] == "late")
check("the stable list names every code the ledger can write",
      {v(x)["reason"] for x in ("oor:0", "known:0", "pb:0", "bc:0", "rv:0", "rare:0", "unlinked:0",
                                "coarse:0", "dup-b:0", "nov-b:0", "rep-b:0", "tp-b:0")} <= set(L.REASON_CODES))

# ── first reporter ties: earliest decided-at, then the lowest record id ─────────────────
G = h3.latlng_to_cell(13.60, -89.10, 9)
sighting("tie-b:0", acct="pa", pub="4" * 16, cell=G, received=T0)
sighting("tie-a:0", acct="pb", pub="5" * 16, cell=G, received=T0)
run()
check("tie goes to the lowest record id", v("tie-a:0")["first_reporter"] is True
      and v("tie-b:0")["first_reporter"] is False)
check("only one first reporter per cell, window and type",
      sum(1 for x in L.verdicts(limit=5000) if x["cell"] == G and x["window"] == W
          and x["obs_type"] == "birds_noise" and x["first_reporter"]) == 1)
sighting("tie-0:0", acct="pc", pub="6" * 16, cell=G, received=T0 - 60)
run()
check("an earlier decision takes the flag over", v("tie-0:0")["first_reporter"] is True
      and v("tie-a:0")["first_reporter"] is False)
check("obs_first follows the flag", L.first_of(G, W, "birds_noise")["record_id"] == "tie-0:0")

# ── device mode: carried, docked, fixed ────────────────────────────────────────────────
H = h3.latlng_to_cell(13.55, -89.05, 9)
sighting("station:0", pub="7" * 16, cell=H, source="station", station="0123456789abcdef")
db.execute("INSERT OR REPLACE INTO device_latest VALUES(?,?,?,?,?,?,?,?)",
           ("o1", "8" * 16, T0, T0, "seat", "8" * 16, 1, json.dumps({"mode": "docked"})))
I = h3.latlng_to_cell(13.65, -89.15, 9)
coverage(I, "o1", "8" * 16, {"wifi.ap_count": 27})
frame("f1", dev="b" * 16)
frame("f2", dev="b" * 16, heard=0)
frame("f3", dev="c" * 16, chain_ok=0)
run()
check("station record is fixed", v("station:0")["device_mode"] == "fixed" and v("station:0")["loc_conf"] == 1.0)
check("docked from the device's status", v("coverage:%s:%d:%s:wifi_env" % (I, W, "8" * 16))["device_mode"] == "docked")
check("Flipper heard by the phone is carried", v("frame:f1")["device_mode"] == "carried")
check("Flipper with no gateway is fixed and held", v("frame:f2")["device_mode"] == "fixed"
      and v("frame:f2")["status"] == "held" and v("frame:f2")["reason"] == "device_unlinked")
check("an unknown sensor is rejected", v("frame:f3")["status"] == "rejected"
      and v("frame:f3")["reason"] == "unverified_device")

# ── coverage rows fan out to the unified observation types, with the chain's weights ───
J = h3.latlng_to_cell(13.45, -89.55, 9)
coverage(J, "o1", "a1" * 8, {"wifi.ap_count": 27, "ble.crowd": 4, "pressure.hpa": 1013, "aircraft.n": 2,
                             "cell.rsrp": -95})
K = h3.latlng_to_cell(13.40, -89.60, 9)
coverage(K, "o9", "b1" * 8, {"cell.dead": 1})
run()
types = {x["obs_type"] for x in L.verdicts(cell=J, limit=100)}
check("one record per observation type", types == {"wifi_env", "ble_density", "pressure", "aircraft",
                                                  "cell_coverage"})
check("a live signal report earns the chain's 100",
      v("coverage:%s:%d:%s:cell_coverage" % (J, W, "a1" * 8))["weight"] == 100.0)
check("a dead spot earns 300", v("coverage:%s:%d:%s:cell_coverage" % (K, W, "b1" * 8))["weight"] == 300.0)
coverage(K, "o9", "b1" * 8, {"cell.rsrp": -95})     # the device re-posts the same cell and window
run()
r = v("coverage:%s:%d:%s:cell_coverage" % (K, W, "b1" * 8))
check("a re-posted coverage row updates in place, not a replay",
      r["status"] == "accepted" and r["reason"] is None and r["weight"] == 100.0)

# corroboration: a third distinct owner's device gives every reporter the 1.5x bonus
Lc = h3.latlng_to_cell(13.30, -89.70, 9)
for i, acct in enumerate(("r1", "r2", "r3")):
    coverage(Lc, acct, ("%02d" % i) * 8, {"pressure.hpa": 1010})
run()
corr = [v("coverage:%s:%d:%s:pressure" % (Lc, W, ("%02d" % i) * 8)) for i in range(3)]
check("corroboration counts the other owners' devices", all(x["corroboration"] == 2 for x in corr))
check("corroborated coverage earns 1.5x", all(x["weight"] == 150.0 for x in corr))
M = h3.latlng_to_cell(13.35, -89.75, 9)
coverage(M, "solo@a", "e1" * 8, {"pressure.hpa": 1001})
coverage(M, "solo@b", "e2" * 8, {"pressure.hpa": 1002})
run()
check("the same owner never corroborates itself",
      all(v("coverage:%s:%d:%s:pressure" % (M, W, d))["corroboration"] == 0 for d in ("e1" * 8, "e2" * 8)))


# ── freshness states and parameters ───────────────────────────────────────────────────
Nc = h3.latlng_to_cell(13.20, -89.80, 9)
coverage(Nc, "f1", "f1" * 8, {"crowd.count": 12}, received=T0)
held = h3.latlng_to_cell(13.10, -89.90, 9)
sighting("heldonly:0", pub="a2" * 8, cell=held, verified=2)
stale_cell = h3.latlng_to_cell(13.00, -89.95, 9)
coverage(stale_cell, "f2", "f2" * 8, {"cell.rsrp": -90}, received=T0 - 8 * 86400)
old_crowd = h3.latlng_to_cell(12.95, -89.97, 9)
coverage(old_crowd, "f3", "f3" * 8, {"crowd.count": 3}, received=T0 - 2 * 86400)
slow_pressure = h3.latlng_to_cell(12.90, -89.99, 9)
coverage(slow_pressure, "f4", "f4" * 8, {"pressure.hpa": 1000}, received=T0 - 600)
run()
L.refresh_fresh(now=T0)
fresh = {(f["cell"], f["obs_type"]): f for f in L.freshness()}
check("fresh: an accepted pressure row just now", fresh[(slow_pressure, "pressure")]["state"] == "fresh")
check("fresh but thin wants more devices", "no_recent_devices" in fresh[(slow_pressure, "pressure")]["wanted"])
check("stale: signal 8 days old", fresh[(stale_cell, "cell_coverage")]["state"] == "stale"
      and "stale_age" in fresh[(stale_cell, "cell_coverage")]["wanted"])
check("stale: crowd 2 days old (1 day by hour of week)", fresh[(old_crowd, "foot_traffic")]["state"] == "stale")
check("fresh: crowd just now", fresh[(Nc, "foot_traffic")]["state"] == "fresh")
check("never: only a held record exists", fresh[(held, "birds_noise")]["state"] == "never"
      and fresh[(held, "birds_noise")]["wanted"] == ["no_data"])
check("freshness windows are Hone parameters", L.params()["cell_coverage"]["seconds"] == 7 * 86400
      and L.params()["pressure"]["seconds"] == 3600 and L.params()["foot_traffic"]["by"] == "hour_of_week")
check("signal, wifi, crowd, noise and mesh map to types",
      L.set_freshness("crowd", 7200, by="hour_of_week")["foot_traffic"]["seconds"] == 7200
      and L.params()["ble_density"]["seconds"] == 7200)
L.set_freshness("pressure", 60)
L.refresh_fresh(now=T0)
after = {(f["cell"], f["obs_type"]): f for f in L.freshness()}
check("a tuned window changes the state", after[(slow_pressure, "pressure")]["state"] == "stale")
L.set_freshness("pressure", 3600)

# ── a verdict that changes inside the settle window is re-derived ─────────────────────
Q = h3.latlng_to_cell(12.85, -89.93, 9)
sighting("release:0", pub="a3" * 8, cell=Q, verified=5, hold="playback")
run()
check("held before release", v("release:0")["status"] == "held" and v("release:0")["reason"] == "playback")
db.execute("UPDATE sightings SET verified=1, hold=NULL WHERE sid='release:0'")
L.sync(now=T0 + 300)
check("a released row is re-derived without a full backfill",
      v("release:0")["status"] == "accepted" and v("release:0")["reason"] is None
      and v("release:0")["decided_at"] == T0 + 300)

# ── backfill is idempotent and covers what is stored ──────────────────────────────────
before = L.status()["records"]
run(full=True, now=T0 + 60)
run(full=True, now=T0 + 120)
check("full sync does not duplicate records", L.status()["records"] == before)
check("backfill marked and timestamps stored", L.status()["backfilled"] is not None and L.status()["last_sync"])
out = L.run_backfill(now=T0 + 180)
check("run_backfill rebuilds freshness", out["freshness_rows"] > 0)
check("every stored record has a reason or is accepted",
      all(x["reason"] in L.REASON_CODES or x["status"] == "accepted" for x in L.verdicts(limit=5000)))
check("sensor weight follows the chain's sensor_score", v("frame:f1")["weight"] == 30.0)
check("first reporters are unique per key",
      len({(x["cell"], x["window"], x["obs_type"]) for x in L.verdicts(limit=5000) if x["first_reporter"]})
      == L.status()["first_reporters"])

print("ALL %d LEDGER TESTS PASSED" % ok)
