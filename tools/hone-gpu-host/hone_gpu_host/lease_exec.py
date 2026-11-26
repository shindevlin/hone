"""Runs one job holding the GPU lease, and leaves a marker so the host can tell
"the command ran" from "we never got a turn".

`gpu_lease.py run` exits 0 both when the command succeeded and when no turn came
within `--max-wait`, and it also exits 0 without running anything when the same
tenant is already queued. The exit code therefore proves nothing; this wrapper
records that the command really started and what it exited with.

    python -m hone_gpu_host.lease_exec <marker.json> -- <command...>

The marker holds only timestamps and the exit code - never the command line,
a payload, or a key.
"""

from __future__ import annotations

import json
import os
import subprocess
import sys
import time


def _write(path: str, data: dict) -> None:
    tmp = f"{path}.tmp"
    with open(tmp, "w", encoding="utf-8") as fh:
        json.dump(data, fh)
        fh.flush()
        os.fsync(fh.fileno())
    os.replace(tmp, path)


def main(argv: list) -> int:
    if not argv:
        print("usage: lease_exec.py <marker.json> -- <command...>", file=sys.stderr)
        return 2
    marker = argv[0]
    cmd = argv[1:]
    if cmd and cmd[0] == "--":
        cmd = cmd[1:]
    if not cmd:
        print("lease_exec.py: no command after --", file=sys.stderr)
        return 2

    started = time.time()
    _write(marker, {"started_at": started, "pid": os.getpid(), "host": os.uname().nodename
                    if hasattr(os, "uname") else os.environ.get("COMPUTERNAME", "")})
    proc = subprocess.run(cmd)
    _write(marker, {
        "started_at": started,
        "finished_at": time.time(),
        "pid": os.getpid(),
        "exit_code": proc.returncode,
        "host": os.uname().nodename if hasattr(os, "uname") else os.environ.get("COMPUTERNAME", ""),
    })
    return proc.returncode


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
