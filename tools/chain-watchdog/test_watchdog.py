"""Unit tests with fake nodes: python -m unittest test_watchdog (stdlib only)."""
import http.server, json, os, socketserver, tempfile, threading, time, unittest
from unittest import mock

import watchdog as w

H = lambda c: c * 64  # fake 64-hex seal hash


class Net:
    """Fake chain seen by the watcher: per-node newest block, settled height, seal, plus faults."""

    def __init__(self, names=("a", "b", "c")):
        self.n = {k: {"head": 1000, "applied": 997, "seal": H("a"), "down": False, "host": True,
                      "garbage": None, "healer": True} for k in names}
        self.validators = ["josh", "nat", "shin", "josh@phone"]
        self.sealed = set(self.validators)
        self.quorum = 3
        self.cert_missing = None  # list -> node has /api/setcert/signers
        self.cert_missing_by = {}  # per-node override (a liar)
        self.clock = 1000  # what /api/node/info reports: the wall clock, never the chain

    def tick(self, epochs=2, settle=True):
        self.clock += epochs
        for v in self.n.values():
            v["head"] += epochs
            if settle:
                v["applied"] += epochs

    def get(self, url):
        node = url.split("//")[1].split(".")[0]
        v = self.n[node]
        if v["down"]:
            raise OSError("timed out")
        if v["garbage"] is not None:
            return v["garbage"]
        path = url.split(".test", 1)[1]
        if path == "/api/latest":
            return {"epoch": v["head"]}
        if path == "/api/node/info":
            return {"epoch": self.clock, "account": {"a": "josh", "b": "nat", "c": "shin"}[node]}
        if path == "/api/chain/healer":
            if not v["healer"]:
                return {"error": "healer not running"}
            return {"applying": {"applied_upto": v["applied"], "tip": v["head"]}}
        if path.startswith("/api/block/"):
            if int(path.rsplit("/", 1)[1]) > v["head"]:
                raise OSError("404")
            return {"hash": "f" * 64, "payload": {"seal_hash": v["seal"]}}
        if path.startswith("/api/chain/validators/"):
            return {"validators": self.validators, "quorum_threshold": self.quorum}
        if path == "/api/setcert/signers":
            if self.cert_missing is None:
                raise OSError("404")  # older node without the endpoint
            miss = self.cert_missing_by.get(node, self.cert_missing)
            voted = [x for x in self.validators if x not in miss]
            rows = [{"height": v["applied"] - i, "cert": "f" * 64, "in_cert": voted[:3], "voted": voted}
                    for i in range(20, 0, -1)] + [{"height": v["applied"] + 1, "cert": None}]
            return {"last_final": v["applied"], "voters": self.validators + [m for m in miss if m not in self.validators],
                    "certs": rows}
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

    def poll(self, dt=60, tick=True, settle=True):
        self.t += dt
        if tick:
            self.net.tick(max(0, int(dt // 30)), settle)
        obs, extra = w.observe(self.cfg, self.net.get, self.net.probe)
        self.res = w.judge(self.cfg, obs, extra, self.state, self.t)
        msgs = w.step(self.cfg, self.state, self.res, self.t, {n["name"] for n in self.cfg["nodes"]})
        for k, kind, *_ in msgs:
            w.mark_sent(self.state, k, kind, self.t)
        return [(k, kind) for k, kind, _, _ in msgs]

    def polls(self, n, **kw):
        return [m for _ in range(n) for m in self.poll(**kw)]


class Healthy(Base):
    def test_quiet_when_healthy(self):
        self.assertEqual(self.polls(10), [])
        self.assertEqual(self.state["keys"], {})


class HeadStuck(Base):
    def test_alerts_then_recovers(self):
        self.poll()
        flat = self.polls(5, tick=False)
        self.assertEqual(flat.count(("head", "ALERT")), 1)
        self.assertEqual(self.polls(2), [])
        self.assertIn(("head", "RECOVERED"), self.poll())

    def test_wall_clock_epoch_does_not_hide_stall(self):
        self.poll()
        msgs = []
        for _ in range(5):
            self.net.clock += 2  # /api/node/info keeps moving while no block is stored
            msgs += self.poll(tick=False)
        self.assertIn(("head", "ALERT"), msgs)

    def test_one_slow_poll_does_not_fire(self):
        self.poll()
        self.assertEqual(self.poll(dt=30, tick=False), [])
        self.assertEqual(self.polls(5), [])

    def test_reminder(self):
        self.poll()
        self.polls(6, tick=False)
        self.assertIn(("head", "STILL BAD"), self.poll(dt=4 * 3600, tick=False))

    def test_liar_cannot_hide_stall(self):
        self.poll()
        msgs = []
        for _ in range(6):
            self.net.n["c"]["head"] += 2
            self.net.n["c"]["applied"] += 2
            msgs += self.poll(tick=False)
        self.assertIn(("head", "ALERT"), msgs)

    def test_two_nodes_apart_not_stuck(self):
        self.net.n["c"]["down"] = True
        self.net.n["b"]["head"] -= 8
        self.net.n["b"]["applied"] -= 8
        msgs = self.polls(8)
        self.assertNotIn(("head", "ALERT"), msgs)
        self.assertNotIn(("finality", "ALERT"), msgs)

    def test_clock_goes_back(self):
        self.poll()
        self.assertEqual(self.poll(dt=-3600, tick=False), [])
        self.assertEqual(self.polls(3), [])


class Finality(Base):
    def test_empty_blocks_dec10(self):
        msgs = self.polls(6, settle=False)
        self.assertIn(("finality", "ALERT"), msgs)
        self.assertNotIn(("head", "ALERT"), msgs)
        self.assertIn("not settled", self.state["keys"]["finality"]["text"])

    def test_small_lag_ok(self):
        self.polls(5)
        self.assertNotIn(("finality", "ALERT"), self.poll(dt=90, settle=False))

    def test_one_resyncing_node_is_a_node_problem(self):
        msgs = []
        for _ in range(6):
            self.net.n["c"]["applied"] -= 100
            msgs += self.poll()
        self.assertIn(("node:c", "ALERT"), msgs)
        self.assertNotIn(("finality", "ALERT"), msgs)
        self.assertNotIn(("voters", "ALERT"), msgs)


class Nodes(Base):
    def test_rpc_down(self):
        self.net.n["b"]["down"] = True
        msgs = self.polls(4)
        self.assertIn(("node:b", "ALERT"), msgs)
        self.assertIn("RPC unreachable", self.state["keys"]["node:b"]["text"])
        self.assertNotIn(("head", "ALERT"), msgs)
        self.assertNotIn(("voters", "ALERT"), msgs)  # its validator is not paged twice

    def test_short_restart_is_quiet(self):
        self.net.n["b"]["down"] = True
        msgs = self.polls(3)
        self.net.n["b"]["down"] = False
        msgs += self.polls(5)
        self.assertEqual(msgs, [])

    def test_machine_down(self):
        self.net.n["b"].update(down=True, host=False)
        self.polls(4)
        self.assertIn("machine unreachable", self.state["keys"]["node:b"]["text"])

    def test_healer_down(self):
        self.net.n["b"]["healer"] = False
        self.polls(4)
        self.assertIn("healer down", self.state["keys"]["node:b"]["text"])

    def test_garbage_reply(self):
        for g in ({"epoch": "x"}, {"epoch": -5}, {"epoch": True}, [], {"epoch": 10**15}, {}):
            self.setUp()
            self.net.n["c"]["garbage"] = g
            self.assertIn(("node:c", "ALERT"), self.polls(4), g)

    def test_node_far_ahead_is_flagged(self):
        self.net.n["c"]["head"] += 10**6
        self.net.n["c"]["applied"] += 10**6
        msgs = self.polls(4)
        self.assertIn(("node:c", "ALERT"), msgs)
        self.assertIn("ahead of", self.state["keys"]["node:c"]["text"])

    def test_flapping_node_pages_at_most_once_an_hour(self):
        msgs = []
        for i in range(60):
            self.net.n["b"]["down"] = (i // 3) % 2 == 0  # down 3, up 3, ...
            msgs += self.poll()
        self.assertLessEqual(msgs.count(("node:b", "ALERT")), 1)
        self.assertLessEqual(msgs.count(("node:b", "RECOVERED")), 1)

    def test_removed_node_forgotten(self):
        self.net.n["c"]["down"] = True
        self.polls(4)
        self.cfg = cfg(("a", "b"))
        self.poll()
        self.assertNotIn("node:c", self.state["keys"])


class Confirm(Base):
    def test_quick_refire_is_not_silent_for_hours(self):
        self.poll()
        self.polls(5, tick=False)
        self.polls(4)                                  # ALERT, then RECOVERED
        msgs = self.polls(70, tick=False)              # a real stall right after
        self.assertIn(("head", "ALERT"), msgs)

    def test_healer_down_everywhere_is_urgent_finality(self):
        for v in self.net.n.values():
            v["healer"] = False
        msgs = self.polls(2)
        self.assertIn(("finality", "ALERT"), msgs)
        self.assertNotIn(("watcher", "ALERT"), msgs)

    def test_two_nodes_blame_the_stuck_one(self):
        self.net.n["c"]["down"] = True
        msgs = []
        for _ in range(12):  # b stops while a goes on
            self.net.tick()
            self.net.n["b"]["head"] -= 2
            self.net.n["b"]["applied"] -= 2
            msgs += self.poll(tick=False)
        self.assertIn(("node:b", "ALERT"), msgs)
        self.assertNotIn(("node:a", "ALERT"), msgs)

    def test_unchecked_firing_key_is_dropped_with_a_note(self):
        self.net.n["c"]["seal"] = H("b")
        self.polls(2)
        self.net.n["b"]["down"] = self.net.n["c"]["down"] = True  # fork can no longer be judged
        msgs = self.polls(35)
        self.assertIn(("fork", "UNCHECKED"), msgs)
        self.assertNotIn("fork", self.state["keys"])


class Final(Base):
    def test_recovered_label_not_guessed_from_text(self):
        self.net = Net(("a", "b", "unknown1"))
        self.cfg = cfg(("a", "b", "unknown1"))
        self.net.n["unknown1"]["down"] = True
        self.polls(4)
        self.net.n["unknown1"]["down"] = False
        self.state["keys"]["node:unknown1"]["recovered"] = "node:unknown1 recovered after 4 min."
        self.assertIn(("node:unknown1", "RECOVERED"), self.poll())

    def test_healer_down_node_not_also_in_voters(self):
        self.net.n["c"]["healer"] = False
        self.net.sealed = {"josh", "nat", "josh@phone"}
        msgs = self.polls(5)
        self.assertIn(("node:c", "ALERT"), msgs)
        self.assertNotIn(("voters", "ALERT"), msgs)


class CertSigners(Base):
    def test_names_finality_voter_that_stopped(self):
        self.net.cert_missing = ["shin", "josh@phone"]
        msgs = self.polls(6, settle=False)
        self.assertIn(("certvoters", "ALERT"), msgs)
        k = self.state["keys"]
        self.assertIn("shin", k["certvoters"]["text"])
        self.assertNotIn("josh#phone", k["certvoters"]["text"])  # witnesses are not paged
        self.assertIn("not signing: shin", k["finality"]["text"])

    def test_all_signing_is_quiet(self):
        self.net.cert_missing = []
        self.assertEqual(self.polls(6), [])

    def test_old_nodes_without_endpoint_fall_back(self):
        msgs = self.polls(6, settle=False)
        self.assertIn(("finality", "ALERT"), msgs)
        self.assertNotIn("certvoters", self.state["keys"])

    def test_garbage_signers_reply_ignored(self):
        self.net.cert_missing = [5, None, "evil_x.y/z"]
        self.polls(4)
        self.assertIn("certvoters", self.state["keys"])
        self.assertIn("evil-x-y-z", self.state["keys"]["certvoters"]["text"])


class CertSignersLiar(Base):
    def test_one_lying_node_cannot_blame_a_voter(self):
        self.net.cert_missing = []
        self.net.cert_missing_by = {"c": ["josh"]}
        self.polls(6)
        self.assertNotIn("certvoters", self.state["keys"])

    def test_slow_voter_left_out_of_cert_not_blamed(self):
        self.net.cert_missing = []  # in_cert holds only 3 of 4, but all voted
        self.assertEqual(self.polls(6), [])


class Watcher(Base):
    def test_cannot_reach_anything(self):
        for v in self.net.n.values():
            v["down"] = True
        self.assertEqual(self.polls(4), [("watcher", "ALERT")])

    def test_local_only_visible_blames_network_but_still_judges(self):
        self.cfg = cfg(local="a")
        self.net.n["b"]["down"] = self.net.n["c"]["down"] = True
        msgs = self.polls(6, settle=False)
        self.assertIn(("watcher", "ALERT"), msgs)
        self.assertIn(("finality", "ALERT"), msgs)
        self.assertNotIn(("node:b", "ALERT"), msgs)

    def test_partial_reachability_one_remote_down(self):
        self.cfg = cfg(local="a")
        self.net.n["c"]["down"] = True
        self.assertEqual(self.polls(4), [("node:c", "ALERT")])


class Fork(Base):
    def test_fork(self):
        self.net.n["c"]["seal"] = H("b")
        self.assertIn(("fork", "ALERT"), self.polls(2))
        self.assertIn("c=bbbb", self.state["keys"]["fork"]["text"])

    def test_lagging_node_not_compared(self):
        self.net.n["c"]["head"] -= 500  # resyncing: its old blocks are not compared
        self.net.n["c"]["seal"] = H("b")
        msgs = self.polls(4)
        self.assertNotIn(("fork", "ALERT"), msgs)
        self.assertIn(("node:c", "ALERT"), msgs)


class Voters(Base):
    def test_voter_drops(self):
        self.net.sealed = {"josh", "nat", "josh@phone"}
        msgs = self.polls(2)
        self.assertIn(("voters", "ALERT"), msgs)
        self.assertIn("shin", self.state["keys"]["voters"]["text"])
        self.assertNotIn(("quorum", "ALERT"), msgs)

    def test_phone_witness_is_info(self):
        self.net.sealed = {"josh", "nat", "shin"}
        self.polls(2)
        self.assertEqual(self.state["keys"]["witnesses"]["level"], "info")
        self.assertNotIn("voters", self.state["keys"])

    def test_below_quorum(self):
        self.net.sealed = {"josh", "nat"}
        self.assertIn(("quorum", "ALERT"), self.polls(2))

    def test_lying_quorum_needs_median_node(self):
        self.net.sealed = {"josh"}
        self.net.n["c"]["head"] = 10**12 - 1  # c claims to be far ahead
        self.assertIn(("quorum", "ALERT"), self.polls(2))

    def test_many_voters_one_message(self):
        self.net.validators = [f"v{i}" for i in range(60)] + ["josh", "nat", "shin"]
        self.net.sealed = {"josh", "nat", "shin"}
        msgs = self.polls(2)
        self.assertEqual([m for m in msgs if m[0] == "voters"], [("voters", "ALERT")])
        self.assertIn("and 55 more", self.state["keys"]["voters"]["text"])

    def test_voter_set_change_recovers(self):
        self.net.sealed = {"josh", "nat", "josh@phone"}
        self.polls(2)
        self.net.validators = ["josh", "nat", "josh@phone"]
        self.assertIn(("voters", "RECOVERED"), self.polls(3))


class Snooze(Base):
    def test_snooze_defers_not_drops(self):
        self.state["snooze_until"] = self.t + 600
        self.net.n["b"]["down"] = True
        self.assertEqual(self.polls(5), [])
        self.assertIn(("node:b", "ALERT"), self.polls(10))


class Inert(Base):
    def test_node_text_is_sanitised(self):
        self.net.validators = ["@josh_admin", "login.hone-wallet.io", "evil\n<b>", "josh", "nat", "shin"]
        self.net.sealed = {"josh", "nat", "shin"}
        self.polls(2)
        text = self.state["keys"]["voters"]["text"]
        for bad in ("\n", "<", "@", "_", "wallet.io"):
            self.assertNotIn(bad, text)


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
        w.save_state(p, {"keys": {}})
        with open(p) as f:
            self.assertEqual(json.load(f), {"keys": {}})

    def test_bad_shape_resets(self):
        net = Net()
        state = {"keys": {"head": {"hist": "x"}}, "head": [1], "last_alert": 5}
        w.run_once(cfg(), state, 1e6, True, net.get, net.probe)
        self.assertIsInstance(state["keys"], dict)


class Channels(Base):
    def run_poll(self, chans):
        with mock.patch.object(w, "channels", return_value=chans):
            self.t += 60
            self.net.tick()
            w.run_once(self.cfg, self.state, self.t, False, self.net.get, self.net.probe)

    def test_unsent_alert_retried(self):
        self.net.n["b"]["down"] = True
        boom = mock.Mock(side_effect=OSError)
        for _ in range(4):
            self.run_poll([("x", boom)])
        self.assertFalse(self.state["keys"]["node:b"]["notified"])
        ok = mock.Mock()
        self.run_poll([("x", boom), ("y", ok)])
        self.assertTrue(self.state["keys"]["node:b"]["notified"])
        self.assertEqual(ok.call_count, 1)

    def test_recovered_retried_and_at_alert_level(self):
        self.net.n["b"]["down"] = True
        ok = mock.Mock()
        for _ in range(4):
            self.run_poll([("y", ok)])
        self.net.n["b"]["down"] = False
        boom = mock.Mock(side_effect=OSError)
        for _ in range(3):
            self.run_poll([("x", boom)])
        self.assertIn("recovered", self.state["keys"]["node:b"])
        self.run_poll([("y", ok)])
        self.assertNotIn("node:b", self.state["keys"])
        kind, level = ok.call_args[0][2], ok.call_args[0][3]
        self.assertEqual((kind, level), ("RECOVERED", "act"))

    def test_flood_folded_and_kept_if_summary_fails(self):
        self.state["keys"] = {f"k{i}": {"hist": [], "firing": True, "notified": False} for i in range(9)}
        msgs = [(f"k{i}", "ALERT", "act", "t") for i in range(9)]
        ok = mock.Mock(side_effect=lambda *a: (_ for _ in ()).throw(OSError()) if a[1] == "summary" else None)
        with mock.patch.object(w, "evaluate", return_value=({}, msgs)), \
                mock.patch.object(w, "channels", return_value=[("y", ok)]):
            w.run_once(self.cfg, self.state, self.t, False, None, None)
        self.assertEqual(ok.call_count, 4)
        self.assertTrue(self.state["keys"]["k0"]["notified"])
        self.assertFalse(self.state["keys"]["k8"]["notified"])  # summary failed: still owed


class Slow(unittest.TestCase):
    def test_trickling_server_hits_deadline(self):
        class Trickle(http.server.BaseHTTPRequestHandler):
            def do_GET(self):
                self.send_response(200)
                self.end_headers()
                try:
                    for _ in range(30):
                        self.wfile.write(b" ")
                        self.wfile.flush()
                        time.sleep(0.2)
                except OSError:
                    pass

            def log_message(self, *a):
                pass
        srv = socketserver.ThreadingTCPServer(("127.0.0.1", 0), Trickle)
        srv.daemon_threads = True
        threading.Thread(target=srv.serve_forever, daemon=True).start()
        self.addCleanup(srv.server_close)
        self.addCleanup(srv.shutdown)
        t0 = time.monotonic()
        with self.assertRaises(TimeoutError):
            w.http_get(f"http://127.0.0.1:{srv.server_address[1]}/", 1)
        self.assertLess(time.monotonic() - t0, 2)

    def test_trickling_headers_hit_deadline(self):
        class SlowHead(http.server.BaseHTTPRequestHandler):
            def do_GET(self):
                try:
                    self.wfile.write(b"HTTP/1.1 200 OK\r\n")
                    for i in range(30):
                        self.wfile.write(f"X-{i}: y\r\n".encode())
                        self.wfile.flush()
                        time.sleep(0.2)
                except OSError:
                    pass

            def log_message(self, *a):
                pass
        srv = socketserver.ThreadingTCPServer(("127.0.0.1", 0), SlowHead)
        srv.daemon_threads = True
        threading.Thread(target=srv.serve_forever, daemon=True).start()
        self.addCleanup(srv.server_close)
        self.addCleanup(srv.shutdown)
        t0 = time.monotonic()
        with self.assertRaises(TimeoutError):
            w.http_get(f"http://127.0.0.1:{srv.server_address[1]}/", 1)
        self.assertLess(time.monotonic() - t0, 2.5)

    def test_redirect_refused(self):
        class Redirect(http.server.BaseHTTPRequestHandler):
            def do_GET(self):
                self.send_response(302)
                self.send_header("Location", "http://127.0.0.1:1/")
                self.end_headers()

            def log_message(self, *a):
                pass
        srv = socketserver.ThreadingTCPServer(("127.0.0.1", 0), Redirect)
        threading.Thread(target=srv.serve_forever, daemon=True).start()
        self.addCleanup(srv.server_close)
        self.addCleanup(srv.shutdown)
        with self.assertRaises(Exception) as e:
            w.http_get(f"http://127.0.0.1:{srv.server_address[1]}/", 2)
        self.assertIn("302", str(e.exception))


if __name__ == "__main__":
    unittest.main()
