"""Command line for hone-gpu-host.

    hone-gpu-host run                 claim and run gpu/* jobs forever
    hone-gpu-host once                claim and run at most one job, then exit
    hone-gpu-host status [--json]     queued / leased / done, counts, ages, classes
    hone-gpu-host enqueue ...         put a job on the market (examples in README)
    hone-gpu-host init                make this host's key and HONE account
    hone-gpu-host doctor              check node, chain id, key, runtimes, GPU line
"""

from __future__ import annotations

import argparse
import json
import os
import secrets
import sys
import time
from pathlib import Path

from .client import HoneClient, NodeError, NodeUnreachable
from .config import Config
from .host import Host, JsonlLog
from .lease import GpuLine
from .runtimes import load_registry
from .signing import Signer


def _client(cfg: Config, need_key: bool) -> HoneClient:
    signer = None
    if cfg.key_file.exists():
        signer = Signer.from_key_file(cfg.key_file)
    elif need_key:
        raise SystemExit(
            f"no host key at {cfg.key_file} — run `hone-gpu-host init` first"
        )
    return HoneClient(cfg.node_url, cfg.chain_id, signer=signer, account_id=cfg.host_id or None)


def _line(cfg: Config, log=None) -> GpuLine:
    return GpuLine(cfg.lease_python, cfg.lease_script, cfg.tenant, cfg.marker_dir,
                   max_wait=cfg.max_wait, log=log)


def cmd_init(cfg: Config, args) -> int:
    if cfg.key_file.exists():
        signer = Signer.from_key_file(cfg.key_file)
        print(f"key exists: {cfg.key_file}")
    else:
        cfg.key_file.parent.mkdir(parents=True, exist_ok=True)
        seed = secrets.token_hex(32)
        cfg.key_file.write_text(seed + "\n", encoding="utf-8")
        try:
            os.chmod(cfg.key_file, 0o600)
        except OSError:
            pass
        signer = Signer(bytes.fromhex(seed))
        print(f"key created: {cfg.key_file}")
    print(f"account:     {cfg.host_id or '(set HONE_GPU_HOST_ID)'}")
    print(f"posting key: {signer.pubkey_hex}")
    if not cfg.host_id:
        return 1
    client = HoneClient(cfg.node_url, cfg.chain_id, signer=signer, account_id=cfg.host_id)
    try:
        existing = client.account(cfg.host_id)
    except NodeUnreachable as exc:
        print(f"node unreachable: {exc}")
        return 1
    if existing:
        keys = (existing.get("keys") or {})
        print(f"on chain:    yes (posting {keys.get('posting', '(none)')})")
        if keys.get("posting") and keys.get("posting") != signer.pubkey_hex:
            print("WARNING: on-chain posting key differs from this host's key; "
                  "the node will reject signed claims")
        return 0
    if not args.create_account:
        print("on chain:    no — re-run with --create-account to register it")
        return 1
    try:
        client.create_account(cfg.host_id)
    except NodeError as exc:
        print(f"account create refused: {exc}")
        return 1
    print("on chain:    submitted AccountCreate (it becomes active when the epoch seals)")
    return 0


def cmd_status(cfg: Config, args) -> int:
    client = _client(cfg, need_key=False)
    line_status = None
    if not args.no_line:
        try:
            line_status = _line(cfg).status()
        except Exception as exc:  # noqa: BLE001 - a missing line is not fatal
            line_status = {"entries": [], "error": str(exc)}
    from .status import collect, render

    if args.json:
        try:
            listing = collect(client, args.job_class)
        except (NodeError, NodeUnreachable) as exc:
            print(json.dumps({"ok": False, "error": str(exc)}))
            return 1
        listing["line"] = line_status
        print(json.dumps(listing, indent=2))
        return 0
    from .status import status_text

    print(status_text(client, cfg.host_id, args.job_class, line_status))
    return 0


def cmd_enqueue(cfg: Config, args) -> int:
    client = _client(cfg, need_key=True)
    epoch = client.current_epoch()
    job_id = args.job_id or f"{args.runtime}-{int(time.time())}-{secrets.token_hex(2)}"
    due = epoch + args.due_epochs
    payload = args.payload
    if payload and not payload.startswith(("inline:", "file:", "fs:")) and not Path(payload).is_file():
        raise SystemExit(f"payload {payload!r} is not a file and has no inline:/file:/fs: prefix")
    if args.dry_run:
        from .signing import entry_signing_message

        entry = {
            "type": "RUNTIME_JOB_ENQUEUE", "job_id": job_id, "runtime_id": args.runtime,
            "job_class": args.job_class, "due_epoch": due, "payload_cid": payload,
            "fee": args.fee, "epoch": epoch, "signed_by": cfg.host_id,
        }
        print(entry_signing_message(entry, cfg.chain_id))
        return 0
    try:
        result = client.enqueue(job_id, args.runtime, args.job_class, due,
                                payload_cid=payload, fee=args.fee)
    except (NodeError, NodeUnreachable) as exc:
        print(f"enqueue failed: {exc}")
        return 1
    print(f"queued {job_id} for {args.runtime} as {args.job_class} "
          f"(due epoch {due}, fee {args.fee})")
    print(json.dumps(result))
    return 0


def cmd_run(cfg: Config, args) -> int:
    cfg.validate()
    log = JsonlLog(cfg.log_file, cfg.host_id)
    client = _client(cfg, need_key=True)
    registry = load_registry(cfg.runtimes_path)
    if not registry:
        print(f"no runtimes in {cfg.runtimes_path}: nothing this host could run")
        return 1
    snap = client.jobs(limit=1)
    if snap.get("chain_id") and snap["chain_id"] != cfg.chain_id:
        log("chain_id_mismatch", configured=cfg.chain_id, node=snap["chain_id"])
        print(f"chain id mismatch: node is {snap['chain_id']}, configured {cfg.chain_id}")
        return 1
    line = _line(cfg, log)
    host = Host(cfg, client, line, registry, log)
    if args.once or cfg.one_job:
        # One pass: claim and run at most one job, then exit. This is what a
        # cron-style check or a person poking the host wants; `run` stays up.
        log("host_started", node=cfg.node_url, chain_id=cfg.chain_id,
            runtimes=sorted(registry), base_prio=cfg.base_prio, once=True)
        host.work_once()
        log("host_stopped", jobs_done=0, once=True)
        return 0
    try:
        host.run_forever()
    except KeyboardInterrupt:
        host.stopping.set()
    return 0


def cmd_doctor(cfg: Config, args) -> int:
    problems = 0

    def check(name: str, ok: bool, detail: str = "") -> None:
        nonlocal problems
        print(f"[{'ok' if ok else 'FAIL'}] {name}{(' - ' + detail) if detail else ''}")
        if not ok:
            problems += 1

    client = _client(cfg, need_key=False)
    try:
        epoch = client.current_epoch()
        check("node reachable", True, f"{cfg.node_url} epoch {epoch}")
    except (NodeError, NodeUnreachable) as exc:
        check("node reachable", False, str(exc)[:200])
    try:
        seen = client.jobs(limit=1).get("chain_id")
        check("chain id matches node", seen in (None, cfg.chain_id),
              f"node {seen}, configured {cfg.chain_id}")
    except (NodeError, NodeUnreachable) as exc:
        check("chain id matches node", False, str(exc)[:200])
    check("host key file", cfg.key_file.exists(), str(cfg.key_file))
    try:
        registry = load_registry(cfg.runtimes_path)
        check("runtimes", bool(registry),
              f"{len(registry)} in {cfg.runtimes_path}: {sorted(registry)}")
    except Exception as exc:  # noqa: BLE001
        check("runtimes", False, str(exc)[:200])
    if cfg.host_id:
        try:
            account = client.account(cfg.host_id)
            keys = (account or {}).get("keys") or {}
            check("host account on chain", bool(account),
                  f"{cfg.host_id} posting {keys.get('posting', '(none)')}")
        except (NodeError, NodeUnreachable) as exc:
            check("host account on chain", False, str(exc)[:200])
    else:
        check("HONE_GPU_HOST_ID set", False, "no host account name")
    check("gpu_lease.py", Path(cfg.lease_script).is_file(), cfg.lease_script)
    try:
        cfg.log_file.parent.mkdir(parents=True, exist_ok=True)
        with open(cfg.log_file, "a", encoding="utf-8"):
            pass
        check("log writable", True, str(cfg.log_file))
    except OSError as exc:
        check("log writable", False, str(exc))
    return 0 if problems == 0 else 1


def cmd_bootstrap(cfg: Config, args) -> int:
    """Register and deploy every runtime in runtimes.json under this host account."""
    client = _client(cfg, need_key=True)
    registry = load_registry(cfg.runtimes_path)
    if not registry:
        print(f"no runtimes in {cfg.runtimes_path}")
        return 1
    bond = int(args.bond)
    failures = 0
    for runtime_id, spec in sorted(registry.items()):
        deployed = client.runtime(runtime_id)
        if deployed and deployed.get("status") == "deployed":
            print(f"{runtime_id}: already deployed (manifest {deployed.get('manifest_cid')})")
            continue
        if deployed and deployed.get("manifest_cid") != spec.manifest:
            print(f"{runtime_id}: registered with a different manifest "
                  f"({deployed.get('manifest_cid')} != {spec.manifest}); "
                  f"undeploy/re-register before jobs are queued for it")
            failures += 1
            continue
        try:
            if not deployed:
                client.register_runtime(runtime_id, spec.manifest, bond)
                print(f"{runtime_id}: RuntimeRegister submitted (bond {bond} hunits)")
            client.deploy_runtime(runtime_id, cfg.host_id)
            print(f"{runtime_id}: RuntimeDeploy submitted to host {cfg.host_id}")
        except (NodeError, NodeUnreachable) as exc:
            print(f"{runtime_id}: {exc}")
            failures += 1
    return 0 if failures == 0 else 1


def build_parser() -> argparse.ArgumentParser:
    parser = argparse.ArgumentParser(prog="hone-gpu-host", description="GPU host for HONE runtime jobs")
    parser.add_argument("--node", dest="node_url")
    parser.add_argument("--host-id", dest="host_id")
    parser.add_argument("--chain-id", dest="chain_id")
    parser.add_argument("--key-file", dest="key_file")
    sub = parser.add_subparsers(dest="command", required=True)

    p_init = sub.add_parser("init", help="create this host's key and HONE account")
    p_init.add_argument("--create-account", action="store_true")
    p_init.set_defaults(func=cmd_init)

    p_status = sub.add_parser("status", help="queued, leased and done jobs")
    p_status.add_argument("--json", action="store_true")
    p_status.add_argument("--no-line", action="store_true")
    p_status.add_argument("--job-class")
    p_status.set_defaults(func=cmd_status)

    p_enq = sub.add_parser("enqueue", help="put one job on the market")
    p_enq.add_argument("--runtime", required=True)
    p_enq.add_argument("--job-class", default="gpu/render")
    p_enq.add_argument("--payload")
    p_enq.add_argument("--fee", type=int, default=0)
    p_enq.add_argument("--job-id")
    p_enq.add_argument("--due-epochs", type=int, default=240)
    p_enq.add_argument("--dry-run", action="store_true", help="print the signed-entry message")
    p_enq.set_defaults(func=cmd_enqueue)

    p_run = sub.add_parser("run", help="claim and run gpu/* jobs")
    p_run.add_argument("--once", action="store_true")
    p_run.set_defaults(func=cmd_run)

    p_doctor = sub.add_parser("doctor", help="check the host before it fails")
    p_doctor.set_defaults(func=cmd_doctor)

    p_boot = sub.add_parser("bootstrap", help="register + deploy this host's runtimes on chain")
    p_boot.add_argument("--bond", type=int, default=5 * 10**10,
                        help="bond in hunits (node minimum: 5 HONE)")
    p_boot.set_defaults(func=cmd_bootstrap)
    return parser


def main(argv: list | None = None) -> int:
    args = build_parser().parse_args(argv)
    cfg = Config.from_env()
    if getattr(args, "node_url", None):
        cfg.node_url = args.node_url
    if getattr(args, "host_id", None):
        cfg.host_id = args.host_id
    if getattr(args, "chain_id", None):
        cfg.chain_id = args.chain_id
    if getattr(args, "key_file", None):
        cfg.key_file = Path(args.key_file)
    return args.func(cfg, args)


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
