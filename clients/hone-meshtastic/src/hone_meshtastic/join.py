"""Join Hone with your own Meshtastic radios: `join request` and `join finish`.

Made for people outside the Hone team (a Raspberry Pi and a stock Meshtastic node or
two). The owner's keys never touch this machine:

1. `join request` finds the radios, makes this machine's bridge key, asks the chain
   whether the account exists, and prints a request code.
2. The owner pastes that code into the Hone join page (join.html, works offline),
   signs there with their own posting key (or makes a new account there), and gets a
   signatures code back.
3. `join finish <code>` checks every signature here first, then submits: the new
   account if there is one, each sensor's SENSOR_REGISTER, then SENSOR_KEY_REGISTER,
   waiting for each step to be sealed before the next. Readings recorded before this
   (held on disk) are released to the chain.

The page rebuilds every message itself from the request's fields and only ever signs
ACCOUNT_CREATE, SENSOR_REGISTER and SENSOR_KEY_REGISTER, so a request code can never
get the owner to sign anything else. The bridge only learns signatures.
"""

from __future__ import annotations

import base64
import hashlib
import json
import os
import re
import sys
import time
import urllib.parse
from pathlib import Path
from typing import Any, Callable, Dict, List, Optional, Tuple

from . import wire
from .chain import NodeClient, Spool, classify
from .core import Registry

REQ_PREFIX = "HONE-JOIN-REQ"
SIG_PREFIX = "HONE-JOIN-SIGS"
VERSION = 1
PUBLIC_NODE_URL = "https://honemesh.net/chain"
ROLES = ("owner", "active", "posting", "memo")

ACCOUNT_RE = re.compile(r"^[a-z][a-z0-9-]{2,31}$")
HEX64 = re.compile(r"^[0-9a-f]{64}$")
HEX128 = re.compile(r"^[0-9a-f]{128}$")
# Sensors from hooks (gpsd, rnsd, ...): <owner>/hook-<adapter>-<6 hex>
HOOK_SENSOR_RE = re.compile(r"^([a-z][a-z0-9-]{2,31})/hook-([a-z][a-z0-9]{1,23})-([0-9a-f]{6})$")
SENSOR_TYPE_RE = re.compile(r"^[a-z][a-z_]{1,23}$")


class JoinError(Exception):
    pass


# ── codes ────────────────────────────────────────────────────────────────

def encode_code(prefix: str, obj: Dict[str, Any]) -> str:
    raw = json.dumps(obj, separators=(",", ":"), sort_keys=True).encode()
    return prefix + " " + base64.urlsafe_b64encode(raw).decode().rstrip("=")


def decode_code(prefix: str, text: str) -> Dict[str, Any]:
    t = "".join((text or "").split())  # pasted codes often wrap across lines
    if not t.startswith(prefix):
        raise JoinError(f"that is not a {prefix} code")
    body = t[len(prefix):]
    try:
        raw = base64.urlsafe_b64decode(body + "=" * (-len(body) % 4))
        obj = json.loads(raw)
    except (ValueError, TypeError) as e:
        raise JoinError(f"the {prefix} code is damaged ({e}); copy all of it") from None
    if not isinstance(obj, dict) or obj.get("v") != VERSION:
        raise JoinError(f"unsupported {prefix} version")
    return obj


def request_id(req_code: str) -> str:
    return hashlib.sha256("".join(req_code.split()).encode()).hexdigest()[:16]


def account_create_message(chain_id: str, account: str, keys: Dict[str, str]) -> str:
    """Matches canonical_signing_message for AccountCreate in rust/hone-node/src/tx.rs."""
    return json.dumps({"chain_id": chain_id, "type": "ACCOUNT_CREATE", "account": account,
                       "keys": dict(sorted(keys.items())), "chain_proofs": [],
                       "funded_by": None}, separators=(",", ":"), ensure_ascii=False)


def check_account_name(name: str) -> None:
    if not ACCOUNT_RE.match(name or ""):
        raise JoinError("account names are 3 to 32 characters: lowercase letters, digits and "
                        "dashes, starting with a letter")


# ── chain lookups ────────────────────────────────────────────────────────

def lookup_account(client: NodeClient, account: str) -> Tuple[bool, Optional[str]]:
    """(exists, posting public key or None)."""
    status, body = client.get("/api/account/" + urllib.parse.quote(account, safe=""))
    if status == 404:
        return False, None
    if status != 200 or not isinstance(body, dict):
        raise JoinError(f"could not look up account {account} (HTTP {status})")
    keys = body.get("keys") or {}
    posting = keys.get("posting") if isinstance(keys, dict) else None
    return True, (posting.lower() if isinstance(posting, str) and posting else None)


def wait_committed(client: NodeClient, entry_hash: str, what: str, timeout: float = 240,
                   poll: float = 6, sleep: Callable[[float], None] = time.sleep,
                   say: Callable[[str], None] = print) -> None:
    """Block until the chain seals the entry; raise if it is rejected or never shows up."""
    deadline = time.time() + timeout
    last = None
    while True:
        status, body = client.get(f"/api/entry/{entry_hash}/status")
        st = body.get("status") if isinstance(body, dict) else None
        if st == "committed":
            say(f"  {what}: sealed on chain")
            return
        if st == "rejected":
            raise JoinError(f"{what} was rejected by the chain: "
                            f"{body.get('error') or body.get('reason') or body}")
        if st != last:
            say(f"  {what}: {st or 'waiting'} (the chain seals every 30 seconds)")
            last = st
        if time.time() >= deadline:
            raise JoinError(f"{what} was not sealed within {int(timeout)}s; run "
                            "`hone-meshtastic join finish` again with the same code later")
        sleep(poll)


# ── the request ──────────────────────────────────────────────────────────

def build_request(*, chain_id: str, owner: str, node_url: str, bridge_pubkey: str,
                  account_exists: bool, posting_pub: Optional[str],
                  sensors: List[Dict[str, Any]]) -> Dict[str, Any]:
    check_account_name(owner)
    if not HEX64.match(bridge_pubkey):
        raise JoinError("bad bridge public key")
    if account_exists and not (posting_pub and HEX64.match(posting_pub)):
        raise JoinError(f"account {owner} exists but has no posting key on chain; set one "
                        "in the Hone app first")
    if not sensors:
        raise JoinError("no sensors to enroll: no radio or source was found")
    return {"v": VERSION, "chain_id": chain_id, "owner": owner, "node_url": node_url,
            "bridge_pubkey": bridge_pubkey,
            "account": {"exists": bool(account_exists),
                        "posting_pub": posting_pub if account_exists else None},
            "sensors": sensors}


def mesh_sensors(owner: str, boards: List[Dict[str, Any]],
                 extra: List[Tuple[str, str]]) -> List[Dict[str, Any]]:
    """Each attached board's `heard` sensor, plus extra (node id, kind) pairs."""
    from .readers import mesh
    out: List[Dict[str, Any]] = []
    seen = set()

    def add(node: str, kind: str, label: str) -> None:
        sid = f"{owner}/{mesh.sensor_name(node, kind)}"
        if sid in seen:
            return
        seen.add(sid)
        out.append({"sensor_id": sid, "sensor_type": mesh.REGISTER_TYPES[kind],
                    "kind": kind, "node": "!" + mesh.node_hex(node), "label": label})

    for b in boards:
        add(b["board"], "heard", b.get("hw") or "radio")
    for node, kind in extra:
        if kind not in mesh.KINDS:
            raise JoinError(f"unknown kind {kind!r}; use one of {', '.join(mesh.KINDS)}")
        add(node, kind, "mesh node")
    return out


def parse_extra(values: List[str]) -> List[Tuple[str, str]]:
    """'!1a2b3c4d:device,position' -> [('!1a2b3c4d','device'), ('!1a2b3c4d','position')]."""
    pairs = []
    for v in values or []:
        node, _, kinds = v.partition(":")
        node = node.strip()
        if not re.match(r"^!?[0-9a-fA-F]{8}$", node):
            raise JoinError(f"{v!r}: a node id looks like !1a2b3c4d")
        for k in (kinds or "device,position").split(","):
            if k.strip():
                pairs.append((node if node.startswith("!") else "!" + node, k.strip()))
    return pairs


def probe_boards(targets: List[Tuple[str, Optional[str], int]],
                 say: Callable[[str], None] = print) -> List[Dict[str, Any]]:
    """Connect to each radio once and read its node id and hardware model."""
    from .readers import mesh
    boards = []
    for t in targets:
        label = f"{t[1]}:{t[2]}" if t[0] == "tcp" else f"{t[0]} {t[1]}"
        try:
            iface = mesh.open_interface(*t)
        except Exception as e:  # noqa: BLE001
            say(f"  {label}: no radio ({e})")
            continue
        try:
            num = iface.myInfo.my_node_num if iface.myInfo else None
            if num is None:
                say(f"  {label}: the radio did not report its node id")
                continue
            user = (iface.getMyNodeInfo() or {}).get("user", {})
            b = {"board": "!%08x" % num, "hw": str(user.get("hwModel") or ""),
                 "name": str(user.get("longName") or ""), "target": label}
            say(f"  {label}: {b['board']} {b['hw']} {b['name']}".rstrip())
            boards.append(b)
        finally:
            try:
                iface.close()
            except Exception:  # noqa: BLE001
                pass
    return boards


# ── checking a signatures code ───────────────────────────────────────────

def _verify(pub_hex: str, sig_hex: str, message: str) -> bool:
    from cryptography.exceptions import InvalidSignature
    from cryptography.hazmat.primitives.asymmetric.ed25519 import Ed25519PublicKey
    try:
        Ed25519PublicKey.from_public_bytes(bytes.fromhex(pub_hex)).verify(
            bytes.fromhex(sig_hex), message.encode("utf-8"))
        return True
    except (InvalidSignature, ValueError):
        return False


def check_signatures(req: Dict[str, Any], req_code: str, sigs: Dict[str, Any]) -> Dict[str, Any]:
    """Verify everything locally. Returns the plan: account create (or None) and per-sensor sigs."""
    if sigs.get("req") != request_id(req_code):
        raise JoinError("this signatures code was made for a different request; make a new "
                        "one from the request code this machine printed last")
    owner, chain_id = req["owner"], req["chain_id"]
    if sigs.get("owner") != owner:
        raise JoinError("the signatures are for a different account")
    acct = sigs.get("account_create")
    if req["account"]["exists"]:
        if acct:
            raise JoinError(f"account {owner} already exists; it cannot be created again")
        posting = req["account"]["posting_pub"]
    else:
        if not isinstance(acct, dict):
            raise JoinError(f"account {owner} does not exist yet and the code does not create it")
        keys = acct.get("keys") or {}
        if set(keys) != set(ROLES) or not all(HEX64.match(str(k)) for k in keys.values()):
            raise JoinError("the new account's keys are malformed")
        if not HEX128.match(str(acct.get("signature", ""))) or not _verify(
                keys["owner"], acct["signature"], account_create_message(chain_id, owner, keys)):
            raise JoinError("the new account's signature does not check out")
        posting = keys["posting"]
    out = {"account_create": acct if not req["account"]["exists"] else None, "sensors": []}
    given = sigs.get("sensors") or {}
    for s in req["sensors"]:
        sid = s["sensor_id"]
        pair = given.get(sid)
        if not isinstance(pair, dict):
            raise JoinError(f"no signatures for {sid}")
        reg = wire.sensor_register_message(chain_id, sid, owner, s["sensor_type"], None)
        key = wire.sensor_key_register_message(chain_id, sid, owner, req["bridge_pubkey"])
        for name, msg in (("register", reg), ("key_register", key)):
            sig = str(pair.get(name, ""))
            if not HEX128.match(sig) or not _verify(posting, sig, msg):
                raise JoinError(f"the {name} signature for {sid} does not match {owner}'s "
                                "posting key")
        out["sensors"].append({**s, "register_sig": pair["register"],
                               "key_sig": pair["key_register"]})
    return out


# ── submitting ───────────────────────────────────────────────────────────

def _post(client: NodeClient, path: str, body: Dict[str, Any], what: str,
          say: Callable[[str], None]) -> Optional[str]:
    status, resp = client.post(path, body)
    verdict = classify(status, resp)
    if verdict != "accepted":
        err = resp.get("error") if isinstance(resp, dict) else resp
        raise JoinError(f"{what}: the node did not take it (HTTP {status}): {err}")
    return resp.get("hash") if isinstance(resp, dict) else None


def submit(client: NodeClient, req: Dict[str, Any], plan: Dict[str, Any], data_dir: Path,
           wait: Callable[..., None] = wait_committed,
           say: Callable[[str], None] = print) -> int:
    owner = req["owner"]
    acct = plan["account_create"]
    if acct:
        exists, posting = lookup_account(client, owner)
        if exists and posting != acct["keys"]["posting"]:
            raise JoinError(f"someone else took the name {owner} meanwhile; pick another name "
                            "and start again with `join request`")
        if not exists:
            say(f"Creating account {owner}...")
            h = _post(client, "/api/account/create",
                      {"account": owner, "keys": acct["keys"], "chain_proofs": [],
                       "funded_by": None, "signature": acct["signature"]},
                      "account " + owner, say)
            if h:
                wait(client, h, "account " + owner)
    registry = Registry(data_dir)
    spool = Spool(data_dir)
    released = 0
    for s in plan["sensors"]:
        sid = s["sensor_id"]
        if sid in registry and registry.sensors[sid].get("device_pubkey") == req["bridge_pubkey"]:
            say(f"{sid}: already enrolled")
            continue
        say(f"Enrolling {sid}...")
        status, existing = client.get("/api/sensor/" + urllib.parse.quote(sid, safe=""))
        if not (status == 200 and isinstance(existing, dict) and existing.get("owner") == owner):
            meta = {"source": "hone-meshtastic join", "kind": s["kind"]}
            if s.get("node"):
                meta["mesh_node"] = s["node"]
            if s.get("hook"):
                meta["hook"] = s["hook"]
            try:
                h = _post(client, "/api/sensor/register",
                          wire.register_body(sid, owner, s["sensor_type"], s["register_sig"],
                                             None, meta),
                          sid + " register", say)
                if h:
                    wait(client, h, sid + " register")
            except JoinError as e:
                if "already" not in str(e).lower():
                    raise
                say(f"  {sid}: already registered")
        h = _post(client, "/api/sensor/key-register",
                  wire.key_register_body(sid, owner, req["bridge_pubkey"], s["key_sig"]),
                  sid + " key", say)
        if h:
            wait(client, h, sid + " key")
        registry.add(sid, s["kind"], req["bridge_pubkey"])
        released += spool.release(sid)
    say(f"Done. {len(plan['sensors'])} sensor(s) enrolled to {owner}; {released} readings "
        "recorded while waiting are now on their way to the chain.")
    return 0


# ── commands ─────────────────────────────────────────────────────────────

def request_path(data_dir: Path) -> Path:
    return Path(data_dir) / "to-sign" / "join-request.txt"


def hook_sensors(owner: str, extra: List[Dict[str, Any]]) -> List[Dict[str, Any]]:
    """Sensors for sources the owner turned on with `hooks on` (gpsd, rnsd, ...)."""
    out = []
    for s in extra or []:
        sid = str(s.get("sensor_id", ""))
        m = HOOK_SENSOR_RE.match(sid)
        if not m or m.group(1) != owner or not SENSOR_TYPE_RE.match(str(s.get("sensor_type", ""))):
            raise JoinError(f"unexpected hook sensor {sid!r}")
        out.append({"sensor_id": sid, "sensor_type": s["sensor_type"], "kind": s.get("kind"),
                    "hook": s.get("hook") or m.group(2), "label": s.get("label") or m.group(2)})
    return out


def cmd_request(args: Any, signer: Any, client: NodeClient, chain_id: str,
                targets: List[Tuple[str, Optional[str], int]],
                say: Callable[[str], None] = print,
                extra_sensors: Optional[List[Dict[str, Any]]] = None) -> int:
    owner = (args.owner or "").strip().lower()
    if not owner:
        sys.exit("give the Hone account these radios belong to: --owner <name> "
                 "(a new name is fine; the join page creates it)")
    check_account_name(owner)
    say("Looking for radios:")
    boards = probe_boards(targets, say)
    hooks = hook_sensors(owner, extra_sensors or [])
    if not boards and not args.also and not hooks:
        say("No radio answered. Check the USB cable (it must carry data) or the radio's "
            "WiFi address, then run this again.")
        return 1
    exists, posting = lookup_account(client, owner)
    say(f"Account {owner}: " + ("found on chain" if exists else
                                "not on chain yet (the join page will create it)"))
    sensors = mesh_sensors(owner, boards, parse_extra(args.also))
    have = {s["sensor_id"] for s in sensors}
    sensors += [h for h in hooks if h["sensor_id"] not in have]
    req = build_request(chain_id=chain_id, owner=owner, node_url=client.base_url,
                        bridge_pubkey=signer.public_key_hex, account_exists=exists,
                        posting_pub=posting, sensors=sensors)
    code = encode_code(REQ_PREFIX, req)
    p = request_path(Path(args.data_dir))
    p.parent.mkdir(parents=True, exist_ok=True)
    p.write_text(code + "\n")
    say("")
    say("Sensors to enroll:")
    for s in sensors:
        say(f"  {s['sensor_id']}  ({s['label']})")
    say("")
    say("Your request code (also saved in " + str(p) + "):")
    say("")
    say(code)
    say("")
    page = os.environ.get("HONE_JOIN_PAGE", "https://honemesh.net/join-node")
    say(f"Open the Hone join page ({page}), paste this code, and sign there with your own key.")
    say("Then run:  hone-join finish   (and paste the code it gives you back)")
    return 0


def cmd_finish(args: Any, client: NodeClient, say: Callable[[str], None] = print) -> int:
    p = request_path(Path(args.data_dir))
    if not p.exists():
        sys.exit("no join request on this machine; run `hone-meshtastic join request` first")
    req_code = p.read_text().strip()
    req = decode_code(REQ_PREFIX, req_code)
    if args.code and args.code != ["-"]:
        text = " ".join(args.code)
    elif sys.stdin.isatty():
        text = input("Paste the HONE-JOIN-SIGS code from the join page and press Enter: ")
    else:
        text = sys.stdin.read()
    sigs = decode_code(SIG_PREFIX, text)
    plan = check_signatures(req, req_code, sigs)
    say("All signatures check out against " + req["owner"] + "'s key.")
    if client.base_url.rstrip("/") != req["node_url"].rstrip("/"):
        say(f"Note: submitting to {client.base_url} (the request named {req['node_url']}).")
    return submit(client, req, plan, Path(args.data_dir), say=say)
