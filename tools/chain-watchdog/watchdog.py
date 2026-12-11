#!/usr/bin/env python3
"""HONE chain watchdog: one poll per run (n8n / systemd timer / cron calls it every minute).

Checks, each must be bad on 2 of the last 3 polls before it alerts:
  head        chain head (lower median over reachable nodes) not advancing
  finality    settled height (setcert applied_upto) falling behind the head
  fork        nodes disagree on the block hash at a common height
  voters      a validator missing from the seal signers of recent epochs / below quorum
  node:<n>    a node's RPC unreachable or garbage (host:<n> if its ssh port is closed too),
              or its head / settled height far behind the others
  watcher     this watcher cannot see enough of the chain to judge it (its own network)

Alerts go out only on change (ALERT, RECOVERED) plus a reminder every remind_hours while bad.
Stdlib only. Secrets come from the environment, never from the config file.
"""
import argparse, concurrent.futures as cf, json, os, re, socket, subprocess, sys, time
import urllib.request

DEFAULTS = {
    "name": socket.gethostname(),
    "nodes": [],                 # [{"name","api","ssh_host"?,"ssh_port"?,"local"?}]
    "timeout_s": 5,
    "head_stuck_s": 150,         # 5 epochs without a new head
    "finality_lag_max": 10,      # epochs between head and settled height (5 min)
    "node_head_behind_max": 10,  # epochs a node's head may trail the median
    "node_settle_behind_max": 120,  # epochs a node's settled height may trail the median (1 h)
    "voter_epochs": 3,           # a voter must miss all of these recent epochs
    "voter_info_pattern": "@",   # voters whose name contains this alert at info level (phone witness keys)
    "fire_of": [2, 3],           # bad on 2 of the last 3 polls -> firing
    "clear_after": 2,            # 2 consecutive good polls -> recovered
    "remind_hours": 4,
    "state_file": "chain-watchdog-state.json",
}
LEVEL = {"head": "urgent", "finality": "urgent", "fork": "urgent", "quorum": "urgent",
         "watcher": "act", "node": "act", "host": "act", "voter": "act"}
MAX_BODY = 1 << 20
SAFE = re.compile(r"[^A-Za-z0-9@._:-]")


def clean(s, n=40):
    """Node-supplied text goes into alerts: keep it short and inert."""
    return SAFE.sub("?", str(s))[:n]


def nat(v):
    if isinstance(v, bool) or not isinstance(v, int) or not 0 <= v < 10**12:
        raise ValueError("bad number")
    return v


def lower_median(xs):
    xs = sorted(xs)
    return xs[(len(xs) - 1) // 2]


def http_get(url, timeout):
    with urllib.request.urlopen(url, timeout=timeout) as r:
        body = r.read(MAX_BODY + 1)
    if len(body) > MAX_BODY:
        raise ValueError("reply too large")
    return json.loads(body)


def tcp_open(host, port, timeout):
    try:
        with socket.create_connection((host, port), timeout=timeout):
            return True
    except OSError:
        return False


# ---------- observe ----------

def observe_node(node, get, probe, timeout):
    api = node["api"].rstrip("/")
    o = {"name": clean(node["name"]), "ok": False}
    try:
        info = get(api + "/api/node/info")
        heal = get(api + "/api/chain/healer")
        o["head"] = nat(info["epoch"])
        o["applied"] = nat(heal["applying"]["applied_upto"])
        o["account"] = clean(info.get("account", "?"))
        o["ok"] = True
    except Exception as e:  # unreachable, timeout, garbage: all the same to us
        o["err"] = clean(type(e).__name__, 30)
        if node.get("ssh_host"):
            o["host_up"] = probe(node["ssh_host"], int(node.get("ssh_port", 22)), timeout)
    return o


def observe(cfg, get, probe):
    nodes = cfg["nodes"]
    with cf.ThreadPoolExecutor(max_workers=max(1, len(nodes))) as ex:
        obs = list(ex.map(lambda n: observe_node(n, get, probe, cfg["timeout_s"]), nodes))
    for n, o in zip(nodes, obs):
        o["api"] = n["api"].rstrip("/")
        o["local"] = bool(n.get("local"))
    ok = [o for o in obs if o["ok"]]
    if not ok:
        return obs, {}
    common = min(o["head"] for o in ok) - 2
    extra = {"common": common, "hashes": {}}
    for o in ok:
        try:
            # payload.seal_hash is the agreed seal; the block "hash" chains node-local headers
            h = get(f"{o['api']}/api/block/{common}")["payload"]["seal_hash"]
            if isinstance(h, str) and re.fullmatch(r"[0-9a-f]{64}", h):
                extra["hashes"][o["name"]] = h
        except Exception:
            pass
    src = max(ok, key=lambda o: o["applied"])  # the node that is furthest settled
    try:
        v = get(f"{src['api']}/api/chain/validators/{common}")
        extra["validators"] = [clean(x, 80) for x in v["validators"] if isinstance(x, str)][:64]
        extra["quorum"] = nat(v["quorum_threshold"])
        extra["sealed"] = []
        for i in range(cfg["voter_epochs"]):
            e = get(f"{src['api']}/api/epoch/{common - i}")
            extra["sealed"].append({clean(x, 80) for x in e["sealed_by"] if isinstance(x, str)})
        extra["voter_src"] = src["name"]
    except Exception:
        extra.pop("validators", None)
    return obs, extra


# ---------- judge ----------

def judge(cfg, obs, extra, state, now):
    """Return {key: (bad, level, text)} for every check that could be evaluated this poll."""
    r = {}
    ok = [o for o in obs if o["ok"]]
    remote = [o for o in obs if not o["local"]]
    n = len(obs)
    seen = f"{len(ok)}/{n} nodes seen by {clean(cfg['name'])}"

    if not ok or (remote and not any(o["ok"] for o in remote)):
        r["watcher"] = (True, LEVEL["watcher"],
                        f"watcher {clean(cfg['name'])} cannot reach {'any node' if not ok else 'any other node'} "
                        f"({seen}). Its own network may be down, or those nodes are; check from another machine.")
        if not ok:
            return r
        # Only the local node is visible: do not blame the remote nodes for our own network.
        obs = [o for o in obs if o["local"]]
    else:
        r["watcher"] = (False, LEVEL["watcher"], "")

    for o in obs:
        if not o["ok"]:
            host_down = o.get("host_up") is False
            key = f"node:{o['name']}"
            what = "machine unreachable (RPC and ssh port both closed)" if host_down else f"RPC unreachable ({o['err']})"
            r[key] = (True, LEVEL["host" if host_down else "node"], f"{o['name']}: {what}, seen by {clean(cfg['name'])}.")

    if len(ok) < 2:  # one node is not enough to judge the chain
        return r
    head = lower_median([o["head"] for o in ok])
    applied = lower_median([o["applied"] for o in ok])

    h = state.setdefault("head", {"value": head, "at": now})
    if head > h["value"] or head < h["value"] - 1000 or now < h["at"]:
        h.update(value=head, at=now)  # advanced, a big regress (restart/resync), or our clock went back
    stuck = now - h["at"]
    r["head"] = (stuck > cfg["head_stuck_s"], LEVEL["head"],
                 f"chain head stuck at {head} for {int(stuck // 60)} min ({seen}).")

    lag = head - applied
    r["finality"] = (lag > cfg["finality_lag_max"], LEVEL["finality"],
                     f"blocks are produced but not settled: settled height {applied} is {lag} blocks "
                     f"(~{lag * 30 // 60} min) behind head {head}. Transactions wait until it catches up. ({seen})")

    for o in ok:
        hb, sb = head - o["head"], applied - o["applied"]
        bad = hb > cfg["node_head_behind_max"] or sb > cfg["node_settle_behind_max"]
        r[f"node:{o['name']}"] = (bad, LEVEL["node"],
                                 f"{o['name']}: head {o['head']} ({hb} behind), settled {o['applied']} ({sb} behind the others).")

    hashes = extra.get("hashes", {})
    groups = {}
    for name, hh in hashes.items():
        groups.setdefault(hh, []).append(name)
    if len(hashes) >= 2:
        r["fork"] = (len(groups) > 1, LEVEL["fork"],
                     f"nodes disagree on the seal of block {extra['common']}: " +
                     "; ".join(f"{','.join(v)}={k[:12]}" for k, v in sorted(groups.items())))

    if "validators" in extra:
        sealed = extra["sealed"]
        most = max(len(s) for s in sealed)
        r["quorum"] = (most < extra["quorum"], LEVEL["quorum"],
                       f"only {most} of {len(extra['validators'])} validators sealed recent epochs; quorum is {extra['quorum']}.")
        known = {k[6:] for k in state.get("keys", {}) if k.startswith("voter:")}
        pat = cfg["voter_info_pattern"]
        for v in set(extra["validators"]) | known:
            missing = v in extra["validators"] and all(v not in s for s in sealed)
            lvl = "info" if pat and pat in v else LEVEL["voter"]
            r[f"voter:{v}"] = (missing, lvl, f"validator {clean(v, 24)} signed none of the last {len(sealed)} "
                                              f"epochs up to {extra['common']} (seen on {extra['voter_src']}).")
    return r


# ---------- remember and decide what to say ----------

def step(cfg, state, results, now):
    """Update per-key history; return the messages to send as (key, kind, level, text)."""
    keys = state.setdefault("keys", {})
    k_bad, k_of = cfg["fire_of"]
    out = []
    snoozed = now < state.get("snooze_until", 0)
    for key, (bad, level, text) in results.items():
        s = keys.setdefault(key, {"hist": [], "firing": False, "notified": False})
        s["hist"] = (s["hist"] + [bad])[-max(k_of, cfg["clear_after"]):]
        if bad:
            s["text"], s["level"] = text, level
        if not s["firing"] and sum(s["hist"][-k_of:]) >= k_bad:
            s.update(firing=True, since=now, notified=False)
        elif s["firing"] and len(s["hist"]) >= cfg["clear_after"] and not any(s["hist"][-cfg["clear_after"]:]):
            if s["notified"]:
                out.append((key, "RECOVERED", "info", f"{key} recovered after {int((now - s['since']) // 60)} min."))
            keys.pop(key)
            continue
        if s["firing"] and not snoozed:
            if not s["notified"]:
                out.append((key, "ALERT", s["level"], s["text"]))
            elif now - s.get("sent", now) >= cfg["remind_hours"] * 3600:
                out.append((key, "STILL BAD", s["level"], f"{s['text']} Bad since {int((now - s['since']) // 3600)} h."))
        if not s["firing"] and not any(s["hist"]):
            keys.pop(key)  # nothing to remember
    return out


def mark_sent(state, key, now):
    s = state["keys"].get(key)
    if s:
        s["notified"], s["sent"] = True, now


# ---------- channels ----------

def send_ferry(cfg, key, kind, level, text):
    exe = os.environ.get("FERRY_BIN", "ferry")
    state = {"ALERT": "failed", "STILL BAD": "failed", "RECOVERED": "done"}[kind]
    subprocess.run([exe, "notify", "send", "--source", "hone-watchdog", "--subject", f"hone {key}",
                    "--state", state, "--level", level, "--text", f"[HONE] {kind}: {text}"],
                   check=True, timeout=30, capture_output=True)


def send_webhook(cfg, key, kind, level, text):
    url = os.environ["WATCHDOG_WEBHOOK_URL"]
    body = json.dumps({"source": "hone-watchdog", "watcher": clean(cfg["name"]), "key": key, "kind": kind,
                       "level": level, "text": f"[HONE] {kind}: {text}"}).encode()
    req = urllib.request.Request(url, body, {"Content-Type": "application/json"})
    urllib.request.urlopen(req, timeout=15).read(1024)


def channels():
    ch = []
    if os.environ.get("WATCHDOG_FERRY", "1") == "1":
        ch.append(("ferry", send_ferry))
    if os.environ.get("WATCHDOG_WEBHOOK_URL"):
        ch.append(("webhook", send_webhook))
    return ch


def heartbeat(cfg):
    url = os.environ.get("HEARTBEAT_URL")
    if url:
        urllib.request.urlopen(url, timeout=10).read(1024)


# ---------- state file ----------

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


def log(msg):
    print(time.strftime("%Y-%m-%dT%H:%M:%SZ", time.gmtime()), msg, flush=True)


# ---------- main ----------

def run_once(cfg, state, now, dry, get, probe):
    obs, extra = observe(cfg, get, probe)
    results = judge(cfg, obs, extra, state, now)
    for o in obs:
        log(f"node {o['name']}: " + (f"head {o['head']} settled {o['applied']}" if o["ok"]
                                    else f"DOWN {o['err']} host_up={o.get('host_up')}"))
    msgs = step(cfg, state, results, now)
    for key, kind, level, text in msgs:
        line = f"{kind} [{level}] {key}: {text}"
        if dry:
            log("WOULD SEND " + line)
            mark_sent(state, key, now)
            continue
        sent = False
        for name, fn in channels():
            try:
                fn(cfg, key, kind, level, text)
                sent = True
            except Exception as e:
                log(f"channel {name} failed: {type(e).__name__}")
        log(("SENT " if sent else "UNSENT (retry next poll) ") + line)
        if sent:
            mark_sent(state, key, now)
    bad = sorted(k for k, s in state.get("keys", {}).items() if s.get("firing"))
    log("firing: " + (", ".join(bad) if bad else "none"))
    return results, bad


def main(argv=None):
    ap = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    ap.add_argument("--config", required=True)
    ap.add_argument("--dry-run", action="store_true", help="print alerts, send nothing, keep state in memory")
    ap.add_argument("--polls", type=int, default=1)
    ap.add_argument("--interval", type=float, default=60)
    ap.add_argument("--snooze", type=float, metavar="MIN", help="hold new alerts for MIN minutes (maintenance)")
    a = ap.parse_args(argv)
    with open(a.config, encoding="utf-8") as f:
        cfg = {**DEFAULTS, **json.load(f)}
    if not cfg["nodes"]:
        sys.exit("config has no nodes")
    if not os.path.isabs(cfg["state_file"]):
        cfg["state_file"] = os.path.join(os.path.dirname(os.path.abspath(a.config)), cfg["state_file"])
    state = {} if a.dry_run else load_state(cfg["state_file"])
    if a.snooze is not None:
        state["snooze_until"] = time.time() + a.snooze * 60
        save_state(cfg["state_file"], state)
        log(f"alerts held for {a.snooze:g} min")
        return 0
    get = lambda url: http_get(url, cfg["timeout_s"])
    rc = 0
    for i in range(a.polls):
        if i:
            time.sleep(a.interval)
        results, firing = run_once(cfg, state, time.time(), a.dry_run, get, tcp_open)
        if a.dry_run:
            continue
        try:
            save_state(cfg["state_file"], state)
        except OSError as e:
            log(f"cannot save state ({type(e).__name__}); no heartbeat this poll")
            rc = 2
            continue
        healthy = not firing and not results.get("watcher", (False,))[0]
        if healthy:
            try:
                heartbeat(cfg)
            except Exception as e:
                log(f"heartbeat failed: {type(e).__name__}")
    return rc


if __name__ == "__main__":
    sys.exit(main())
