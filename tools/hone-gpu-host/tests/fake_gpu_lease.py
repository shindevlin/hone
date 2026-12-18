"""A stand-in for X:\\ferry\\tools\\gpu-lease\\gpu_lease.py, with its real contract.

Same command line, same exit codes, and the same two traps the host has to cope
with:

  run <tenant> --prio N [--max-wait S] -- cmd
      holds the card for `cmd`; exit 0 if the tenant is already queued, exit 0
      when no turn came within --max-wait (WITHOUT running cmd), else cmd's code.
  waiting [--than N]      exit 0 if someone else waits, else 1
  status                  the line, as JSON

Behaviour is driven by $HONE_TEST_LEASE_CONTROL, a JSON file the test writes:

    {"waiting": 1, "no_turn": false, "holder": "birderlands-art-1"}

Every invocation is appended to $HONE_TEST_TRACE as one JSON line, so a test can
assert the host's real call order (yield check, lease, attest).
"""

import json
import os
import subprocess
import sys
import time


def control() -> dict:
    path = os.environ.get("HONE_TEST_LEASE_CONTROL")
    if not path or not os.path.exists(path):
        return {"waiting": 0, "no_turn": False, "holder": "someone-else"}
    with open(path, encoding="utf-8") as fh:
        return json.load(fh)


def trace(event: str, **fields) -> None:
    path = os.environ.get("HONE_TEST_TRACE")
    if not path:
        return
    line = json.dumps({"event": event, "ts": round(time.time(), 6), **fields},
                      separators=(",", ":"))
    with open(path, "a", encoding="utf-8") as fh:
        fh.write(line + "\n")


def main(argv: list) -> int:
    cfg = control()
    if argv[:1] == ["status"]:
        holder = cfg.get("holder")
        entries = []
        if holder:
            entries.append({"id": holder, "holder": True, "effective": -70, "priority": -70})
        entries.append({"id": "comfy-1", "holder": False, "effective": -40, "position": 1})
        print(json.dumps({"entries": entries, "tenants": [], "unmanaged": []}))
        return 0

    if argv[:1] == ["waiting"]:
        than = None
        if "--than" in argv:
            than = int(argv[argv.index("--than") + 1])
        trace("waiting", than=than, tenant=os.environ.get("GPU_LEASE_TENANT"))
        return 0 if cfg.get("waiting") else 1

    if argv[:1] == ["run"] and "--" in argv:
        pre = argv[1:argv.index("--")]
        cmd = argv[argv.index("--") + 1:]
        tenant = pre[0]
        prio = int(pre[pre.index("--prio") + 1]) if "--prio" in pre else 50
        max_wait = float(pre[pre.index("--max-wait") + 1]) if "--max-wait" in pre else None
        if cfg.get("already_queued"):
            trace("run_skipped_already_queued", tenant=tenant, prio=prio)
            print("[gpu-lease] %s already in the line; not queueing twice" % tenant)
            return 0
        trace("lease_start", tenant=tenant, prio=prio, max_wait=max_wait)
        if cfg.get("no_turn"):
            trace("lease_no_turn", tenant=tenant, prio=prio)
            print("[gpu-lease] %s: no turn within %ss" % (tenant, max_wait))
            return 0
        proc = subprocess.run(cmd)
        trace("lease_end", tenant=tenant, prio=prio, returncode=proc.returncode)
        return proc.returncode

    print("usage: fake_gpu_lease.py run <tenant> --prio N [--max-wait S] -- cmd "
          "| waiting | status", file=sys.stderr)
    return 2


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
