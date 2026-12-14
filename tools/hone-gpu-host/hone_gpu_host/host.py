"""The loop: claim one gpu/* job, take a ticket in the 3090 line, run it, attest.

Order of operations for one job (the whole host is one job at a time):

  1. yield check   if `gpu_lease.py waiting --than <prio>` says someone more
                   urgent is queued, do not claim yet - wait for our turn.
  2. claim         RuntimeClaim for the oldest claimable gpu/* job this host can
                   actually run, with a lease; the node refuses a live lease.
  3. lease         take the ticket at this host's base_prio (0: ahead of every
                   desktop tenant, per Josh's 10 Dec rule), under a ticket
                   unique to this job, and run the runtime inside it. Nothing
                   is ever killed to free the card.
  4. attest        RuntimeAttest with the output commitment and the runtime
                   artifact's sha256, which the node checks against the
                   runtime's manifest_cid.
  5. release       `gpu_lease.py run` gives the card back as the subprocess exits;
                   the host then loops to step 1.

If the card never comes (no turn), the job stays claimed until its lease
expires; the host re-claims its own job (or another host does) and tries again,
which is why RuntimeClaim accepts an expired lease.
"""

from __future__ import annotations

import json
import os
import re
import threading
import time
from pathlib import Path

from .client import HoneClient, NodeError, NodeUnreachable
from .config import Config
from .lease import GpuLine
from .runtimes import RuntimeSpec, resolve_payload


class JsonlLog:
    """One JSON object per line. Job ids, classes, priorities, outcomes - never a
    payload, an argument list, or a key."""

    def __init__(self, path: Path, host_id: str):
        self.path = Path(path)
        self.host_id = host_id
        self.path.parent.mkdir(parents=True, exist_ok=True)
        self._lock = threading.Lock()

    def __call__(self, event: str, **fields) -> None:
        record = {"ts": round(time.time(), 3), "event": event, "host": self.host_id}
        record.update({k: v for k, v in fields.items() if v is not None})
        line = json.dumps(record, separators=(",", ":"), default=str)
        with self._lock:
            with open(self.path, "a", encoding="utf-8") as fh:
                fh.write(line + "\n")


class LeaseWatch:
    """Keeps the on-chain lease alive while the host waits for the card.

    A job can wait hours for the 3090. The lease is renewed by re-claiming the
    same job with a fresh lease id before it runs out; if someone else got there
    first, the host stops believing it owns the job and will not attest for it.
    """

    def __init__(self, host: "Host", job: dict, lease: dict):
        self.host = host
        self.job = job
        self.lease = lease           # mutable: lease_id / expires_epoch
        self.lost = threading.Event()
        self._stop = threading.Event()
        self._thread: threading.Thread | None = None

    def start(self) -> "LeaseWatch":
        self._thread = threading.Thread(target=self._run, name="lease-watch", daemon=True)
        self._thread.start()
        return self

    def stop(self) -> None:
        self._stop.set()
        if self._thread:
            self._thread.join(timeout=5)

    def _run(self) -> None:
        cfg = self.host.cfg
        while not self._stop.wait(self.host.cfg.lease_renew_secs):
            try:
                epoch = self.host.client.current_epoch()
            except NodeError as exc:
                self.lost.set()
                self.host.log("lease_renew_probe_failed", job_id=self.job["job_id"], error=str(exc))
                return
            remaining = self.lease["expires_epoch"] - epoch
            if remaining > cfg.lease_epochs // 3:
                continue
            # Renewal needs a confirmed chain transition; the node currently
            # rejects a live re-claim. Fail closed before expiry instead of
            # treating mempool acceptance as a renewal.
            self.lost.set()
            self.host.log("lease_renewal_unavailable", job_id=self.job["job_id"],
                          lease_id=self.lease["lease_id"])
            return


class Host:
    def __init__(self, cfg: Config, client: HoneClient, line: GpuLine,
                 registry: dict[str, RuntimeSpec], log: JsonlLog):
        self.cfg = cfg
        self.client = client
        self.line = line
        self.registry = registry
        self.log = log
        self.state_path = Path(cfg.work_dir) / "state.json"
        self.state = self._load_state()
        self.stopping = threading.Event()
        self.pending_claims = {}

    # ── bookkeeping ──────────────────────────────────────────────────────────

    def _load_state(self) -> dict:
        try:
            return json.loads(self.state_path.read_text(encoding="utf-8"))
        except (FileNotFoundError, json.JSONDecodeError):
            return {"jobs": {}}

    def _save_state(self) -> None:
        self.state_path.write_text(json.dumps(self.state, indent=2), encoding="utf-8")

    def _attempts(self, job_id: str) -> int:
        return int(self.state["jobs"].get(job_id, {}).get("attempts", 0))

    def _record_attempt(self, job_id: str, outcome: str, error: str | None = None) -> None:
        entry = self.state["jobs"].setdefault(job_id, {"attempts": 0})
        entry["attempts"] = int(entry.get("attempts", 0)) + 1
        entry["last_outcome"] = outcome
        entry["last_ts"] = round(time.time(), 3)
        if error:
            entry["last_error"] = error[:500]
        self._save_state()

    # ── choosing work ────────────────────────────────────────────────────────

    def priority_for(self, job: dict) -> int:
        """Every job this host runs is an external Hone inference job on the
        shared 3090 line; it always takes `base_prio` (0: first, ahead of a
        person's desktop tenants), never aged, since 0 has nowhere lower to
        climb to."""
        return int(self.cfg.base_prio)

    def tenant_for(self, job: dict) -> str:
        """A ticket name unique to this job, under the `hone-external*` prefix
        the line's priority rule matches. Per-job (not one fixed tenant for the
        whole host) so `waiting_above`'s GPU_LEASE_TENANT exclusion for one job
        never swallows another job's ticket as "someone else waiting"."""
        safe = re.sub(r"[^A-Za-z0-9_.-]", "-", str(job["job_id"]))[:80]
        return f"{self.cfg.tenant}-{safe}"

    def next_job(self) -> dict | None:
        listing = self.client.jobs(status="queued,claimed",
                                   class_prefix=self.cfg.job_class_prefix, limit=200)
        candidates = []
        for job in listing.get("jobs", []):
            runtime_id = job.get("runtime_id")
            spec = self.registry.get(runtime_id)
            if spec is None:
                continue  # not ours to run: this host has no such runtime
            claimed = job.get("status") == "claimed"
            pending = self.pending_claims.get(job["job_id"], {})
            if claimed and not job.get("lease_expired") and job.get("lease_id") != pending.get("lease_id"):
                continue  # a live lease belongs to another host until it expires
            if self._attempts(job["job_id"]) >= int(self.cfg.max_attempts):
                continue
            manifest = self._manifest_of(runtime_id)
            if manifest and manifest != spec.manifest:
                self.log("runtime_manifest_mismatch", job_id=job["job_id"],
                         runtime_id=runtime_id, manifest=manifest, artifact=spec.manifest)
                continue
            candidates.append(job)
        if not candidates:
            return None
        candidates.sort(key=lambda j: int(j.get("enqueued_epoch") or 0))
        return candidates[0]

    def _manifest_of(self, runtime_id: str) -> str | None:
        runtime = self.client.runtime(runtime_id)
        if not runtime:
            return None
        return runtime.get("manifest_cid")

    # ── leases ───────────────────────────────────────────────────────────────

    def claim_job(self, job: dict) -> dict | None:
        epoch = self.client.current_epoch()
        pending = self.pending_claims.get(job["job_id"])
        if pending and epoch < pending["expires_epoch"]:
            lease_id, expires = pending["lease_id"], pending["expires_epoch"]
        else:
            expires = epoch + int(self.cfg.lease_epochs)
            lease_id = f"{self.cfg.host_id}-{job['job_id']}-{epoch}"
            pending = {"lease_id": lease_id, "expires_epoch": expires}
            try:
                self.client.claim(lease_id, job["runtime_id"], job["job_id"], expires)
            except NodeError as exc:
                self.log("claim_refused", job_id=job["job_id"], runtime_id=job["runtime_id"],
                         error=str(exc)[:300])
                return None
            self.pending_claims[job["job_id"]] = pending
        try:
            jobs = self.client.runtime_jobs(job["runtime_id"])
            confirmed = next((j for j in jobs if j.get("job_id") == job["job_id"]), {})
            if confirmed.get("status") != "claimed" or confirmed.get("lease_id") != lease_id or confirmed.get("claimed_by") != self.cfg.host_id:
                self.log("claim_pending", job_id=job["job_id"], lease_id=lease_id)
                return None
            self.pending_claims.pop(job["job_id"], None)
        except NodeError as exc:
            self.log("claim_refused", job_id=job["job_id"], runtime_id=job["runtime_id"],
                     error=str(exc)[:300])
            return None
        self.log("claimed", job_id=job["job_id"], runtime_id=job["runtime_id"],
                 lease_id=lease_id, expires_epoch=expires)
        return {"lease_id": lease_id, "expires_epoch": expires}

    def renew_lease(self, job: dict, lease: dict) -> dict:
        epoch = self.client.current_epoch()
        expires = epoch + int(self.cfg.lease_epochs)
        lease_id = f"{self.cfg.host_id}-{job['job_id']}-{epoch}"
        self.client.claim(lease_id, job["runtime_id"], job["job_id"], expires)
        return {"lease_id": lease_id, "expires_epoch": expires}

    # ── running one job ──────────────────────────────────────────────────────

    def execute(self, job: dict, spec: RuntimeSpec, lease: dict) -> dict:
        jobdir = Path(self.cfg.work_dir) / "jobs" / f"{job['job_id']}-{lease['lease_id']}"
        jobdir.mkdir(parents=True, exist_ok=True)
        payload_path = self._materialise_payload(job, jobdir)
        spec_file = dict(spec.raw)
        spec_file.update({
            "runtime_id": spec.runtime_id,
            "kind": spec.kind,
            "artifact": str(spec.artifact),
            "payload_path": str(payload_path) if payload_path else None,
            "job_id": job["job_id"],
        })
        (jobdir / "spec.json").write_text(json.dumps(spec_file, indent=2), encoding="utf-8")

        prio = self.priority_for(job)
        tenant = self.tenant_for(job)
        watch = LeaseWatch(self, job, lease).start()
        started = time.time()
        try:
            outcome = self.line.run(
                [self._python(), "-m", "hone_gpu_host.run_job", "--job", str(jobdir)],
                prio=prio, marker_name=lease["lease_id"], tenant=tenant,
            )
        finally:
            watch.stop()
        duration_ms = round((time.time() - started) * 1000)

        result = self._read_result(jobdir)
        ok = bool(outcome.ran and result and result.get("ok"))
        error = None
        if not ok:
            error = (result or {}).get("error") or (
                "no turn in the 3090 line" if not outcome.ran else outcome.stderr[-300:]
            ) or "no result written"
        self.log("job_finished", job_id=job["job_id"], runtime_id=job["runtime_id"],
                 job_class=job.get("job_class"), prio=prio, tenant=tenant, duration_ms=duration_ms,
                 ran=outcome.ran, lease_ok=not watch.lost.is_set(),
                 commitment=(result or {}).get("commitment"), error=error)
        return {"result": result, "ran": outcome.ran, "lost": watch.lost.is_set(),
                "duration_ms": duration_ms, "prio": prio, "jobdir": jobdir}

    def _materialise_payload(self, job: dict, jobdir: Path) -> Path | None:
        raw = resolve_payload(job.get("payload_cid"), self.cfg.fs_gateway)
        if raw is None:
            return None
        target = jobdir / "payload.bin"
        target.write_bytes(raw)
        return target

    @staticmethod
    def _read_result(jobdir: Path) -> dict | None:
        try:
            return json.loads((jobdir / "result.json").read_text(encoding="utf-8"))
        except (FileNotFoundError, json.JSONDecodeError):
            return None

    def _python(self) -> str:
        return os.environ.get("HONE_GPU_PYTHON") or self.cfg.lease_python or "python"

    # ── attest ───────────────────────────────────────────────────────────────

    def attest_job(self, job: dict, spec: RuntimeSpec, lease: dict, result: dict) -> bool:
        attestation_id = f"{lease['lease_id']}-att"
        try:
            jobs = self.client.runtime_jobs(job["runtime_id"])
            current = next((j for j in jobs if j.get("job_id") == job["job_id"]), {})
            if (self.client.current_epoch() >= lease["expires_epoch"]
                    or current.get("lease_id") != lease["lease_id"]
                    or current.get("claimed_by") != self.cfg.host_id
                    or current.get("status") != "claimed"):
                self.log("attest_skipped", job_id=job["job_id"], reason="lease unconfirmed or expired")
                return False
            self.client.attest(attestation_id, job["runtime_id"], job["job_id"],
                               result["commitment"], spec.manifest)
        except NodeError as exc:
            self.log("attest_refused", job_id=job["job_id"], lease_id=lease["lease_id"],
                     error=str(exc)[:300])
            return False
        self.log("attested", job_id=job["job_id"], runtime_id=job["runtime_id"],
                 lease_id=lease["lease_id"], attestation_id=attestation_id,
                 commitment=result["commitment"])
        self._record_attempt(job["job_id"], "completed")
        return True

    # ── the loop ─────────────────────────────────────────────────────────────

    def work_once(self) -> bool:
        """Claim, lease, run and attest at most one job. False when there is none."""
        try:
            job = self.next_job()
        except (NodeUnreachable, NodeError) as exc:
            self.log("market_unreadable", error=str(exc)[:300])
            return False
        if job is None:
            return False
        spec = self.registry[job["runtime_id"]]

        # Nothing is killed: if a more urgent ticket is waiting, hold off and let
        # the line drain first. Any earlier job has already finished and released.
        prio = self.priority_for(job)
        if self.line.waiting_above(prio, tenant=self.tenant_for(job)):
            self.log("yielded", job_id=job["job_id"], prio=prio,
                     waiting_for="a more urgent ticket")
            return False

        lease = self.claim_job(job)
        if lease is None:
            return False

        outcome = self.execute(job, spec, lease)
        if not outcome["ran"]:
            # The line never gave us a turn. Keep the claim: the on-chain lease
            # expires and we (or another host) reclaim it, and count the attempt.
            self._record_attempt(job["job_id"], "no_turn")
            return True
        if outcome["lost"]:
            self.log("attest_skipped", job_id=job["job_id"], reason="lease lost during the run")
            self._record_attempt(job["job_id"], "lease_lost")
            return True
        result = outcome["result"]
        if not result or not result.get("ok"):
            self._record_attempt(job["job_id"], "failed", error=(result or {}).get("error"))
            return True
        self.attest_job(job, spec, lease, result)
        return True

    def run_forever(self, max_jobs: int | None = None) -> None:
        self.log("host_started", node=self.cfg.node_url, chain_id=self.cfg.chain_id,
                 runtimes=sorted(self.registry), base_prio=self.cfg.base_prio)
        done = 0
        last_heartbeat = 0.0
        while not self.stopping.is_set():
            try:
                worked = self.work_once()
            except (NodeUnreachable, NodeError) as exc:
                self.log("node_unreachable", error=str(exc)[:300])
                worked = False
            if worked:
                done += 1
                if max_jobs is not None and done >= max_jobs:
                    break
                continue
            if time.time() - last_heartbeat >= self.cfg.heartbeat_secs:
                self.log("idle", jobs_done=done, runtimes=sorted(self.registry))
                last_heartbeat = time.time()
            self.stopping.wait(self.cfg.poll_secs)
        self.log("host_stopped", jobs_done=done)
