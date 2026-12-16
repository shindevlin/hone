#!/usr/bin/env python3
"""Storage trial on a throwaway chain inside a box with no network (see run.sh).

Three real nodes plus simulated phones that speak the phone app's HTTP protocol. The rig plays
the proxy: it puts each phone's outside address in x-real-ip. Prints one line per window and
checks at the end. Usage: rig.py <hone-node> <dir> <windows>
"""
import base64, hashlib, http.server, json, os, random, subprocess, sys, threading, time, urllib.request
from cryptography.hazmat.primitives.asymmetric.ed25519 import Ed25519PrivateKey
from cryptography.hazmat.primitives.serialization import Encoding, PublicFormat

BIN, DIR, WINDOWS = sys.argv[1], sys.argv[2], int(sys.argv[3])
EPOCH_MS, WINDOW, GATE = 2000, 120, 373_200       # run.sh builds the node with the same two
START, CHAIN, HONE = 372_850, "storage-trial", 10**10
NODES = ["josh", "natoshisakamoto", "shindevlin"]
HOME = "8.8.10.1"
H = lambda b: hashlib.sha256(b).digest()
js = lambda o: json.dumps(o, separators=(",", ":"), ensure_ascii=False)

def call(port, path, body=None, ip=None):
    r = urllib.request.Request(f"http://127.0.0.1:{port}{path}", None if body is None else (body if isinstance(body, bytes) else js(body).encode()),
                               {"content-type": "application/json", **({"x-real-ip": ip} if ip else {})})
    try:
        with urllib.request.urlopen(r, timeout=20) as a: return a.read()
    except urllib.error.HTTPError as e: return e.read()
def J(*a, **k):
    try: return json.loads(call(*a, **k))
    except Exception as e: return {"error": repr(e)}

class Key:
    def __init__(s, name): s.k = Ed25519PrivateKey.from_private_bytes(H(("trial:" + name).encode()))
    pub = property(lambda s: s.k.public_key().public_bytes(Encoding.Raw, PublicFormat.Raw).hex())
    def sign(s, o): return s.k.sign(js(o).encode()).hex()

port = lambda n: 4300 + 10 * NODES.index(n)
def start(n, genesis=None, ts=None):
    d = f"{DIR}/{n}"; os.makedirs(d, exist_ok=True)
    env = dict(PATH="/usr/bin:/bin", HOME=d, TMPDIR=d, HONE_ACCOUNT=n, HONE_NODE_ID=n, HONE_DATA_DIR=d, HONE_CHAIN_ID=CHAIN,
        HONE_POSTING_KEY=H(("trial-node:" + n).encode()).hex(), HONE_API_PORT=str(port(n)), HONE_P2P_PORT=str(port(n) + 1), HONE_WS_PORT=str(port(n) + 2),
        HONE_ISOLATED="true", HONE_NO_DEFAULT_BOOTSTRAP="1", HONE_CLOCK="true", HONE_SIM="false", HONE_WORKER="false", HONE_MINER="false", HONE_SERVICE="false",
        HONE_SENSOR="false", HONE_UPNP="0", HONE_PROFILE="light", HONE_LOG_LEVEL="hone_node=info", HONE_BODY_FALLBACK="http://127.0.0.1:4299", HONE_THROTTLE_DISABLED="1",
        HONE_STORAGE=str(n != "josh").lower(), HONE_SYNC_PEERS=",".join(f"http://127.0.0.1:{port(m)}" for m in NODES if m != n),
        HONE_BOOTSTRAP_PEERS=",".join(f"/ip4/127.0.0.1/tcp/{port(m) + 1}" for m in NODES if m != n),
        HONE_CLIENT_IP_HEADER="x-real-ip", HONE_GENESIS_TIMESTAMP=str(ts or 1))
    if genesis: env["HONE_GENESIS_FILE"] = genesis
    mid = f"{DIR}/{n}.machine-id"   # three machines: a node refuses to share one with another account
    open(mid, "w").write(H(n.encode()).hex()[:32])
    env["TRIAL_MACHINE_ID"] = mid
    return subprocess.Popen([BIN], env=env, stdout=open(f"{d}/run.log", "ab"), stderr=subprocess.STDOUT, stdin=subprocess.DEVNULL, cwd=d)

class Phone:
    """What PhoneStorage.kt does, in short. `duty`: share of the hours it is on its charger."""
    def __init__(s, owner, ip, duty=1.0, cheat=None, at="natoshisakamoto"):
        s.owner, s.ip, s.duty, s.cheat, s.at = owner, ip, duty, cheat, at
        s.key = Key("phone:" + owner + ip + str(cheat)); s.node = f"{owner}@{s.key.pub}"
        s.disk, s.said, s.last, s.ok, s.no = {}, {}, None, 0, 0
    def send(s, i, cap, seg=0, idx=0, chunk="", path=(), seen=True):
        sn = [i["seen"]] if seen and i.get("seen") else []
        line = ";".join(",".join(str(x[k]) for k in ("observer", "node", "window", "tag", "sig")) for x in sn)
        m = dict(chain_id=CHAIN, type="STORAGE_PROOF", node_id=s.node, window=i["window"], cap_bytes=cap, segment=seg, index=idx,
                 data=H(f"{chunk}|{','.join(path)}|{line}".encode()).hex(), epoch=i["epoch"], signed_by=s.node)
        body = dict(node_id=s.node, window=i["window"], cap_bytes=cap, segment=seg, index=idx, chunk_b64=chunk, path=list(path), seen=sn,
                    epoch=i["epoch"], signed_by=s.node, signature=s.key.sign(m))
        return J(port(s.at), "/api/storage/proof", body, ip=s.ip)
    def tick(s, on):
        if not on: return
        i = J(port(s.at), f"/api/storage/useful/{s.node}", ip=s.ip)
        if not i.get("active") or i["stake"] < i["min_stake"]: return
        w = i["window"]
        if i["enrolled_cap_bytes"] is None:
            if s.last != ("join", w): s.last = ("join", w); s.said["join"] = s.send(i, 10**10)
            return
        if (not i["challenge"] or i["passed"]) and not i["noted"] and i["seen"] and s.cheat != "hide" and s.last != ("note", w):
            s.last = ("note", w); s.said["note"] = s.send(i, 10**10)
        for g in i["segments"] or []:
            if g["seg"] in s.disk: continue
            b = call(port(s.at), f"/api/storage/segment/{g['seg']}")
            if root(b) == g["root"] and (s.cheat != "half" or g["seg"] % 2): s.disk[g["seg"]] = b
        c = i["challenge"]
        if c and not i["passed"] and s.last != ("ans", w) and i["epochs_left"] > 8:
            b = s.disk.get(c["segment"])
            if s.cheat == "fake": b = None; ch, path = base64.b64encode(b"x" * 100).decode(), ["00" * 32] * max(0, (c["chunks"] - 1).bit_length())
            elif b: cs = chunks(b); ch, path = base64.b64encode(cs[c["index"]]).decode(), merkle(b, c["index"])
            else: return
            s.last = ("ans", w); s.said["answer"] = s.send(i, 10**10, c["segment"], c["index"], ch, path, seen=s.cheat != "hide")

def chunks(b): return [l[i:i + 1024] for l in b.splitlines(True) for i in range(0, len(l), 1024)]
def levels(b):
    v = [[H(b"leaf:" + i.to_bytes(8, "big") + b"=" + c) for i, c in enumerate(chunks(b))]]
    while len(v[-1]) > 1: c = v[-1]; v.append([H(b"node:" + c[i] + c[min(i + 1, len(c) - 1)]) for i in range(0, len(c), 2)])
    return v
def root(b):
    try: return levels(b)[-1][0].hex()
    except Exception: return ""
def merkle(b, i):
    o = []
    for l in levels(b)[:-1]: o.append((l[i ^ 1] if (i ^ 1) < len(l) else l[i]).hex()); i //= 2
    return o

class Public(http.server.BaseHTTPRequestHandler):
    """Stands in for honemesh.net: passes calls from the nodes' own home on, as seen from outside."""
    def do_GET(s):
        b = call(port("natoshisakamoto"), s.path, ip=HOME)
        s.send_response(200); s.send_header("content-length", str(len(b))); s.end_headers(); s.wfile.write(b)
    log_message = lambda *a: None
srv = http.server.ThreadingHTTPServer(("127.0.0.1", 4299), Public)
threading.Thread(target=srv.serve_forever, daemon=True).start()

# ── Start ─────────────────────────────────────────────────────────────────────
random.seed(1216)
keys = {}
for n in NODES:   # a node makes its own keys from the trial seed; read the public ones back
    p = start(n); 
    for _ in range(60):
        time.sleep(1); a = J(port(n), f"/api/account/{n}")
        if a.get("keys"): keys[n] = a["keys"]; break
    p.terminate(); p.wait(); subprocess.run(["rm", "-rf", f"{DIR}/{n}"])
    assert n in keys, f"{n} did not start, see its run.log"
phones = [Phone("pixel", HOME), Phone("moto", HOME), Phone("ann", "9.9.1.1"), Phone("bob", "9.9.2.1"), Phone("night", "9.9.3.1", duty=0.35),
          Phone("half", "9.9.4.1", cheat="half"), Phone("fake", "9.9.5.1", cheat="fake"), Phone("idle", "9.9.6.1", duty=0)]
phones += [Phone(f"farm{i}", "9.9.7.1") for i in range(6)]               # six accounts, one connection
phones += [Phone(f"hide{i}", "9.9.8.1", cheat="hide") for i in range(3)]  # same, refusing to show it
ann2 = Phone("ann", "9.9.1.2"); phones.append(ann2)                      # ann's second phone
owners = {p.owner: Key("owner:" + p.owner) for p in phones if p.owner not in NODES}
gen = {"accounts": {**{n: {"keys": keys[n], "balance": 1000 * HONE} for n in NODES},
                    **{o: {"keys": {r: k.pub for r in ("owner", "active", "posting")}, "balance": 100 * HONE} for o, k in owners.items()}}}
json.dump(gen, open(f"{DIR}/genesis.json", "w"))
ts = int(time.time() * 1000) - START * EPOCH_MS
procs = {n: start(n, f"{DIR}/genesis.json", ts) for n in NODES}
st = lambda n: J(port(n), "/api/storage/useful/x")
epoch = lambda: (int(time.time() * 1000) - ts) // EPOCH_MS
say = lambda *a: print(*a, flush=True)
say("started, epoch", epoch())
while epoch() < GATE + 2: time.sleep(2)
say("gate passed:", {n: (st(n).get("active"), st(n).get("window")) for n in NODES})
nonce = {}
def stake(staker, node, key=None):
    nonce[staker] = nonce.get(staker, J(port("josh"), f"/api/account/{staker}").get("nonce", 0)) + 1
    b = dict(node=node, role="storage", staker=staker, amount=20 * HONE, nonce=nonce[staker])
    return J(port("josh"), "/api/node/role/stake", dict(b, epoch=epoch(), signed_by=staker,
             signature=key.sign(dict(chain_id=CHAIN, type="NODE_ROLE_STAKE", **b))))
for p in phones:
    if p.owner in owners: r = stake(p.owner, p.node, owners[p.owner]); assert r.get("accepted"), r
for n in NODES: say(n, "stake", J(port(n), "/api/node/role/self-stake", dict(stakes=[dict(role="storage", amount=20 * HONE)])))

# ── Run ───────────────────────────────────────────────────────────────────────
first, shown, on = GATE // WINDOW + 1, 0, {}
restart_at, restarted, balances = first + WINDOWS // 2, False, {}
while True:
    w = epoch() // WINDOW
    if w not in on: on[w] = {p.node: random.random() < p.duty for p in phones}
    for p in phones:
        try: p.tick(on[w][p.node])
        except Exception as e: say("rig:", p.owner, repr(e))
    if w >= restart_at and not restarted:
        restarted = True; procs["shindevlin"].kill(); procs["shindevlin"].wait(); time.sleep(40)   # 20 epochs dark
        procs["shindevlin"] = start("shindevlin", f"{DIR}/genesis.json", ts); say("killed and restarted shindevlin")
    if w > shown:
        shown = w; s = [st(n) for n in NODES]
        say(f"window {w - first}: applied windows {[x.get('window') for x in s]} groups", {p.owner: (J(port('josh'), f'/api/storage/useful/{p.node}').get('group')) for p in phones})
        for p in phones:
            if p.cheat or p.duty < 1: say("   ", p.owner, p.said)
        balances[w] = {a: J(port("josh"), f"/api/balance/{a}") for a in [*NODES, *owners]}
    if w >= first + WINDOWS: break
    time.sleep(3)
json.dump(balances, open(f"{DIR}/balances.json", "w"))
roots = {n: J(port(n), "/api/chain/state_root") for n in NODES}
for _ in range(60):   # read again until all three are asked about the same epoch
    if len({r.get("epoch") for r in roots.values()}) == 1: break
    time.sleep(0.3); roots = {n: J(port(n), "/api/chain/state_root") for n in NODES}
say("state roots", js(roots))
say("end", json.dumps({n: J(port(n), "/api/storage/useful/x").get("window") for n in NODES}))
for p in procs.values(): p.terminate()
