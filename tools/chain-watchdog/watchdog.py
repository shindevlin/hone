#!/usr/bin/env python3
"""HONE chain watchdog: one poll per run (systemd timer / n8n / Task Scheduler, every minute).

Keys it judges each poll:
  head        newest stored block (/api/latest) not advancing
  finality    settled height (/api/chain/healer applied_upto) falling behind the newest block
  fork        nodes disagree on the seal of a recent block
  quorum      fewer seal signers than the quorum at a recent block
  voters      core validators missing from the seals of the last recent blocks
  witnesses   phone witness keys (name has "@") missing: info only
  node:<n>    a node's RPC down, garbage, healer down, or its height far from the others
  watcher     this watcher sees too little of the chain to judge it, or cannot keep its state

Chain keys alert when bad on 2 of the last 3 polls, node and watcher keys on 4 of the last 5.
A key recovers after 3 good polls; one key alerts at most once an hour (flapping is held).
Alerts only on change, plus a reminder every remind_hours. Stdlib only; secrets only from env.
"""
import argparse, concurrent.futures as cf, json, math, os, re, socket, subprocess, sys, threading, time
import urllib.request

import site_watch

DEFAULTS = {
    "name": socket.gethostname(),
    "site": None,                    # website checks, see site_watch.py; give them their own config and timer
    "nodes": [],                     # [{"name","api","ssh_host"?,"ssh_port"?,"local"?}] use IPs, not names
    "timeout_s": 4,                  # whole request, connect to last byte (worst poll ~45 s, under the 55 s kill)
    "head_stuck_s": 150,             # newest block unchanged this long (5 epochs)
    "finality_lag_max": 10,          # epochs between newest block and settled height
    "node_head_off_max": 10,         # epochs a node's newest block may differ from the others
    "node_settle_off_max": 120,      # epochs a node's settled height may differ from the others
    "voter_epochs": 3,               # a voter must miss all of these recent blocks
    "cert_window": 10,               # a finality voter must miss all of the last N final certificates
    "fire_chain": [2, 3],            # bad on 2 of the last 3 polls
    "fire_node": [4, 5],             # nodes and the watcher: 4 of the last 5 (rides out a restart)
    "clear_after": 3,                # good polls in a row to recover
    "hist_max_age_s": 330,           # history older than this is forgotten (watcher was down)
    "realert_s": 3600,               # one ALERT per key per hour; flapping in between stays quiet
    "remind_hours": 4,
    "unchecked_s": 1800,             # a firing key its check cannot reach this long is dropped, with a note
    "max_messages": 4,               # more than this in one poll are folded into one summary
    "send_budget_s": 15,
    "state_file": "chain-watchdog-state.json",
}
LEVEL = {"head": "urgent", "finality": "urgent", "fork": "urgent", "quorum": "urgent",
         "voters": "act", "witnesses": "info", "certvoters": "act"}
RANK = {"urgent": 0, "act": 1, "info": 2}
MAX_BODY = 256 * 1024


def clean(s, n=40):
    """Node-supplied text goes to Telegram: no mentions, links, markup or newlines."""
    return re.sub(r"[^A-Za-z0-9:#-]", "-", str(s).replace("@", "#"))[:n]


def nat(v):
    if isinstance(v, bool) or not isinstance(v, int) or not 0 <= v < 10**12:
        raise ValueError("bad number")
    return v


def mid(xs, low=True):
    """Lower median of 3+ values (one liar cannot move it); of 2, the min or max as asked."""
    xs = sorted(xs)
    if len(xs) >= 3:
        return xs[(len(xs) - 1) // 2]
    return xs[0] if low else xs[-1]


class NoRedirect(urllib.request.HTTPRedirectHandler):
    def redirect_request(self, *a, **k):
        return None  # a 3xx becomes an error: nodes and hooks never send us elsewhere


OPENER = urllib.request.build_opener(NoRedirect)


def http(url, timeout, data=None):
    """GET (or POST data) with a deadline over the whole reply, so a trickling server cannot hang us."""
    end = time.monotonic() + timeout
    req = urllib.request.Request(url, data, {"Content-Type": "application/json"} if data else {})
    with OPENER.open(req, timeout=timeout) as r:
        body = b""
        while True:
            if time.monotonic() > end:
                raise TimeoutError("deadline")
            chunk = r.read1(65536)
            if not chunk:
                return body
            body += chunk
            if len(body) > MAX_BODY:
                raise ValueError("reply too large")


def bounded(fn, timeout, *args):
    """Run fn in a daemon thread; give up after timeout (slow headers too). A stuck thread dies with the run."""
    box = {}

    def run():
        try:
            box["v"] = fn(*args)
        except BaseException as e:
            box["e"] = e
    t = threading.Thread(target=run, daemon=True)
    t.start()
    t.join(timeout)
    if t.is_alive():
        raise TimeoutError("deadline")
    if "e" in box:
        raise box["e"]
    return box["v"]


def http_get(url, timeout):
    return json.loads(bounded(http, timeout + 0.5, url, timeout))


def tcp_open(host, port, timeout):
    try:
        with socket.create_connection((host, port), timeout=timeout):
            return True
    except OSError:
        return False


# ---------- observe ----------

def observe_node(node, get, probe, timeout):
    api = node["api"].rstrip("/")
    o = {"name": clean(node["name"]), "ok": False, "api": api, "local": bool(node.get("local"))}
    try:
        o["head"] = nat(get(api + "/api/latest")["epoch"])  # newest stored block; /api/node/info is the wall clock
    except Exception as e:
        o["err"] = clean(type(e).__name__, 30)
        if node.get("ssh_host"):
            o["host_up"] = probe(node["ssh_host"], int(node.get("ssh_port", 22)), timeout)
        return o
    try:
        o["account"] = clean(get(api + "/api/node/info").get("account", ""), 80)
    except Exception:
        pass
    try:
        o["applied"] = nat(get(api + "/api/chain/healer")["applying"]["applied_upto"])
        o["ok"] = True
    except Exception:
        o["err"] = "healer"  # answers, but cannot say what is settled
    return o


def pmap(fn, items):
    items = list(items)
    if not items:
        return []
    with cf.ThreadPoolExecutor(max_workers=len(items)) as ex:
        return list(ex.map(fn, items))


def observe(cfg, get, probe):
    obs = pmap(lambda n: observe_node(n, get, probe, cfg["timeout_s"]), cfg["nodes"])
    ok = [o for o in obs if o["ok"]]
    extra = {}
    if not ok:
        return obs, extra
    # Compare a few blocks under the middle node's newest block: stored on every node near it, and
    # (unlike old settled heights, which may be pruned) it still has its seal, signers and validator
    # snapshot. Nodes far from the middle are left out; their own node: key reports them.
    hm = mid([o["head"] for o in ok])
    common = hm - 3
    near = [o for o in ok if o["head"] >= common and abs(o["head"] - hm) <= cfg["node_head_off_max"]]
    if common < 1 or not near:
        return obs, extra
    extra["common"] = common

    def seal(o):
        try:
            h = get(f"{o['api']}/api/block/{common}")["payload"]["seal_hash"]
            return o["name"], h if isinstance(h, str) and re.fullmatch(r"[0-9a-f]{64}", h) else None
        except Exception:
            return o["name"], None
    extra["seals"] = {n: h for n, h in pmap(seal, near) if h}

    src = sorted(near, key=lambda o: o["head"])[(len(near) - 1) // 2]  # the middle node, never the extreme
    urls = [f"{src['api']}/api/chain/validators/{common}"] + \
           [f"{src['api']}/api/epoch/{common - i}" for i in range(cfg["voter_epochs"])]

    def fetch(u):
        try:
            return get(u)
        except Exception:
            return None
    v, *eps = pmap(fetch, urls)

    def absent(o):
        """Finality voters this node saw vote for none of its last cert_window final certs (only rows
        where it still holds the tally, so a slow voter left out of a frozen cert is not blamed)."""
        try:
            sg = get(f"{o['api']}/api/setcert/signers")  # older nodes 404: skipped
            voters = {clean(x, 80) for x in sg["voters"] if isinstance(x, str)}
            rows = [x for x in sg["certs"] if isinstance(x, dict) and isinstance(x.get("voted"), list)]
            rows = rows[-cfg["cert_window"]:]
            if len(rows) < 3:
                return None
            gone = set(voters)
            for x in rows:
                gone -= {clean(m, 80) for m in x["voted"] if isinstance(m, str)}
            return o["name"], nat(sg["last_final"]), gone
        except Exception:
            return None
    seen = [x for x in pmap(absent, near) if x]
    if seen:
        # a name counts only if every node that answered agrees (2+ nodes: one liar cannot blame anyone)
        gone = set.intersection(*(g for _, _, g in seen))
        extra["certs"] = {"last_final": max(lf for _, lf, _ in seen), "n": cfg["cert_window"],
                          "src": "+".join(n for n, _, _ in seen), "missing": sorted(gone)[:64]}
    try:
        vals = [clean(x, 80) for x in v["validators"] if isinstance(x, str)][:64]
        sealed = [{clean(x, 80) for x in e["sealed_by"] if isinstance(x, str)} for e in eps]
        if vals:
            extra.update(validators=vals, quorum=nat(v["quorum_threshold"]), sealed=sealed, voter_src=src["name"])
    except Exception:
        pass  # voters stay unevaluated this poll; a firing key keeps its state and reminders
    return obs, extra


# ---------- judge ----------

def judge(cfg, obs, extra, state, now):
    """Return {key: (bad, level, text)} for each check that could be evaluated this poll."""
    r = {}
    me = clean(cfg["name"])
    all_obs = obs
    ok = [o for o in obs if o["ok"]]
    answered = [o for o in obs if "head" in o]  # healer may be down, but the node answers
    remote = [o for o in obs if not o["local"]]
    seen = f"{len(ok)}/{len(obs)} nodes seen by {me}"

    if not ok and answered:
        r["watcher"] = (False, "act", "")
        r["finality"] = (True, LEVEL["finality"], f"no node reports a settled height: the healer is down on "
                         f"{'+'.join(o['name'] for o in answered)} ({len(answered)}/{len(obs)} nodes answer {me}).")
        ok = [dict(o, applied=o["head"]) for o in answered]  # judge the newest block only
        healer_only = True
    else:
        healer_only = False
    if not answered:
        r["watcher"] = (True, "act", f"watcher {me} cannot read any node ({seen}). Its own network may be down, "
                                     f"or every node is; check from another machine.")
        return r
    if remote and not any("head" in o for o in remote):
        r["watcher"] = (True, "urgent", f"watcher {me} sees only its own node: its network is down, or every "
                                        f"other node is. Chain judged from one node only.")
        obs = [o for o in obs if o["local"]]  # do not blame the others for our own network
    else:
        r["watcher"] = (False, "act", "")

    for o in obs:
        if not o["ok"]:
            if o.get("err") == "healer":
                what = "answers but reports no settled height (healer down)"
            elif o.get("host_up") is False:
                what = "machine unreachable (RPC and ssh port both closed)"
            else:
                what = f"RPC unreachable ({o['err']})"
            r[f"node:{o['name']}"] = (True, "act", f"{o['name']}: {what}, seen by {me}.")

    head = mid([o["head"] for o in ok], low=False)
    h = state.get("head")
    if not isinstance(h, dict) or head != h["value"] or now < h["at"]:
        h = {"value": head, "at": now}  # moved (any direction: restart, resync), or our clock went back
    state["head"] = h
    stuck = now - h["at"]
    r["head"] = (stuck > cfg["head_stuck_s"], LEVEL["head"],
                 f"no new block: newest block {head} unchanged for {int(stuck // 60)} min ({seen}).")

    lag = mid([o["head"] - o["applied"] for o in ok], low=True)
    cv = extra.get("certs")
    cert_note = ""
    if cv:
        core = [m for m in cv["missing"] if "#" not in m]
        names = ", ".join(core[:5]) + (f" and {len(core) - 5} more" if len(core) > 5 else "")
        r["certvoters"] = (bool(core), LEVEL["certvoters"], f"finality voters that signed none of the last {cv['n']} "
                           f"final certificates (up to {cv['last_final']}): {names} (seen on {cv['src']}).")
        cert_note = f" Last final certificate {cv['last_final']}" + (f"; not signing: {names}." if core else ".")
    if not healer_only:
        r["finality"] = (lag > cfg["finality_lag_max"], LEVEL["finality"],
                         f"blocks are made but not settled: settled height {head - lag} is {lag} blocks "
                         f"(~{lag // 2} min) behind the newest block {head}; transactions wait until it catches up "
                         f"({seen}).{cert_note}")

    if len(ok) >= 2 and not healer_only:
        # of 2 nodes the higher is taken as right, so the stuck one is the one called behind
        hm, am = mid([o["head"] for o in ok], low=False), mid([o["applied"] for o in ok], low=False)
        word = lambda d: f"{abs(d)} {'ahead of' if d > 0 else 'behind'} the others"
        for o in ok:
            hd, sd = o["head"] - hm, o["applied"] - am
            bad = abs(hd) > cfg["node_head_off_max"] or abs(sd) > cfg["node_settle_off_max"]
            r[f"node:{o['name']}"] = (bad, "act", f"{o['name']}: newest block {o['head']} ({word(hd)}), "
                                                   f"settled {o['applied']} ({word(sd)}).")

    seals = extra.get("seals", {})
    if len(seals) >= 2:
        groups = {}
        for name, s in seals.items():
            groups.setdefault(s, []).append(name)
        r["fork"] = (len(groups) > 1, LEVEL["fork"], f"nodes disagree on the seal of block "
                     f"{extra['common']}: " + "; ".join(f"{'+'.join(v)}={k[:12]}" for k, v in sorted(groups.items())))

    if "validators" in extra:
        sealed, vals = extra["sealed"], extra["validators"]
        most = max((len(s) for s in sealed), default=0)
        r["quorum"] = (most < extra["quorum"], LEVEL["quorum"], f"only {most} of {len(vals)} validators sealed "
                       f"blocks up to {extra['common']}; quorum is {extra['quorum']}.")
        down = set(state.get("down_accounts", [])) | {o.get("account") for o in all_obs if not o["ok"]}
        missing = [v for v in vals if all(v not in s for s in sealed)]
        core = [v for v in missing if "#" not in v and v not in down]  # a down node is already alerted
        wit = [v for v in missing if "#" in v]
        tail = lambda xs: ", ".join(xs[:5]) + (f" and {len(xs) - 5} more" if len(xs) > 5 else "")
        r["voters"] = (bool(core), LEVEL["voters"], f"validators that signed none of the last {len(sealed)} "
                       f"blocks up to {extra['common']}: {tail(core)} (seen on {extra['voter_src']}).")
        r["witnesses"] = (bool(wit), LEVEL["witnesses"], f"phone witness keys offline: {tail(wit)}.")
    # remember accounts of nodes we see, to recognise their voter name while they are down
    acc = state.setdefault("accounts", {})
    for o in all_obs:
        if o.get("account"):
            acc[o["name"]] = o["account"]
    state["down_accounts"] = sorted(acc[o["name"]] for o in all_obs if not o["ok"] and o["name"] in acc)
    return r


# ---------- remember and decide what to say ----------

def fire_rule(cfg, key):
    return cfg["fire_node"] if key.startswith(("node:", "watcher")) else cfg["fire_chain"]


def step(cfg, state, results, now, node_names=None):
    """Update per-key history; return messages to send as (key, kind, level, text), most urgent first."""
    keys = state.setdefault("keys", {})
    last_alert = state.setdefault("last_alert", {})
    out = []
    snoozed = now < state.get("snooze_until", 0)
    for key in list(keys):  # forget keys of nodes no longer in the config
        if node_names is not None and key.startswith("node:") and key[5:] not in node_names:
            keys.pop(key)
    for key in sorted(set(results) | set(keys)):
        s = keys.setdefault(key, {"hist": [], "firing": False, "notified": False})
        k_bad, k_of = fire_rule(cfg, key)
        hist = [x for x in s["hist"] if 0 <= now - x[0] <= cfg["hist_max_age_s"]]
        if key in results:
            bad, level, text = results[key]
            hist.append([now, bad])
            s["seen"] = now
            if bad:
                s["text"], s["level"] = text, level
        s["hist"] = hist[-max(k_of, cfg["clear_after"]):]
        flags = [b for _, b in s["hist"]]
        if s.get("recovered"):          # RECOVERED not delivered yet: keep trying
            out.append((key, s.get("closing", "RECOVERED"), s["level"], s["recovered"]))
            continue
        if not s["firing"]:
            if sum(flags[-k_of:]) >= k_bad:
                quiet = 0 <= now - last_alert.get(key, -1e18) < cfg["realert_s"]
                s.update(firing=True, since=now, notified=quiet, quiet=quiet, sent=now)
            else:
                if not any(flags):
                    keys.pop(key)
                continue
        elif now - s.get("seen", now) > cfg["unchecked_s"]:
            # firing, but the check has not run for a long time: say so once and forget it
            s["recovered"], s["closing"] = f"{key} can no longer be checked from {clean(cfg['name'])}; its state is unknown.", "UNCHECKED"
            out.append((key, "UNCHECKED", s["level"], s["recovered"]))
            continue
        elif len(flags) >= cfg["clear_after"] and not any(flags[-cfg["clear_after"]:]):
            if s["notified"] and not s.get("quiet"):
                mins = max(0, int((now - s["since"]) // 60))
                s["recovered"] = f"{key} recovered after {mins} min."
                out.append((key, "RECOVERED", s["level"], s["recovered"]))
            else:
                keys.pop(key)
            continue
        if snoozed:
            continue
        if now < s.get("sent", now):
            s["sent"] = now  # clock went back
        if s.get("quiet") and now - last_alert.get(key, 0) >= cfg["realert_s"]:
            s.update(quiet=False, notified=False)  # the hour of holding a flapping key is over
        if not s["notified"]:
            out.append((key, "ALERT", s["level"], s["text"]))
        elif now - s["sent"] >= cfg["remind_hours"] * 3600:
            hours = max(0, int((now - s["since"]) // 3600))
            out.append((key, "STILL BAD", s["level"], f"{s['text']} Bad for {hours} h."))
    out.sort(key=lambda m: RANK.get(m[2], 3))
    return out


def mark_sent(state, key, kind, now):
    s = state["keys"].get(key)
    if not s:
        return
    if kind in ("RECOVERED", "UNCHECKED"):
        state["keys"].pop(key)
        return
    s["notified"], s["sent"], s["quiet"] = True, now, False
    if kind == "ALERT":
        state.setdefault("last_alert", {})[key] = now


# ---------- channels ----------

def send_ferry(cfg, key, kind, level, text, since, budget):
    exe = os.environ.get("FERRY_BIN", "ferry")
    # One Ferryman subject per episode: a new outage is a new message, not an edit of an old one.
    subject = f"hone {key} {time.strftime('%m%d-%H%M', time.gmtime(since))}"
    st = {"ALERT": "bad", "STILL BAD": f"bad {int(time.time() // 3600)}", "RECOVERED": "recovered",
          "UNCHECKED": "unknown", "ALSO": "bad"}[kind]
    p = subprocess.run([exe, "notify", "send", "--source", "hone-watchdog", "--subject", subject, "--state", st,
                        "--level", level, "--text", f"[HONE] {kind}: {text}"],
                       timeout=budget, capture_output=True, cwd=os.path.dirname(os.path.abspath(__file__)))
    if p.returncode:
        raise RuntimeError(f"ferry exit {p.returncode}")


def send_webhook(cfg, key, kind, level, text, since, budget):
    body = json.dumps({"source": "hone-watchdog", "watcher": clean(cfg["name"]), "key": key, "kind": kind,
                       "level": level, "since": int(since), "text": f"[HONE] {kind}: {text}"}).encode()
    bounded(http, budget, os.environ["WATCHDOG_WEBHOOK_URL"], budget, body)


def channels():
    ch = []
    if os.environ.get("WATCHDOG_FERRY", "1") == "1":
        ch.append(("ferry", send_ferry))
    if os.environ.get("WATCHDOG_WEBHOOK_URL"):
        ch.append(("webhook", send_webhook))
    return ch


def heartbeat(urgent):
    """Outside dead-man's switch (healthchecks.io style): ping every saved poll, /fail while urgent."""
    url = os.environ.get("HEARTBEAT_URL")
    if not url:
        log("HEARTBEAT_URL not set: nothing outside will notice if this watcher stops")
        return
    bounded(http, 5, url.rstrip("/") + ("/fail" if urgent else ""), 5)


# ---------- state ----------

def load_state(path):
    try:
        with open(path, encoding="utf-8") as f:
            s = json.load(f)
        if isinstance(s, dict) and isinstance(s.get("keys", {}), dict):
            return s
    except FileNotFoundError:
        return {}
    except Exception:
        pass
    log("state file unreadable, starting fresh")
    return {}


def save_state(path, state):
    tmp = path + ".tmp"
    with open(tmp, "w", encoding="utf-8") as f:
        json.dump(state, f)
        f.flush()
        os.fsync(f.fileno())
    os.replace(tmp, path)


def read_snooze(path):
    try:
        with open(path, encoding="utf-8") as f:
            v = float(f.read().strip())
        return v if math.isfinite(v) else 0
    except (OSError, ValueError):
        return 0


def log(msg):
    print(time.strftime("%Y-%m-%dT%H:%M:%SZ", time.gmtime()), msg, flush=True)


# ---------- main ----------

def evaluate(cfg, state, now, get, probe):
    if cfg["site"]:
        res = site_watch.judge(cfg["site"], state, now, probe=probe)
        for key, (bad, level, text) in sorted(res.items()):
            if bad:
                log(f"{key}: {text}")
        return res, step(cfg, state, res, now)
    obs, extra = observe(cfg, get, probe)
    for o in obs:
        log(f"node {o['name']}: " + (f"newest {o['head']} settled {o['applied']}" if o["ok"]
                                    else f"DOWN {o.get('err')} host_up={o.get('host_up')}"))
    names = {clean(n["name"]) for n in cfg["nodes"]}
    try:
        res = judge(cfg, obs, extra, state, now)
        return res, step(cfg, state, res, now, names)
    except (KeyError, TypeError, ValueError, AttributeError, IndexError):
        log("state has a bad shape, starting fresh")
        snooze = state.get("snooze_until", 0)
        state.clear()
        state["snooze_until"] = snooze
        res = judge(cfg, obs, extra, state, now)
        return res, step(cfg, state, res, now, names)


def run_once(cfg, state, now, dry, get, probe, save=lambda: None):
    results, msgs = evaluate(cfg, state, now, get, probe)
    folded = []
    if len(msgs) > cfg["max_messages"]:  # fold the tail into one summary, marked sent only if it goes out
        msgs, folded = msgs[:cfg["max_messages"] - 1], msgs[cfg["max_messages"] - 1:]
        msgs.append(("summary", "ALSO", folded[0][2], "; ".join(f"{k} {kind.lower()}" for k, kind, _, _ in folded)))
    end = time.monotonic() + cfg["send_budget_s"]
    for key, kind, level, text in msgs:
        line = f"{kind} [{level}] {key}: {text}"
        since = state.get("keys", {}).get(key, {}).get("since", now)
        if dry:
            log("WOULD SEND " + line)
            for k, kd in ([(f[0], f[1]) for f in folded] if key == "summary" else [(key, kind)]):
                mark_sent(state, k, kd, now)
            continue
        sent = False
        for name, fn in channels():
            left = end - time.monotonic()
            if left < 1:
                break
            try:
                fn(cfg, key, kind, level, text, since, left)
                sent = True
            except Exception as e:
                log(f"channel {name} failed: {type(e).__name__}")
        log(("SENT " if sent else "UNSENT (retry next poll) ") + line)
        if sent:
            for k, kd in ([(f[0], f[1]) for f in folded] if key == "summary" else [(key, kind)]):
                mark_sent(state, k, kd, now)
            save()  # a poll killed after this still remembers what went out
    firing = {k: s.get("level") for k, s in state.get("keys", {}).items() if s.get("firing")}
    log("firing: " + (", ".join(sorted(firing)) or "none"))
    return results, firing


def main(argv=None):
    ap = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    ap.add_argument("--config", required=True)
    ap.add_argument("--dry-run", action="store_true", help="print alerts, send nothing, write nothing")
    ap.add_argument("--polls", type=int, default=1)
    ap.add_argument("--interval", type=float, default=60)
    ap.add_argument("--snooze", type=float, metavar="MIN", help="hold new alerts for MIN minutes (max 1440); 0 ends it")
    a = ap.parse_args(argv)
    with open(a.config, encoding="utf-8") as f:
        cfg = {**DEFAULTS, **json.load(f)}
    if bool(cfg["nodes"]) == bool(cfg["site"]):
        sys.exit("config needs either nodes or site")
    if not os.path.isabs(cfg["state_file"]):
        cfg["state_file"] = os.path.join(os.path.dirname(os.path.abspath(a.config)), cfg["state_file"])
    snooze_file = cfg["state_file"] + ".snooze"
    if a.snooze is not None:
        if not math.isfinite(a.snooze) or not 0 <= a.snooze <= 1440:
            sys.exit("--snooze takes 0 to 1440 minutes")
        until = time.time() + a.snooze * 60
        if not a.dry_run:
            with open(snooze_file + ".tmp", "w", encoding="utf-8") as f:
                f.write(str(until))
            os.replace(snooze_file + ".tmp", snooze_file)
        log(f"alerts on this watcher held until {time.strftime('%H:%M UTC', time.gmtime(until))}; "
            f"snooze the other watcher too")
        return 0
    state = {} if a.dry_run else load_state(cfg["state_file"])
    get = lambda url: http_get(url, cfg["timeout_s"])
    rc = 0
    for i in range(a.polls):
        if i:
            time.sleep(a.interval)
        state["snooze_until"] = read_snooze(snooze_file)
        saved = [True]

        def save():
            if a.dry_run:
                return
            try:
                save_state(cfg["state_file"], state)
                saved[0] = True
            except OSError as e:
                saved[0] = False
                log(f"cannot save state: {type(e).__name__}")
        results, firing = run_once(cfg, state, time.time(), a.dry_run, get, tcp_open, save)
        if a.dry_run:
            continue
        save()
        if not saved[0]:
            # Without state nothing can build up to an alert: say so, and skip the heartbeat.
            rc = 2
            if int(time.time() // 60) % 5:
                continue  # no state to remember it in: tell every 5 minutes, one Ferryman subject per day
            for name, fn in channels():
                try:
                    fn(cfg, "watcher-state", "ALERT", "urgent", f"watcher {clean(cfg['name'])} cannot save its "
                       f"state file, so it cannot alert on anything. Disk full or permissions.",
                       time.time() // 86400 * 86400, 8)
                except Exception as e:
                    log(f"channel {name} failed: {type(e).__name__}")
            continue
        try:
            heartbeat("urgent" in firing.values())
        except Exception as e:
            log(f"heartbeat failed: {type(e).__name__}")
    return rc


if __name__ == "__main__":
    sys.exit(main())
