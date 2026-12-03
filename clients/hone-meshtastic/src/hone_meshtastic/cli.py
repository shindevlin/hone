"""hone-meshtastic command line: detect, keygen, setup, enroll, status, run, test, join, hooks."""

from __future__ import annotations

import argparse
import json
import logging
import os
import signal
import sys
import threading
import time
from pathlib import Path
from typing import Any, Dict, Optional

from . import __version__, readers, wire
from .chain import NodeClient, Spool, classify
from .channel import ChannelError, ensure_channel
from .core import Core, CoreConfig, Registry
from .ports import detect_ports
from .readers import mesh

log = logging.getLogger("hone-meshtastic")


def default_data_dir() -> Path:
    env = os.environ.get("HONE_MESH_DATA")
    return Path(env) if env else Path.home() / ".hone-meshtastic"


def key_path(args: argparse.Namespace) -> Path:
    return Path(args.key_file) if args.key_file else Path(args.data_dir) / "bridge.key"


def resolve_chain_id(args: argparse.Namespace, client: NodeClient) -> str:
    if args.chain_id:
        return args.chain_id
    try:
        cid = client.chain_id()
    except Exception as e:  # noqa: BLE001 - node may be down at startup
        log.warning("could not ask the node for its chain id (%s)", e)
        cid = None
    if not cid:
        sys.exit("cannot tell which chain the node is on; pass --chain-id hone or hone-testnet")
    return cid


def need_owner(args: argparse.Namespace, client: Optional[NodeClient] = None) -> str:
    """--owner, else the account of the hone-node we submit to."""
    if args.owner:
        return args.owner
    try:
        acct = client.account() if client else None
    except Exception:  # noqa: BLE001
        acct = None
    if not acct:
        sys.exit("--owner (or HONE_MESH_OWNER) is required; the node did not report its account")
    log.info("owner not given; using the node's account %s", acct)
    return acct


def load_signer(args: argparse.Namespace):
    from .signer import Signer
    p = key_path(args)
    if not p.exists() and getattr(args, "dry_run", False):
        # dry run sends nothing, so a throwaway in-memory key is enough to show the commits
        from cryptography.hazmat.primitives.asymmetric.ed25519 import Ed25519PrivateKey
        log.info("dry run without a bridge key: signing with a throwaway key")
        return Signer(Ed25519PrivateKey.generate())
    if not p.exists():
        sys.exit(f"no bridge key at {p}; run: hone-meshtastic keygen")
    return Signer.from_file(p)


def first_target(args: argparse.Namespace):
    if getattr(args, "mesh_host", None):
        return mesh.parse_target(args.mesh_host.split(",")[0])
    return ("serial", args.port, 0)


# ── commands ─────────────────────────────────────────────────────────────

def cmd_detect(args: argparse.Namespace) -> int:
    ports = detect_ports()
    if not ports:
        print("No Meshtastic radio found. Plug one in over USB (a data cable, not charge-only).")
        return 1
    for p in ports:
        print(f"{p.device}\t{p.reason}\t{p.description}")
    return 0


def cmd_keygen(args: argparse.Namespace) -> int:
    from .signer import Signer
    p = key_path(args)
    if p.exists():
        print(f"Key already exists at {p}")
        print("public key:", Signer.from_file(p).public_key_hex)
        return 0
    s = Signer.generate(p)
    print(f"New bridge key written to {p} (keep it private; it never leaves this machine)")
    print("public key:", s.public_key_hex)
    return 0


def cmd_setup(args: argparse.Namespace) -> int:
    """Key, plus the hone channel on one board. This changes the board's settings."""
    cmd_keygen(args)
    target = first_target(args)
    try:
        iface = mesh.open_interface(*target)
    except Exception as e:  # noqa: BLE001
        print(f"No radio reachable ({e}); the key is ready, run setup again with a radio.")
        return 1
    try:
        idx, what = ensure_channel(iface.localNode, args.channel, args.psk, dry_run=args.dry_run)
        me = iface.getMyNodeInfo() or {}
        user = me.get("user", {})
        print(f"Channel '{args.channel}' at slot {idx}: {what}")
        print(f"This radio: {user.get('id', '?')} ({user.get('longName', '?')}, "
              f"{user.get('hwModel', '?')})")
    except ChannelError as e:
        print("Channel setup failed:", e)
        return 1
    finally:
        iface.close()
    return 0


def _submit(client: NodeClient, path: str, body: Dict[str, Any]) -> bool:
    status, resp = client.post(path, body)
    verdict = classify(status, resp)
    print(f"  {path}: {verdict} (HTTP {status}) {json.dumps(resp)[:300]}")
    return verdict == "accepted"


def cmd_enroll(args: argparse.Namespace) -> int:
    """Register a sensor to the owner and enroll this bridge's key for it.

    Both entries must be signed by the owner's posting key. Without --owner-key-file
    (or the two --*-sig values) it writes the messages to sign and stops.
    """
    signer = load_signer(args)
    client = NodeClient(args.node_url)
    chain_id = resolve_chain_id(args, client)
    owner = need_owner(args, client)
    if args.sensor:
        name, kind, stype = args.sensor, args.sensor, args.type or "sensor"
    elif args.node and args.kind:
        name, kind, stype = mesh.sensor_name(args.node, args.kind), args.kind, mesh.REGISTER_TYPES[args.kind]
    else:
        sys.exit("give --node and --kind for a mesh sensor, or --sensor NAME --type TYPE")
    sid = f"{owner}/{name}"
    pub = signer.public_key_hex
    reg_msg = wire.sensor_register_message(chain_id, sid, owner, stype, None)
    key_msg = wire.sensor_key_register_message(chain_id, sid, owner, pub)

    reg_sig, key_sig = args.register_sig, args.key_sig
    if args.owner_key_file:
        from .signer import Signer
        owner_signer = Signer.from_file(Path(args.owner_key_file))
        reg_sig, key_sig = owner_signer.sign_hex(reg_msg), owner_signer.sign_hex(key_msg)

    if not (reg_sig and key_sig):
        req_dir = Path(args.data_dir) / "to-sign"
        req_dir.mkdir(parents=True, exist_ok=True)
        req = {"sensor_id": sid, "owner": owner, "chain_id": chain_id, "sensor_type": stype,
               "device_pubkey": pub, "messages": {"register": reg_msg, "key_register": key_msg}}
        out = req_dir / (name.replace("/", "_") + ".json")
        out.write_text(json.dumps(req, indent=2))
        print(f"Sensor {sid} (chain {chain_id}). Sign these two messages with {owner}'s "
              "posting key, exactly as shown (UTF-8, no trailing newline):\n")
        print("1) register:\n" + reg_msg + "\n")
        print("2) enroll this bridge's key:\n" + key_msg + "\n")
        print(f"(also saved to {out})")
        print("Then run enroll again with --register-sig <hex> --key-sig <hex>")
        return 2

    meta = {"source": "hone-meshtastic", "kind": kind, "bridge": f"hone-meshtastic {__version__}"}
    if args.node:
        meta["mesh_node"] = "!" + mesh.node_hex(args.node)
    print(f"Enrolling {sid}:")
    ok_reg = _submit(client, "/api/sensor/register",
                     wire.register_body(sid, owner, stype, reg_sig, None, meta))
    ok_key = _submit(client, "/api/sensor/key-register",
                     wire.key_register_body(sid, owner, pub, key_sig))
    if not ok_key:
        print("Not enrolled.")
        return 1
    Registry(Path(args.data_dir)).add(sid, kind, pub)
    moved = Spool(Path(args.data_dir)).release(sid)
    print(f"Enrolled; {moved} held commits released to the send queue. "
          "It counts once sealed in an epoch.")
    if not ok_reg:
        print("Note: the register entry was not accepted (it may already exist).")
    return 0


def cmd_status(args: argparse.Namespace) -> int:
    reg = Registry(Path(args.data_dir))
    spool = Spool(Path(args.data_dir))
    held: Dict[str, int] = {}
    for item in spool.held():
        sid = item["body"].get("sensor_id", "?")
        held[sid] = held.get(sid, 0) + 1
    print(f"data dir: {args.data_dir}")
    print(f"bridge key: {'present' if key_path(args).exists() else 'missing'}")
    print(f"enrolled sensors: {len(reg.sensors)}")
    for sid, rec in sorted(reg.sensors.items()):
        print(f"  {sid}  ({rec['kind']})")
    print(f"commits waiting for the node: {len(spool)}")
    print(f"commits held until enrollment: {sum(held.values())}")
    for sid, n in sorted(held.items()):
        print(f"  {sid}: {n}")
    return 0


def cmd_run(args: argparse.Namespace) -> int:
    signer = load_signer(args)
    client = NodeClient(args.node_url)
    chain_id = resolve_chain_id(args, client)
    owner = need_owner(args, client)
    data_dir = Path(args.data_dir)
    spool = Spool(data_dir)

    def send(path: str, body: Dict[str, Any]) -> None:
        if args.dry_run:
            log.info("DRY RUN would send %s %s", path, json.dumps(body))
        else:
            spool.add(path, body)

    def hold(path: str, body: Dict[str, Any]) -> None:
        if args.dry_run:
            log.info("DRY RUN would hold (not enrolled) %s", body["sensor_id"])
        else:
            spool.hold(path, body)

    core = Core(CoreConfig(owner=owner, chain_id=chain_id, data_dir=data_dir,
                           gateway_account=args.gateway or owner),
                signer, Registry(data_dir), send, hold)
    stop = threading.Event()
    for s in (signal.SIGINT, signal.SIGTERM):
        try:
            signal.signal(s, lambda *_: stop.set())
        except (ValueError, OSError):
            pass

    names = [n.strip() for n in args.readers.split(",") if n.strip()]
    threads = []
    for n in names:
        mod = readers.load(n)
        t = threading.Thread(target=mod.run, args=(core, stop, args), name=f"reader-{n}",
                             daemon=True)
        t.start()
        threads.append(t)
    log.info("hone-meshtastic %s: owner=%s chain=%s node=%s readers=%s%s", __version__, owner,
             chain_id, args.node_url, ",".join(names), " (dry run)" if args.dry_run else "")

    next_flush = time.time() + args.interval
    while not stop.is_set():
        stop.wait(1)
        if time.time() >= next_flush:
            core.flush()
            if not args.dry_run and len(spool):
                spool.flush(client)
            log.info("stats %s; waiting for node: %d", core.stats, len(spool))
            next_flush = time.time() + args.interval
    core.flush()
    if not args.dry_run and len(spool):
        spool.flush(client)
    for t in threads:
        t.join(timeout=15)
    log.info("stopped; %d commits still waiting for the node (kept on disk)", len(spool))
    return 0


def cmd_test(args: argparse.Namespace) -> int:
    """Mesh test from one board: a text message with delivery receipt, then a traceroute.

    This transmits on the mesh. Primary channel by default, so it works between
    boards that don't have the hone channel yet.
    """
    target = first_target(args)
    iface = mesh.open_interface(*target)
    result: Dict[str, Any] = {"from": None, "to": args.to, "at": int(time.time())}
    try:
        my = iface.myInfo.my_node_num if iface.myInfo else None
        result["from"] = "!%08x" % my if my is not None else None
        ack = {"ok": None}

        def on_ack(packet):
            routing = (packet.get("decoded") or {}).get("routing") or {}
            reason = routing.get("errorReason", "NONE")
            implicit = reason == "NONE" and packet.get("from") == my
            # Only an ACK from the destination proves delivery; an implicit ACK means a
            # neighbour rebroadcast it.
            ack.update({"ok": reason == "NONE" and not implicit, "by": packet.get("fromId"),
                        "reason": "implicit ack only (rebroadcast heard)" if implicit else reason})
            a = iface._acknowledgment
            if reason != "NONE":
                a.receivedNak = True
            elif implicit:
                a.receivedImplAck = True
            else:
                a.receivedAck = True

        text = args.text or f"hone mesh test {time.strftime('%Y-%m-%d %H:%M:%SZ', time.gmtime())}"
        t0 = time.time()
        iface.sendText(text, destinationId=args.to, wantAck=True, onResponse=on_ack,
                       channelIndex=args.channel_index)
        try:
            iface.waitForAckNak()
        except Exception as e:  # noqa: BLE001
            ack.setdefault("reason", str(e))
        result["message"] = {"text": text, "delivered": bool(ack["ok"]),
                             "reason": ack.get("reason"), "ack_from": ack.get("by"),
                             "seconds": round(time.time() - t0, 1)}
        route: Dict[str, Any] = {}
        original = iface.onResponseTraceRoute

        def on_route(packet):
            d = (packet.get("decoded") or {}).get("traceroute") or {}
            route.update({k: d.get(k) for k in ("route", "snrTowards", "routeBack", "snrBack")})
            route["ok"] = True
            original(packet)

        iface.onResponseTraceRoute = on_route
        try:
            iface.sendTraceRoute(args.to, hopLimit=args.hop_limit, channelIndex=args.channel_index)
        except Exception as e:  # noqa: BLE001
            route.update({"ok": False, "error": str(e)})
        result["traceroute"] = route or {"ok": False, "error": "no answer"}
        node = (iface.nodes or {}).get(args.to) or {}
        result["peer"] = {k: node.get(k) for k in ("snr", "hopsAway", "lastHeard")}
    finally:
        iface.close()
    print(json.dumps(result, indent=2))
    return 0 if result["message"]["delivered"] and result["traceroute"].get("ok") else 1


def cmd_join(args: argparse.Namespace) -> int:
    """Self-serve enrollment for people outside the Hone team (see join.py)."""
    from . import join
    client = NodeClient(args.node_url)
    try:
        if args.join_cmd == "request":
            from .signer import Signer
            p = key_path(args)
            signer = Signer.from_file(p) if p.exists() else Signer.generate(p)
            chain_id = resolve_chain_id(args, client)
            from .hooks.cli import join_extras, join_radio_targets
            data_dir = Path(args.data_dir)
            radios = ",".join(join_radio_targets(data_dir))
            if args.mesh_host or radios:
                targets = mesh.expand_targets(args.mesh_host or radios, args.port)
            elif (data_dir / "sources.json").exists():
                targets = []  # the owner chose sources with hooks and turned no radio on
            else:
                targets = mesh.expand_targets("serial:all", args.port)
            owner = (args.owner or "").strip().lower()
            extras = join_extras(data_dir, owner) if owner else []
            return join.cmd_request(args, signer, client, chain_id, targets,
                                    extra_sensors=extras)
        return join.cmd_finish(args, client)
    except join.JoinError as e:
        print("Stopped:", e)
        return 1


def cmd_hooks(args: argparse.Namespace) -> int:
    """Local programs Hone can record (see hooks/): scan, list, on, off, add."""
    from .hooks.cli import cmd_hooks as run_hooks
    return run_hooks(args)


def build_parser() -> argparse.ArgumentParser:
    p = argparse.ArgumentParser(prog="hone-meshtastic",
                                description="Record what Meshtastic radios (and other readers) "
                                            "see on the HONE chain.")
    p.add_argument("--version", action="version", version=__version__)
    p.add_argument("--data-dir", default=str(default_data_dir()))
    p.add_argument("--key-file", default=os.environ.get("HONE_MESH_KEY_FILE"))
    p.add_argument("--node-url", default=os.environ.get("HONE_NODE_URL", "http://127.0.0.1:4242"))
    p.add_argument("--chain-id", default=os.environ.get("HONE_CHAIN_ID"))
    p.add_argument("--owner", default=os.environ.get("HONE_MESH_OWNER") or os.environ.get("HONE_MINER"))
    p.add_argument("-v", "--verbose", action="store_true")
    sub = p.add_subparsers(dest="cmd", required=True)
    sub.add_parser("detect", help="list radios found on USB")
    sub.add_parser("keygen", help="create this host's Ed25519 bridge key")
    s = sub.add_parser("setup", help="create the key and add the hone channel to a board")
    mesh.add_args(s.add_argument_group("mesh"))
    s.add_argument("--dry-run", action="store_true")
    e = sub.add_parser("enroll", help="register a sensor and enroll this bridge's key for it")
    e.add_argument("--node", help="mesh node id, like !ba0a157b")
    e.add_argument("--kind", choices=mesh.KINDS)
    e.add_argument("--sensor", help="non-mesh sensor name, like grouchly-gps")
    e.add_argument("--type", help="register type for --sensor, like gps or sdr")
    e.add_argument("--owner-key-file", help="owner posting key seed (hex); else print to sign")
    e.add_argument("--register-sig")
    e.add_argument("--key-sig")
    sub.add_parser("status", help="key, enrolled sensors, waiting and held commits")
    r = sub.add_parser("run", help="run the recorder")
    r.add_argument("--readers", default=os.environ.get("HONE_READERS", "mesh"),
                   help=f"comma-separated, from {', '.join(readers.AVAILABLE)} (default mesh)")
    r.add_argument("--dry-run", action="store_true", help="log commits instead of sending them")
    r.add_argument("--interval", type=int, default=int(os.environ.get("HONE_MESH_INTERVAL", "300")),
                   help="seconds per batch and commit, per sensor (default 300)")
    r.add_argument("--gateway", default=os.environ.get("HONE_MESH_GATEWAY"),
                   help="account credited as gateway for relayed packets (default: owner)")
    for name in readers.AVAILABLE:
        try:
            readers.load(name).add_args(r.add_argument_group(name))
        except ImportError:
            pass
    j = sub.add_parser("join", help="enroll your radios to your own Hone account (owner signs "
                                    "on the join page; no keys come here)")
    jsub = j.add_subparsers(dest="join_cmd", required=True)
    jr = jsub.add_parser("request", help="find the radios and print a request code to sign")
    mesh.add_args(jr.add_argument_group("mesh"))
    jr.add_argument("--also", action="append", default=[],
                    help="another node of yours heard over the mesh, as !id[:kinds] "
                         "(default kinds device,position); repeatable")
    jf = jsub.add_parser("finish", help="check the signatures code and enroll")
    jf.add_argument("code", nargs="*",
                    help="the HONE-JOIN-SIGS code (leave it out to be asked for it)")
    from .hooks.cli import add_parser as add_hooks_parser
    add_hooks_parser(sub)
    t = sub.add_parser("test", help="mesh test: message with delivery receipt, then traceroute")
    mesh.add_args(t.add_argument_group("mesh"))
    t.add_argument("--to", required=True, help="destination node id, like !ba0a157b")
    t.add_argument("--text")
    t.add_argument("--channel-index", type=int, default=0)
    t.add_argument("--hop-limit", type=int, default=3)
    return p


def main(argv=None) -> int:
    args = build_parser().parse_args(argv)
    logging.basicConfig(level=logging.DEBUG if args.verbose else logging.INFO,
                        format="%(asctime)s [hone-meshtastic] %(levelname)s %(threadName)s %(message)s")
    return {"detect": cmd_detect, "keygen": cmd_keygen, "setup": cmd_setup,
            "enroll": cmd_enroll, "status": cmd_status, "run": cmd_run,
            "test": cmd_test, "join": cmd_join, "hooks": cmd_hooks}[args.cmd](args)


if __name__ == "__main__":
    sys.exit(main())
