"""Unit tests with fake nodes: python -m unittest test_watchdog (stdlib only)."""
import json, os, tempfile, unittest
from unittest import mock

import watchdog as w

H = lambda c: c * 64  # fake 64-hex block hash


class Net:
    """Fake chain seen by the watcher: per-node head/applied/hash, plus faults."""

    def __init__(self, names=("a", "b", "c")):
        self.n = {k: {"head": 1000, "applied": 997, "hash": H("a"), "down": False, "host": True, "garbage": None}
                  for k in names}
        self.validators = ["josh", "nat", "shin", "josh@phone"]
        self.sealed = set(self.validators)
        self.quorum = 3
        self.calls = 0

    def tick(self, epochs=2, settle=True):
        for v in self.n.values():
            v["head"] += epochs
            if settle:
                v["applied"] += epochs

    def get(self, url):
        self.calls += 1
        node = url.split("//")[1].split(".")[0]
        v = self.n[node]
        if v["down"]:
            raise OSError("timed out")
        if v["garbage"] is not None:
            return v["garbage"]
        path = url.split(".test", 1)[1]
        if path == "/api/node/info":
            return {"epoch": v["head"], "account": node}
        if path == "/api/chain/healer":
            return {"applying": {"applied_upto": v["applied"], "tip": v["head"]}}
        if path.startswith("/api/block/"):
            return {"hash": "f" * 64, "payload": {"seal_hash": v["hash"]}}
        if path.startswith("/api/chain/validators/"):
            return {"validators": self.validators, "quorum_threshold": self.quorum}
        if path.startswith("/api/epoch/"):
            return {"sealed_by": sorted(self.sealed)}
        raise AssertionError(path)

    def probe(self, host, port, timeout):
        return self.n[host]["host"]


def cfg(names=("a", "b", "c"), local=None):
    c = dict(w.DEFAULTS)
    c["name"] = "tester"
    c["nodes"] = [{"name": k, "api": f"http://{k}.test", "ssh_host": k, "local": k == local} for k in names]
    return c


class Base(unittest.TestCase):
    def setUp(self):
        self.net, self.cfg, self.state, self.t = Net(), cfg(), {}, 1_000_000.0

    def poll(self, dt=60, tick=True, settle=True, quiet=True):
        self.t += dt
        if tick:
            self.net.tick(int(dt // 30), settle)
        obs, extra = w.observe(self.cfg, self.net.get, self.net.probe)
        res = w.judge(self.cfg, obs, extra, self.state, self.t)
        msgs = w.step(self.cfg, self.state, res, self.t)
        for k, *_ in msgs:
            w.mark_sent(self.state, k, self.t)
        self.res = res
        return [(k, kind) for k, kind, _, _ in msgs]


class Healthy(Base):
    def test_quiet_when_healthy(self):
        for _ in range(10):
            self.assertEqual(self.poll(), [])
        self.assertEqual(self.state["keys"], {})


class HeadStuck(Base):
    def test_alerts_then_recovers(self):
        self.poll()
        got = [self.poll(tick=False) for _ in range(5)]
        flat = [m for g in got for m in g]
        self.assertIn(("head", "ALERT"), flat)
        self.assertEqual(flat.count(("head", "ALERT")), 1)  # no repeats
        self.assertEqual(self.poll(), [])                   # 1 good poll: still firing, silent
        self.assertIn(("head", "RECOVERED"), self.poll())

    def test_one_slow_poll_does_not_fire(self):
        # 30 s jitter: one poll where the head did not move, then it moves again
        self.poll()
        self.assertEqual(self.poll(dt=30, tick=False), [])
        for _ in range(5):
            self.assertEqual(self.poll(), [])

    def test_reminder(self):
        self.poll()
        for _ in range(6):
            self.poll(tick=False)
        self.assertIn(("head", "STILL BAD"), self.poll(dt=4 * 3600 + 1, tick=False))

    def test_liar_cannot_hide_stall(self):
        self.poll()
        msgs = []
        for _ in range(6):
            self.net.n["c"]["head"] += 2      # one node claims progress
            self.net.n["c"]["applied"] += 2
            msgs += self.poll(tick=False)
        self.assertIn(("head", "ALERT"), msgs)

    def test_clock_goes_back(self):
        self.poll()
        self.assertEqual(self.poll(dt=-3600, tick=False), [])
        self.assertEqual(self.poll(), [])


class Finality(Base):
    def test_empty_blocks_dec10(self):
        # head keeps moving, settled height stays: the 10 Dec failure
        msgs = []
        for _ in range(6):
            msgs += self.poll(settle=False)
        self.assertIn(("finality", "ALERT"), msgs)
        self.assertNotIn(("head", "ALERT"), msgs)
        self.assertIn("not settled", self.state["keys"]["finality"]["text"])

    def test_small_lag_ok(self):
        for _ in range(5):
            self.poll()
        self.assertNotIn(("finality", "ALERT"), self.poll(dt=90, settle=False))


class Nodes(Base):
    def test_rpc_down(self):
        self.net.n["b"]["down"] = True
        msgs = self.poll() + self.poll()
        self.assertIn(("node:b", "ALERT"), msgs)
        self.assertIn("RPC unreachable", self.state["keys"]["node:b"]["text"])
        self.assertNotIn(("head", "ALERT"), msgs)

    def test_machine_down(self):
        self.net.n["b"].update(down=True, host=False)
        self.poll(); self.poll()
        self.assertIn("machine unreachable", self.state["keys"]["node:b"]["text"])

    def test_garbage_reply(self):
        for g in ({"epoch": "x"}, {"epoch": -5}, {"epoch": True}, [], {"epoch": 10**15}, {}):
            self.setUp()
            self.net.n["c"]["garbage"] = g
            msgs = self.poll() + self.poll()
            self.assertIn(("node:c", "ALERT"), msgs, g)

    def test_node_lagging(self):
        msgs = []
        for _ in range(3):
            self.net.n["c"]["applied"] -= 100
            msgs += self.poll()
        self.assertIn(("node:c", "ALERT"), msgs)
        self.assertNotIn(("finality", "ALERT"), msgs)

    def test_flapping_node_alerts_once_and_stays(self):
        msgs = []
        for i in range(12):
            self.net.n["b"]["down"] = i % 2 == 0
            msgs += self.poll()
        self.assertEqual(msgs.count(("node:b", "ALERT")), 1)
        self.assertNotIn(("node:b", "RECOVERED"), msgs)


class Watcher(Base):
    def test_cannot_reach_anything(self):
        for v in self.net.n.values():
            v["down"] = True
        msgs = self.poll() + self.poll()
        self.assertEqual(msgs, [("watcher", "ALERT")])  # not three node alerts, not chain down

    def test_local_only_visible_blames_network(self):
        self.cfg = cfg(local="a")
        self.net.n["b"]["down"] = self.net.n["c"]["down"] = True
        msgs = self.poll() + self.poll()
        self.assertEqual(msgs, [("watcher", "ALERT")])

    def test_partial_reachability_one_remote_down(self):
        self.cfg = cfg(local="a")
        self.net.n["c"]["down"] = True
        msgs = self.poll() + self.poll()
        self.assertEqual(msgs, [("node:c", "ALERT")])


class Fork(Base):
    def test_fork(self):
        self.net.n["c"]["hash"] = H("b")
        msgs = self.poll() + self.poll()
        self.assertIn(("fork", "ALERT"), msgs)
        self.assertIn("c=bbbb", self.state["keys"]["fork"]["text"])


class Voters(Base):
    def test_voter_drops(self):
        self.net.sealed = {"josh", "nat", "josh@phone"}
        msgs = self.poll() + self.poll()
        self.assertIn(("voter:shin", "ALERT"), msgs)
        self.assertNotIn(("quorum", "ALERT"), msgs)
        self.assertEqual(self.state["keys"]["voter:shin"]["level"], "act")

    def test_phone_witness_is_info(self):
        self.net.sealed = {"josh", "nat", "shin"}
        self.poll(); self.poll()
        self.assertEqual(self.state["keys"]["voter:josh@phone"]["level"], "info")

    def test_below_quorum(self):
        self.net.sealed = {"josh", "nat"}
        msgs = self.poll() + self.poll()
        self.assertIn(("quorum", "ALERT"), msgs)

    def test_voter_removed_from_set_recovers(self):
        self.net.sealed = {"josh", "nat", "josh@phone"}
        self.poll(); self.poll()
        self.net.validators = ["josh", "nat", "josh@phone"]
        msgs = self.poll() + self.poll()
        self.assertIn(("voter:shin", "RECOVERED"), msgs)


class Snooze(Base):
    def test_snooze_defers_not_drops(self):
        self.state["snooze_until"] = self.t + 600
        self.net.n["b"]["down"] = True
        self.assertEqual(self.poll() + self.poll(), [])
        msgs = []
        for _ in range(10):
            msgs += self.poll()
        self.assertIn(("node:b", "ALERT"), msgs)


class Inert(Base):
    def test_node_text_is_sanitised(self):
        self.net.validators = ["evil\n<b>@everyone https://x.y/" + "a" * 300, "josh", "nat", "shin"]
        self.net.sealed = {"josh", "nat", "shin"}
        self.poll(); self.poll()
        texts = " ".join(s["text"] for s in self.state["keys"].values())
        self.assertNotIn("\n", texts)
        self.assertNotIn("<", texts)
        self.assertNotIn("/", texts.replace("min", ""))


class StateFile(unittest.TestCase):
    def test_corrupt_and_missing(self):
        d = tempfile.TemporaryDirectory()
        self.addCleanup(d.cleanup)
        p = os.path.join(d.name, "s.json")
        self.assertEqual(w.load_state(p), {})
        for junk in ("{not json", "[]", '{"keys": 5}', ""):
            with open(p, "w") as f:
                f.write(junk)
            self.assertEqual(w.load_state(p), {})
        w.save_state(p, {"keys": {}, "head": {"value": 1, "at": 2}})
        with open(p) as f:
            self.assertEqual(json.load(f)["head"]["value"], 1)


class Channels(Base):
    def test_unsent_alert_retried(self):
        self.net.n["b"]["down"] = True
        boom = mock.Mock(side_effect=OSError)
        with mock.patch.object(w, "channels", return_value=[("x", boom)]):
            for _ in range(2):
                self.t += 60
                w.run_once(self.cfg, self.state, self.t, False, self.net.get, self.net.probe)
        self.assertFalse(self.state["keys"]["node:b"]["notified"])
        ok = mock.Mock()
        with mock.patch.object(w, "channels", return_value=[("x", boom), ("y", ok)]):
            self.t += 60
            w.run_once(self.cfg, self.state, self.t, False, self.net.get, self.net.probe)
        self.assertTrue(self.state["keys"]["node:b"]["notified"])
        self.assertEqual(ok.call_count, 1)


if __name__ == "__main__":
    unittest.main()
