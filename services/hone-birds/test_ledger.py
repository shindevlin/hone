"""Regression tests for ledger facts and explicitly unknown decisions."""
import json
import sqlite3
import unittest
import h3
import hone_ledger as L

class LedgerTests(unittest.TestCase):
    def setUp(self):
        self.db = sqlite3.connect(":memory:")
        self.db.executescript("""
        CREATE TABLE sightings(sid TEXT PRIMARY KEY, window INTEGER, cell TEXT, res INTEGER, latin TEXT, conf_q8 INTEGER, account TEXT, pub TEXT, received INTEGER, verified INTEGER, source TEXT, tier TEXT, station TEXT, level TEXT, hold TEXT);
        CREATE TABLE coverage(cell TEXT, window INTEGER, account TEXT, device TEXT, verified INTEGER, metrics TEXT, received INTEGER);
        CREATE TABLE flipper_frames(batch_hash TEXT, sensor_id TEXT, owner TEXT, reading_count INTEGER, sensor_type TEXT, first_t_min INTEGER, chain_ok INTEGER, received INTEGER);
        CREATE TABLE flipper_heard(batch_hash TEXT, cell TEXT, gw_verified INTEGER);
        CREATE TABLE device_latest(account TEXT, device TEXT, payload TEXT);
        """)
        L.init(self.db)
        self.cell = h3.latlng_to_cell(13.7, -89.2, 9)
        self.now = 1800000000
        self.window = self.now // 900

    def sighting(self, sid, verified, hold=None, conf=200, received=None):
        self.db.execute("INSERT INTO sightings VALUES(?,?,?,?,?,?,?,?,?,?,?,?,?,?,?)",
            (sid, self.window, self.cell, 9, "Turdus grayi", conf, "owner", "a" * 64,
             received or self.now, verified, "phone", "C", None, "species", hold))

    def rows(self):
        return {x["record_id"]: x for x in L.verdicts(limit=500)}

    def test_status_and_weight_are_not_guessed(self):
        for state in (0, 1, 2, 3, 4, 5, 6, 99):
            self.sighting(str(state), state, "playback" if state == 5 else None)
        L.sync(now=self.now)
        rows = self.rows()
        for state in (0, 2, 3, 5): self.assertEqual(rows[str(state)]["status"], "held")
        for state in (1, 4): self.assertEqual(rows[str(state)]["status"], "accepted")
        for state in (6, 99): self.assertEqual(rows[str(state)]["status"], "unknown")
        self.assertEqual(rows["5"]["reason"], "playback")
        self.assertIsNone(rows["2"]["reason"])
        for row in rows.values():
            self.assertAlmostEqual(row["weight"], 25 * 200 / 255)
            self.assertIsNone(row["loc_conf"])
            self.assertIsNone(row["corroboration"])
            self.assertIsNone(row["device_mode"])
        self.assertEqual(L.first_of(self.cell, self.window, "birds_noise")["record_id"], "1")
        self.assertEqual(L.freshness(self.cell)[0]["state"], "fresh")

    def test_unknown_streams_and_explicit_mode(self):
        dev = "a" * 16
        self.db.execute("INSERT INTO device_latest VALUES(?,?,?)", ("owner", dev, json.dumps({"mode":"docked"})))
        self.sighting("bird", 1)
        self.db.execute("INSERT INTO coverage VALUES(?,?,?,?,?,?,?)", (self.cell, self.window, "owner", dev, 1, json.dumps({"signal.rsrp": -140}), self.now))
        self.db.execute("INSERT INTO flipper_frames VALUES(?,?,?,?,?,?,?,?)", ("batch", "flipper-"+dev+"-wifi", "owner", 9, "continuous", self.now//60, 1, self.now))
        self.db.execute("INSERT INTO flipper_heard VALUES(?,?,?)", ("batch", self.cell, 1))
        L.run_backfill(now=self.now)
        rows = self.rows()
        self.assertEqual(rows["bird"]["device_mode"], "docked")
        for row in rows.values():
            if row["source"] != "sightings":
                self.assertEqual(row["status"], "unknown")
                self.assertIsNone(row["reason"])
                self.assertIsNone(row["weight"])
                self.assertFalse(row["first_reporter"])
        L.run_backfill(now=self.now)
        self.assertEqual(len(self.rows()), 3)

    def test_old_sighting_release_is_reflected(self):
        self.sighting("old", 2, received=self.now-30*86400)
        L.sync(now=self.now)
        self.db.execute("UPDATE sightings SET verified=1 WHERE sid='old'")
        L.sync(now=self.now+1)
        self.assertEqual(self.rows()["old"]["status"], "accepted")
        self.assertTrue(self.rows()["old"]["first_reporter"])

if __name__ == "__main__":
    unittest.main()
