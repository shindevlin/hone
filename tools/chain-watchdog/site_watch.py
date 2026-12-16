"""Website checks for watchdog.py: is every host up, and does every page actually work?

Every poll:      each host answers with the right status and text (site:<host>, urgent).
Every crawl_s:   follow the site's own links and scripts, and the data calls written in them, and
                 report each target that fails (link:<path>, act); certificate close to its end
                 (cert:<host>, act); private files being served (exposed:<path>, urgent).
Only GETs, only to the hosts in the config. Text taken from the site is cleaned before it is sent.
"""
import concurrent.futures as cf, json, re, socket, ssl, time
import urllib.error, urllib.request
from urllib.parse import urljoin, urlsplit

DEFAULTS = {"hosts": [], "crawl": [], "crawl_s": 600, "crawl_max": 200, "crawl_budget_s": 45, "timeout_s": 10,
            "cert_days": 21, "ca_file": None,  # a CA bundle; needed on Windows, whose own store can hold expired roots
             "controls": [["1.1.1.1", 443], ["8.8.8.8", 443], ["9.9.9.9", 443]]}
MAX_BODY = 2 * 1024 * 1024
MAX_KEYS = 30
GENESIS_S, EPOCH_S = 1783191600, 30  # the chain's first block and block time, to turn a height into an age
LINK = re.compile(r"""(?:href|src)\s*=\s*["']([^"'#\s${]+)""", re.I)
# A GET whose whole address is a literal: get("/api/x"), fetch('/public/y', { cache: ...
CALL = re.compile(r"""\b(?:\w*[fF]etch\w*|get\w*|api\w*|load\w*)\(\s*["'`](/(?:api|public|chain|v1|node)/[^"'`$\s]*)["'`]\s*(?:\)|,\s*\{\s*cache)""")
# path -> proof that the real file is served, not a friendly 200 page
PRIVATE = {"/.git/HEAD": re.compile(rb"^ref: |^[0-9a-f]{40}\s*$"), "/.env": re.compile(rb"^[A-Z][A-Z0-9_]*=", re.M)}


class NoRedirect(urllib.request.HTTPRedirectHandler):
    def redirect_request(self, *a, **k):
        return None


def opener(ca_file=None):
    ctx = ssl.create_default_context(cafile=ca_file)
    return urllib.request.build_opener(NoRedirect, urllib.request.HTTPSHandler(context=ctx)), ctx


OPENER, CTX = opener()
BAD_CERT = -1


def fetch(url, timeout):
    """(status, headers, body); 0: nothing answered, BAD_CERT: certificate refused. Never follows a redirect."""
    end = time.monotonic() + timeout
    try:
        try:
            r = OPENER.open(urllib.request.Request(url, headers={"User-Agent": "site-watch"}), timeout=timeout)
        except urllib.error.HTTPError as e:
            return e.code, e.headers, b""
        with r:
            body = b""
            # Enough of a download to know it is there; all of anything we read links from.
            most = MAX_BODY if re.search("text|script|json", r.headers.get("Content-Type") or "") else 4096
            while chunk := r.read1(min(65536, most)):
                body += chunk
                if len(body) >= most:
                    break
                if time.monotonic() > end:
                    return 0, {}, b""
            return r.status, r.headers, body
    except Exception as e:
        refused = isinstance(getattr(e, "reason", e), ssl.SSLCertVerificationError)
        return BAD_CERT if refused else 0, {}, b""


def cert_days(host, timeout):
    """Days until the certificate ends; None when it cannot be read (the host check reports that)."""
    try:
        with socket.create_connection((host, 443), timeout=timeout) as s:
            with CTX.wrap_socket(s, server_hostname=host) as t:
                return (ssl.cert_time_to_seconds(t.getpeercert()["notAfter"]) - time.time()) / 86400
    except Exception:
        return None


def clean(s):
    return re.sub(r"[^A-Za-z0-9/._?=&-]", "-", s)[:80]


def said(status):
    return "has a certificate that is not accepted" if status == BAD_CERT else f"answers {status}" if status else "does not answer"


def host_ok(h, reply):
    status, headers, body = reply
    if status != h.get("status", 200):
        return said(status)
    if h.get("contains") and h["contains"].encode() not in body:
        return "answers, but the page is not the right one"
    if h.get("location") and not (headers.get("Location") or "").startswith(h["location"]):
        return "redirects to the wrong place"
    if h.get("settled_max_min"):  # /api/chain/healer: is the public node's chain still settling?
        try:
            a = json.loads(body)["applying"]
            age = (time.time() - GENESIS_S - int(a["applied_upto"]) * EPOCH_S) / 60
        except (ValueError, KeyError, TypeError):
            return "answers, but without a settled height"
        if a.get("halted") is True:
            return "says the chain is halted"
        if age > h["settled_max_min"]:
            return f"has a newest settled block {int(age)} minutes old"
    return None


def crawl(starts, get, cfg):
    """{target url: (status, page that needs it)} for everything that failed, and whether it all got checked."""
    end = time.monotonic() + cfg["crawl_budget_s"]
    hosts = {urlsplit(s).netloc for s in starts}
    needed_by = {s: s for s in starts}
    todo, bad = list(starts), {}

    def twice(url):  # one blip is not a broken link
        time.sleep(0.2)  # about 5 a second in all: the server drops connections after a burst
        reply = get(url, min(5, cfg["timeout_s"]))
        if reply[0] >= 400 and reply[0] not in (401, 405) or reply[0] <= 0:
            time.sleep(2)
            reply = get(url, min(5, cfg["timeout_s"]))
        return url, reply
    with cf.ThreadPoolExecutor(3) as ex:
        while todo and time.monotonic() < end:
            replies = list(ex.map(twice, todo[:9]))  # small batches: hanging pages cannot overrun the budget by much
            todo = todo[9:]
            for url, (status, headers, body) in replies:
                if status >= 400 or status <= 0:
                    if status in (401, 405):
                        continue            # it answers; it only wants a login or another method
                    bad[url] = (status, needed_by[url])
                    continue
                found = [headers["Location"]] if 300 <= status < 400 and headers.get("Location") else []
                kind = (headers.get("Content-Type") or "").split(";")[0]
                if kind in ("text/html", "text/javascript", "application/javascript"):
                    text = body.decode("utf-8", "replace")
                    found += (LINK.findall(text) if kind == "text/html" else []) + CALL.findall(text)
                for f in found:
                    t = urlsplit(urljoin(url, f.replace("&amp;", "&")))
                    target = t._replace(fragment="").geturl()
                    if t.scheme == "https" and t.netloc in hosts and target not in needed_by and len(needed_by) < cfg["crawl_max"]:
                        # A script's call is needed by the page that loads the script.
                        needed_by[target] = needed_by[url] if kind != "text/html" and 200 <= status < 300 else url
                        todo.append(target)
    silent = [u for u, (status, _) in bad.items() if status == 0]
    if len(silent) > 3:  # the server is refusing us, not broken in that many places: no verdict on these
        for u in silent:
            del bad[u]
        return bad, False
    return bad, not todo


def judge(cfg, state, now, get=fetch, probe=None, days=cert_days):
    global OPENER, CTX
    cfg = {**DEFAULTS, **cfg}
    if cfg["ca_file"]:
        OPENER, CTX = opener(cfg["ca_file"])
    res = {}
    with cf.ThreadPoolExecutor(8) as ex:
        replies = list(ex.map(lambda h: get(h["url"], cfg["timeout_s"]), cfg["hosts"]))
    wrong = [(h, host_ok(h, r)) for h, r in zip(cfg["hosts"], replies)]
    if wrong and all(w for _, w in wrong) and not any(r[0] for r in replies) and not any(probe(a, p, 3) for a, p in cfg["controls"]):
        # Our own line is down: say that, and judge nothing else.
        return {"watcher-net": (True, "act", "this watcher has no internet, so it cannot see the website.")}
    res["watcher-net"] = (False, "act", "")
    for h, w in wrong:
        name = clean(h.get("name") or urlsplit(h["url"]).netloc)
        res[f"site:{name}"] = (bool(w), "urgent", f"{name} {w}.")

    last = state.get("site_crawl")
    if not last or not 0 <= now - last < cfg["crawl_s"]:
        state["site_crawl"] = now
        found = {}
        # A host that is down is one alert, not one per link.
        up = {urlsplit(h["url"]).netloc for h, w in wrong if not w}
        starts = [u for u in cfg["crawl"] if urlsplit(u).netloc in up]
        bad, complete = crawl(starts, get, cfg)
        for url, (status, page) in list(bad.items())[:MAX_KEYS]:
            t = urlsplit(url)
            found[f"link:{clean(t.netloc + t.path)}"] = ["act", f"{clean(t.netloc + t.path)} {said(status)}; {clean(urlsplit(page).path)} needs it."]
        for host in sorted(up):
            left = days(host, cfg["timeout_s"])
            if left is not None and left < cfg["cert_days"]:
                found[f"cert:{host}"] = ["act", f"the certificate of {host} ends in {int(left)} days."]
            for path, proof in PRIVATE.items():
                status, _, body = get(f"https://{host}{path}", cfg["timeout_s"])
                if status == 200 and proof.search(body):
                    found[f"exposed:{host}{path}"] = ["urgent", f"{host} is serving the private file {path}."]
        if complete and starts:
            state["site_found"] = found
        else:  # half a crawl proves what it found, not that the rest is mended
            state["site_found"] = {**state.get("site_found", {}), **found}
    found = state.get("site_found", {})
    for key, (level, text) in found.items():
        res[key] = (True, level, text)
    for key in state.get("keys", {}):
        if key.startswith(("link:", "cert:", "exposed:")) and key not in found:
            res[key] = (False, "act", "")
    return res
