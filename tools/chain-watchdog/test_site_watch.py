"""python -m unittest test_site_watch (stdlib only, no network)."""
import unittest

import site_watch as s
import watchdog as w

HTML = {"Content-Type": "text/html; charset=utf-8"}
JS = {"Content-Type": "text/javascript"}
B = "https://x.test"


class Web:
    def __init__(self):
        self.pages = {
            B + "/": (200, HTML, b'hone <a href="/a#top">a</a><a href="https://other.test/no">o</a><script src="/n.js"></script>'
                                 b"<script>fetch('/public/network', { cache: 'no-store' }); fetch('/api/pay', { method: 'POST' })</script>"),
            B + "/a": (200, HTML, b'<a href="/">home</a><img src="${x}">'),
            B + "/n.js": (200, JS, b'apiFetch("/api/sensors"); get(`/api/b/${id}`); p.startsWith("/api/none")'),
            B + "/public/network": (200, {}, b"{}"), B + "/api/sensors": (200, {}, b"{}"),
        }
        self.asked, self.net, self.days = [], True, 60
        self.cfg = {**w.DEFAULTS, "name": "t", "site": {"hosts": [{"url": B + "/", "contains": "hone"}], "crawl": [B + "/"]}}
        self.state, self.t = {}, 1_000_000

    def get(self, url, timeout):
        self.asked.append(url)
        return self.pages.get(url, (404, {}, b"")) if self.net else (0, {}, b"")

    def poll(self, dt=60):
        self.t += dt
        res = s.judge(self.cfg["site"], self.state, self.t, self.get, lambda *a: self.net, lambda *a: self.days)
        msgs = w.step(self.cfg, self.state, res, self.t)
        for key, kind, _, _ in msgs:
            w.mark_sent(self.state, key, kind, self.t)
        return [(k, kind, level) for k, kind, level, _ in msgs], res


class SiteWatch(unittest.TestCase):
    def setUp(self):
        self.web = Web()
        self.addCleanup(setattr, s.time, "sleep", s.time.sleep)
        s.time.sleep = lambda _: None

    def polls(self, n, dt=60):
        return [m for _ in range(n) for m in self.web.poll(dt)[0]]

    def test_healthy_site_is_silent_and_only_our_own_gets_are_followed(self):
        self.assertEqual(self.polls(15), [])
        self.assertIn(B + "/api/sensors", self.web.asked)       # found inside a script
        for never in ("https://other.test/no", B + "/api/pay", B + "/api/none"):
            self.assertNotIn(never, self.web.asked)

    def test_host_down_alerts_on_the_second_poll_then_recovers(self):
        self.polls(2)
        good = self.web.pages[B + "/"]
        self.web.pages[B + "/"] = (502, {}, b"")
        self.assertEqual(self.polls(1), [])
        self.assertEqual(self.polls(1), [("site:x.test", "ALERT", "urgent")])
        self.web.pages[B + "/"] = good
        self.assertEqual(self.polls(3), [("site:x.test", "RECOVERED", "urgent")])

    def test_wrong_page_with_a_200_is_down(self):
        self.web.pages[B + "/"] = (200, HTML, b"parked domain")
        self.assertEqual(self.polls(2), [("site:x.test", "ALERT", "urgent")])

    def test_dead_data_call_in_a_working_page_is_reported_with_the_page_and_clears(self):
        good = self.web.pages.pop(B + "/api/sensors")
        _, res = self.web.poll()
        self.assertEqual(res["link:x.test/api/sensors"][2], "x.test/api/sensors answers 404; / needs it.")
        self.assertEqual(self.polls(1), [("link:x.test/api/sensors", "ALERT", "act")])
        self.web.pages[B + "/api/sensors"] = good
        self.assertEqual(self.polls(14), [("link:x.test/api/sensors", "RECOVERED", "act")])

    def test_our_own_line_down_does_not_blame_the_site(self):
        self.polls(2)
        self.web.net = False
        out = self.polls(6)
        self.assertEqual(out, [("watcher-net", "ALERT", "act")])

    def test_certificate_and_private_files(self):
        self.web.days = 5
        self.web.pages[B + "/.env"] = (200, {}, b"TOKEN=abc\n")
        self.web.pages[B + "/.git/HEAD"] = (200, HTML, b"<html>friendly 200 page</html>")
        self.assertEqual(sorted(self.polls(2)), [("cert:x.test", "ALERT", "act"), ("exposed:x.test/.env", "ALERT", "urgent")])

    def test_old_settled_block_on_the_public_node(self):
        host = {"url": B + "/healer", "settled_max_min": 30}
        def said(epochs_ago, halted=False):
            done = int((s.time.time() - s.GENESIS_S) / s.EPOCH_S) - epochs_ago
            return s.host_ok(host, (200, {}, ('{"applying":{"applied_upto":%d,"halted":%s}}' % (done, str(halted).lower())).encode()))
        self.assertIsNone(said(14))  # normal: about 7 minutes
        self.assertIn("minutes old", said(100))
        self.assertIn("halted", said(1, True))
        self.assertIn("without", s.host_ok(host, (200, {}, b"<html>")))

    def test_unfinished_crawl_does_not_clear_a_known_break(self):
        self.web.pages.pop(B + "/api/sensors")
        self.polls(2)
        self.web.cfg["site"]["crawl_budget_s"] = 0
        _, res = self.web.poll(600)
        self.assertTrue(res["link:x.test/api/sensors"][0])

    def test_a_server_refusing_the_crawler_breaks_nothing(self):
        for i in range(6):
            self.web.pages[f"{B}/p{i}"] = (0, {}, b"")
        self.web.pages[B + "/a"] = (200, HTML, "".join(f'<a href="/p{i}">x</a>' for i in range(6)).encode())
        self.assertEqual(self.polls(15), [])


if __name__ == "__main__":
    unittest.main()
