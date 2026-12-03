"""hone-meshtastic command line: detect, setup, keygen, enroll, run, status."""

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

from . import __version__, wire
from .bridge import KINDS, REGISTER_TYPES, Bridge, BridgeConfig, Registry, sensor_id_for
from .chain import NodeClient, Spool, classify
from .channel import DEFAULT_CHANNEL, DEFAULT_PSK, ChannelError, ensure_channel
from .ports import detect_ports

log = logging.getLogger("hone-meshtastic")


def default_data_dir() -> Path:
    env = os.environ.get("HONE_MESH_DATA")
    if env:
        return Path(env)
    return Path.home() / ".hone-meshtastic"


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


def pick_port(requested: str) -> Optional[str]:
    if requested and requested != "auto":
        return requested
    ports = detect_ports()
    return ports[0].device if ports else None


def open_radio(port: str):
    from meshtastic.serial_interface import SerialInterface
    return SerialInterface(devPath=port, timeout=60)


def load_signer(args: argparse.Namespace):
    from .signer import Signer
    p = key_path(args)
    if not p.exists():
        sys.exit(f"no bridge key at {p}; run: hone-meshtastic keygen")
    return Signer.from_file(p)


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
    cmd_keygen(args)
    port = pick_port(args.port)
    if not port:
        print("No Meshtastic radio found; key is ready, plug in a radio and run setup again.")
        return 1
    print(f"Radio on {port}; checking the '{args.channel}' channel...")
    iface = open_radio(port)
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
    """Register a mesh sensor to the owner and enroll this bridge's key for it.

    Both entries must be signed by the owner's posting key. Without --owner-key-file
    the messages are printed for the owner to sign elsewhere, then submitted with
    --register-sig and --key-sig.
    """
    signer = load_signer(args)
    client = NodeClient(args.node_url)
    chain_id = resolve_chain_id(args, client)
    owner = args.owner or sys.exit("--owner (or HONE_MESH_OWNER) is required")
    sid = sensor_id_for(owner, args.node, args.kind)
    stype = REGISTER_TYPES[args.kind]
    pub = signer.public_key_hex
    reg_msg = wire.sensor_register_message(chain_id, sid, owner, stype, None)
    key_msg = wire.sensor_key_register_message(chain_id, sid, owner, pub)

    reg_sig, key_sig = args.register_sig, args.key_sig
    if args.owner_key_file:
        from .signer import Signer
        owner_signer = Signer.from_file(Path(args.owner_key_file))
        reg_sig, key_sig = owner_signer.sign_hex(reg_msg), owner_signer.sign_hex(key_msg)

    if not (reg_sig and key_sig):
        print(f"Sensor {sid} (chain {chain_id}). Sign these two messages with {owner}'s "
              "posting key, exactly as shown (UTF-8, no trailing newline):\n")
        print("1) register:\n" + reg_msg + "\n")
        print("2) enroll this bridge's key:\n" + key_msg + "\n")
        print(f"Then run: hone-meshtastic enroll --node {args.node} --kind {args.kind} "
              "--register-sig <hex> --key-sig <hex>")
        return 2

    meta = {"source": "meshtastic", "mesh_node": "!" + args.node.lstrip("!").lower(),
            "kind": args.kind, "bridge": f"hone-meshtastic {__version__}"}
    print(f"Enrolling {sid}:")
    ok_reg = _submit(client, "/api/sensor/register",
                     wire.register_body(sid, owner, stype, reg_sig, None, meta))
    ok_key = _submit(client, "/api/sensor/key-register",
                     wire.key_register_body(sid, owner, pub, key_sig))
    if ok_key:
        Registry(Path(args.data_dir)).add(sid, args.node, args.kind, pub)
        print("Enrolled. The node has accepted it; it counts once sealed in an epoch.")
        if not ok_reg:
            print("Note: the register entry was not accepted (it may already exist).")
        return 0
    print("Not enrolled.")
    return 1


def cmd_status(args: argparse.Namespace) -> int:
    reg = Registry(Path(args.data_dir))
    spool = Spool(Path(args.data_dir))
    print(f"data dir: {args.data_dir}")
    print(f"bridge key: {'present' if key_path(args).exists() else 'missing'}")
    print(f"enrolled sensors: {len(reg.sensors)}")
    for sid, rec in sorted(reg.sensors.items()):
        print(f"  {sid}  ({rec['node']} {rec['kind']})")
    print(f"commits waiting for the node: {len(spool)}")
    return 0


def cmd_run(args: argparse.Namespace) -> int:
    from pubsub import pub

    signer = load_signer(args)
    client = NodeClient(args.node_url)
    chain_id = resolve_chain_id(args, client)
    owner = args.owner or sys.exit("--owner (or HONE_MESH_OWNER) is required")
    data_dir = Path(args.data_dir)
    spool = Spool(data_dir)

    def enqueue(path: str, body: Dict[str, Any]) -> None:
        if args.dry_run:
            log.info("DRY RUN would send %s %s", path, json.dumps(body))
        else:
            spool.add(path, body)

    cfg = BridgeConfig(owner=owner, chain_id=chain_id, data_dir=data_dir,
                       gateway_account=args.gateway or owner)
    bridge = Bridge(cfg, signer, Registry(data_dir), enqueue)
    lock = threading.Lock()
    stop = threading.Event()
    lost = threading.Event()

    def on_receive(packet, interface):  # noqa: ARG001
        with lock:
            try:
                bridge.on_packet(packet)
            except Exception:  # noqa: BLE001 - one bad packet must not kill the bridge
                log.exception("packet handling failed")

    def on_lost(interface):  # noqa: ARG001
        lost.set()

    pub.subscribe(on_receive, "meshtastic.receive")
    pub.subscribe(on_lost, "meshtastic.connection.lost")
    for s in (signal.SIGINT, signal.SIGTERM):
        try:
            signal.signal(s, lambda *_: stop.set())
        except (ValueError, OSError):
            pass

    log.info("hone-meshtastic %s: owner=%s chain=%s node=%s%s", __version__, owner, chain_id,
             args.node_url, " (dry run)" if args.dry_run else "")
    next_flush = time.time() + args.interval
    next_stats = time.time() + 300
    while not stop.is_set():
        port = pick_port(args.port)
        if not port:
            log.info("no radio found; looking again in 15s")
            stop.wait(15)
            continue
        try:
            iface = open_radio(port)
        except Exception as e:  # noqa: BLE001
            log.warning("could not open %s: %s; retrying in 15s", port, e)
            stop.wait(15)
            continue
        lost.clear()
        try:
            idx, what = ensure_channel(iface.localNode, args.channel, args.psk,
                                       dry_run=args.dry_run)
            cfg.channel_index = idx
            log.info("connected on %s; channel '%s' slot %d (%s)", port, args.channel, idx, what)
        except Exception as e:  # noqa: BLE001
            log.warning("channel check failed on %s: %s; signed packets accepted on any channel",
                        port, e)
            cfg.channel_index = None
        while not stop.is_set() and not lost.is_set():
            stop.wait(1)
            now = time.time()
            if now >= next_flush:
                with lock:
                    bridge.flush()
                if not args.dry_run and len(spool):
                    spool.flush(client)
                next_flush = now + args.interval
            if now >= next_stats:
                log.info("stats %s; waiting for node: %d", bridge.stats, len(spool))
                next_stats = now + 300
        try:
            iface.close()
        except Exception:  # noqa: BLE001
            pass
        if lost.is_set() and not stop.is_set():
            log.warning("radio disconnected; reconnecting in 5s")
            stop.wait(5)
    with lock:
        bridge.flush()
    if not args.dry_run and len(spool):
        spool.flush(client)
    log.info("stopped; %d commits still waiting for the node (kept on disk)", len(spool))
    return 0


def build_parser() -> argparse.ArgumentParser:
    p = argparse.ArgumentParser(prog="hone-meshtastic",
                                description="Bridge stock Meshtastic radios to the HONE chain.")
    p.add_argument("--version", action="version", version=__version__)
    p.add_argument("--data-dir", default=str(default_data_dir()))
    p.add_argument("--key-file", default=os.environ.get("HONE_MESH_KEY_FILE"))
    p.add_argument("--node-url", default=os.environ.get("HONE_NODE_URL", "http://127.0.0.1:4242"))
    p.add_argument("--chain-id", default=os.environ.get("HONE_CHAIN_ID"))
    p.add_argument("--owner", default=os.environ.get("HONE_MESH_OWNER") or os.environ.get("HONE_MINER"))
    p.add_argument("--port", default=os.environ.get("HONE_MESH_PORT", "auto"))
    p.add_argument("--channel", default=os.environ.get("HONE_MESH_CHANNEL", DEFAULT_CHANNEL))
    p.add_argument("--psk", default=os.environ.get("HONE_MESH_PSK", DEFAULT_PSK))
    p.add_argument("-v", "--verbose", action="store_true")
    sub = p.add_subparsers(dest="cmd", required=True)
    sub.add_parser("detect", help="list radios found on USB")
    sub.add_parser("keygen", help="create this bridge's Ed25519 key")
    s = sub.add_parser("setup", help="create the key and add the hone channel to the radio")
    s.add_argument("--dry-run", action="store_true")
    e = sub.add_parser("enroll", help="register a mesh sensor and enroll this bridge's key for it")
    e.add_argument("--node", required=True, help="mesh node id, like !a1b2c3d4")
    e.add_argument("--kind", required=True, choices=KINDS)
    e.add_argument("--owner-key-file", help="owner posting key seed (hex); else print to sign")
    e.add_argument("--register-sig")
    e.add_argument("--key-sig")
    sub.add_parser("status", help="show key, enrolled sensors and the waiting queue")
    r = sub.add_parser("run", help="run the bridge")
    r.add_argument("--dry-run", action="store_true", help="log commits instead of sending them")
    r.add_argument("--interval", type=int, default=int(os.environ.get("HONE_MESH_INTERVAL", "300")),
                   help="seconds between commits per sensor (default 300)")
    r.add_argument("--gateway", default=os.environ.get("HONE_MESH_GATEWAY"),
                   help="account credited as gateway for relayed packets (default: owner)")
    return p


def main(argv=None) -> int:
    args = build_parser().parse_args(argv)
    logging.basicConfig(level=logging.DEBUG if args.verbose else logging.INFO,
                        format="%(asctime)s [meshtastic] %(levelname)s %(message)s")
    return {"detect": cmd_detect, "keygen": cmd_keygen, "setup": cmd_setup,
            "enroll": cmd_enroll, "status": cmd_status, "run": cmd_run}[args.cmd](args)


if __name__ == "__main__":
    sys.exit(main())
