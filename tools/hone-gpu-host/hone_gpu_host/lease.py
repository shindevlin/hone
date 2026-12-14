"""The one place the host talks to the 3090 line.

Every use of the card goes through
`gpu_lease.py run <tenant> --prio N [--max-wait S] -- <cmd>` (SYSTEMDIRECTIVES
v9/v11). When Ferryman's own GPU lane replaces that script, this class is the
only file that changes: the rest of the host passes an argv and a priority.

Two behaviours of the real line matter:

* `run` exits 0 when the tenant is already queued, and exits 0 when there was no
  turn within `--max-wait`, both *without* running the command. The exit code
  alone cannot tell "ran, succeeded" from "never ran", so the command we hand it
  writes a marker file when it starts and when it exits (`lease_exec.py`). The
  host attests only when the marker shows the work actually ran.
* `waiting --than N` exits 0 when someone else is queued ahead of priority N.
  That is how the host yields between jobs without touching the running one.
"""

from __future__ import annotations

import json
import os
import re
import subprocess
import sys
from dataclasses import dataclass
from pathlib import Path


@dataclass
class LeaseRun:
    """What happened when the host asked the line for the card."""

    ran: bool
    returncode: int | None
    stdout: str
    stderr: str
    marker: dict | None

    @property
    def ok(self) -> bool:
        return self.ran and self.returncode == 0


class GpuLine:
    def __init__(self, python: str, script: str, tenant: str, marker_dir,
                 max_wait: float | None = None, log=None):
        self.python = python
        self.script = script
        self.tenant = tenant
        self.marker_dir = Path(marker_dir)
        self.max_wait = max_wait
        self.log = log or (lambda event, **kw: None)

    # ── the line's own view ──────────────────────────────────────────────────

    def status(self) -> dict:
        proc = self._exec([self.python, self.script, "status"], timeout=120)
        if proc.returncode != 0:
            raise RuntimeError(
                f"gpu_lease.py status failed ({proc.returncode}): {proc.stderr.strip()[:400]}"
            )
        return json.loads(proc.stdout or "{}")

    def waiting_above(self, prio: int, tenant: str | None = None) -> bool:
        """True when someone more urgent than `prio` is waiting for the card.

        The real script keeps its own ticket out of the count by reading
        GPU_LEASE_TENANT, so we pass the tenant this ticket will use (callers
        running per-job tenants must pass the same one `run()` will take below,
        or the probe excludes the wrong ticket). Any failure is treated as "no
        one is waiting": refusing to take work because the line is unreadable
        would starve the card, and the `run` call itself still queues properly.
        """
        env = dict(os.environ, GPU_LEASE_TENANT=tenant or self.tenant)
        try:
            proc = self._exec(
                [self.python, self.script, "waiting", "--than", str(int(prio))],
                env=env, timeout=60,
            )
        except Exception as exc:  # noqa: BLE001 - never block work on a probe
            self.log("line_probe_failed", error=str(exc))
            return False
        if proc.returncode == 0:
            return True
        if proc.returncode == 1:
            return False
        # Anything else (missing script, WSL down) is unknown, not "yield".
        self.log("line_probe_unexpected", returncode=proc.returncode,
                 stderr=proc.stderr.strip()[:200])
        return False

    # ── taking the card ──────────────────────────────────────────────────────

    def run(self, argv: list, prio: int, marker_name: str, timeout: float | None = None,
            tenant: str | None = None) -> LeaseRun:
        """Take a ticket at `prio` under `tenant` (default: `self.tenant`), run
        `argv` holding the card, give it back."""
        tenant = tenant or self.tenant
        marker = self._marker_path(marker_name)
        try:
            marker.unlink()
        except FileNotFoundError:
            pass
        wrapper = [sys.executable, "-m", "hone_gpu_host.lease_exec", str(marker)] + list(argv)
        cmd = [self.python, self.script, "run", tenant, "--prio", str(int(prio))]
        if self.max_wait is not None:
            cmd += ["--max-wait", str(self.max_wait)]
        cmd += ["--"] + wrapper
        self.log("lease_requested", prio=prio, tenant=tenant, marker=marker.name)
        proc = self._exec(cmd, timeout=timeout)
        record = self._read_marker(marker)
        self.log("lease_finished", prio=prio, returncode=proc.returncode,
                 ran=bool(record and record.get("started_at")))
        return LeaseRun(
            ran=bool(record and record.get("started_at")),
            returncode=record.get("exit_code") if record else proc.returncode,
            stdout=proc.stdout,
            stderr=proc.stderr,
            marker=record,
        )

    # ── helpers ──────────────────────────────────────────────────────────────

    def _marker_path(self, name: str) -> Path:
        self.marker_dir.mkdir(parents=True, exist_ok=True)
        safe = re.sub(r"[^A-Za-z0-9_.-]", "-", name)[:120]
        return self.marker_dir / f"{safe}.json"

    def _read_marker(self, path: Path) -> dict | None:
        try:
            return json.loads(path.read_text(encoding="utf-8"))
        except (FileNotFoundError, json.JSONDecodeError):
            return None

    def _exec(self, cmd: list, env: dict | None = None, timeout: float | None = None):
        environment = dict(env or os.environ)
        # The command we hand the line is `python -m hone_gpu_host...`, and the
        # line may run it from any working directory (WSL bridge, scheduled task),
        # so put the package root on the child's path explicitly.
        package_root = str(Path(__file__).resolve().parent.parent)
        existing = environment.get("PYTHONPATH", "")
        environment["PYTHONPATH"] = (
            package_root if not existing else package_root + os.pathsep + existing
        )
        return subprocess.run(
            cmd,
            capture_output=True,
            text=True,
            env=environment,
            timeout=timeout or 60 * 60 * 12,
        )
