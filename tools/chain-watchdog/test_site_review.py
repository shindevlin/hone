"""python -m unittest test_site_review (stdlib only, no network)."""
import unittest

import site_review as r

ALL = {name: "x" for name in r.HEADERS}


class SiteReview(unittest.TestCase):
    def setUp(self):
        self.addCleanup(setattr, r.time, "sleep", r.time.sleep)
        r.time.sleep = lambda _: None

    def probe(self, get=None, dns=None, ports=(22, 80, 443, 6942), old=False):
        ok = lambda url, headers=None: (403 if "/chain/api/" in url else 200, ALL, "")
        records = {"honemesh.net": ["v=spf1 x"], "_dmarc.honemesh.net": ["v=DMARC1"], "www.honemesh.net": [r.PUBLIC_IP]}
        return r.probe(get or ok, dns or (lambda n, k: records.get(n, [])), lambda p: p if p in ports else None, lambda h: old)

    def test_clean_site_has_no_findings(self):
        self.assertEqual(self.probe(), ({}, []))

    def test_each_kind_is_found(self):
        def get(url, headers=None):
            return 200, {"Access-Control-Allow-Credentials": "true"}, '"online"'
        found, _ = self.probe(get, lambda n, k: ["9.9.9.9"] if n[:3] in ("www", "dev") else [], (443, 6379), True)
        for key in ("header honemesh.net Strict-Transport-Security", "old tls honemesh.net", "route entry", "cors /api/birds/health",
                    "device presence", "port 6379", "port 80", "dns _dmarc.honemesh.net TXT", "name dev", "moved www"):
            self.assertIn(key, found)

    def test_a_failed_probe_is_reported_and_fixes_nothing(self):
        def get(url, headers=None):
            raise TimeoutError
        found, errors = self.probe(get)
        self.assertTrue(errors)
        base = {"old": {"severity": "low", "text": "t"}}
        self.assertEqual(r.diff(found, errors, base)[1:], ({}, base))
        self.assertEqual(r.diff({}, [], base)[1:], (base, {}))


if __name__ == "__main__":
    unittest.main()
