"""Client for the HONE node's runtime-job API.

Only endpoints the canonical node already serves are used, so the host works
against the node on beastly today:

    GET  /api/latest                     current epoch (the `epoch` we sign)
    GET  /api/runtime/jobs               the job market (added with this host)
    GET  /api/runtime/:id/jobs           per-runtime fallback for older nodes
    GET  /api/runtime/:id                a runtime's manifest
    POST /api/runtime/job/enqueue        RuntimeJobEnqueue
    POST /api/runtime/job/claim          RuntimeClaim
    POST /api/runtime/job/attest         RuntimeAttest

Every write is signed with the host key over the node's canonical message (see
`signing.py`). The node stamps nothing for us: it verifies the `epoch` we signed
and rejects anything outside its stale window, so the caller passes the epoch
read immediately before signing.
"""

from __future__ import annotations

import json
import urllib.error
import urllib.parse
import urllib.request

from .signing import Signer, entry_signing_message


class NodeError(RuntimeError):
    """The node answered, but refused the request."""

    def __init__(self, message: str, status: int | None = None, payload=None):
        super().__init__(message)
        self.status = status
        self.payload = payload


class NodeUnreachable(NodeError):
    """The node could not be reached at all (it may be stopped)."""


class HoneClient:
    def __init__(self, url: str, chain_id: str, signer: Signer | None = None,
                 account_id: str | None = None, timeout: float = 15.0):
        self.url = url.rstrip("/")
        self.chain_id = chain_id
        self.signer = signer
        self.account_id = account_id
        self.timeout = timeout

    # ── transport ────────────────────────────────────────────────────────────

    def _request(self, method: str, path: str, body: dict | None = None) -> dict:
        data = None if body is None else json.dumps(body).encode("utf-8")
        req = urllib.request.Request(
            self.url + path,
            data=data,
            method=method,
            headers={"Content-Type": "application/json", "Accept": "application/json"},
        )
        try:
            with urllib.request.urlopen(req, timeout=self.timeout) as resp:
                raw = resp.read().decode("utf-8", "replace")
                status = resp.status
        except urllib.error.HTTPError as exc:
            raw = exc.read().decode("utf-8", "replace")
            status = exc.code
        except (urllib.error.URLError, OSError) as exc:
            raise NodeUnreachable(f"{self.url}{path}: {exc}") from exc
        try:
            payload = json.loads(raw) if raw.strip() else {}
        except json.JSONDecodeError:
            raise NodeError(f"{self.url}{path}: not JSON: {raw[:200]}", status)
        return {"status": status, "payload": payload}

    def get(self, path: str, params: dict | None = None) -> dict:
        if params:
            path += "?" + urllib.parse.urlencode(
                {k: v for k, v in params.items() if v is not None}
            )
        result = self._request("GET", path)
        if result["status"] >= 400:
            raise NodeError(
                f"GET {path} -> {result['status']}: {result['payload']}",
                result["status"], result["payload"],
            )
        return result["payload"]

    def _submit(self, path: str, body: dict) -> dict:
        """POST a signed entry; the node answers {accepted, hash, error}."""
        if self.signer is None:
            raise NodeError("no host key configured — cannot sign a runtime entry")
        result = self._request("POST", path, body)
        payload = result["payload"]
        if result["status"] >= 400 or payload.get("accepted") is False:
            raise NodeError(
                f"POST {path} refused: {payload.get('error') or payload}",
                result["status"], payload,
            )
        return payload

    # ── reads ────────────────────────────────────────────────────────────────

    def current_epoch(self) -> int:
        latest = self.get("/api/latest")
        epoch = latest.get("current_epoch")
        if epoch is None:
            raise NodeError(f"/api/latest has no current_epoch: {latest}")
        return int(epoch)

    def jobs(self, status=None, class_prefix=None, runtime_id=None, limit=None) -> dict:
        params = {
            "status": status,
            "class_prefix": class_prefix,
            "runtime_id": runtime_id,
            "limit": limit,
        }
        try:
            return self.get("/api/runtime/jobs", params)
        except NodeError as exc:
            if exc.status != 404:
                raise
            # Older node without the market endpoint: the host still works off the
            # per-runtime route, for the runtimes it serves.
            jobs: list = []
            if runtime_id:
                jobs.extend(self.runtime_jobs(runtime_id))
            return {
                "ok": True,
                "chain_id": self.chain_id,
                "current_epoch": self.current_epoch(),
                "total": len(jobs),
                "count": len(jobs),
                "summary": _summarise(jobs),
                "classes": {},
                "jobs": jobs,
                "degraded": "node has no /api/runtime/jobs; used /api/runtime/:id/jobs",
            }

    def runtime_jobs(self, runtime_id: str) -> list:
        payload = self.get(f"/api/runtime/{urllib.parse.quote(runtime_id, safe='')}/jobs")
        return payload.get("jobs", [])

    def runtime(self, runtime_id: str) -> dict | None:
        try:
            payload = self.get(f"/api/runtime/{urllib.parse.quote(runtime_id, safe='')}")
        except NodeError as exc:
            if exc.status == 404:
                return None
            raise
        return payload.get("runtime")

    def account(self, account: str) -> dict | None:
        try:
            return self.get(f"/api/account/{urllib.parse.quote(account, safe='')}")
        except NodeError as exc:
            if exc.status == 404:
                return None
            raise

    # ── writes ───────────────────────────────────────────────────────────────

    def create_account(self, account: str) -> dict:
        """AccountCreate carrying the host's posting key (free, unsigned)."""
        if self.signer is None:
            raise NodeError("no host key configured — cannot create an account")
        body = {"account": account, "keys": {"posting": self.signer.pubkey_hex}}
        result = self._request("POST", "/api/account/create", body)
        payload = result["payload"]
        if result["status"] >= 400 or payload.get("accepted") is False:
            raise NodeError(
                f"account create refused: {payload.get('error') or payload}",
                result["status"], payload,
            )
        return payload

    def register_runtime(self, runtime_id: str, manifest_cid: str, bond: int,
                         runtime_class: str = "gpu_job", nonce: str | None = None) -> dict:
        """RuntimeRegister. `bond` is escrowed while the runtime is registered;
        the node rejects anything below RUNTIME_MIN_BOND (5 HONE)."""
        epoch = self.current_epoch()
        entry = {
            "type": "RUNTIME_REGISTER",
            "runtime_id": runtime_id,
            "owner": self._account(),
            "manifest_cid": manifest_cid,
            "runtime_class": runtime_class,
            "nonce": nonce or f"{runtime_id}-{epoch}",
            "bond": bond,
            "epoch": epoch,
            "signed_by": self._account(),
        }
        return self._submit("/api/runtime/register", self._signed(entry))

    def deploy_runtime(self, runtime_id: str, host_id: str) -> dict:
        epoch = self.current_epoch()
        entry = {
            "type": "RUNTIME_DEPLOY",
            "runtime_id": runtime_id,
            "owner": self._account(),
            "host_id": host_id,
            "manifest_cid": None,
            "epoch": epoch,
            "signed_by": self._account(),
        }
        return self._submit("/api/runtime/deploy", self._signed(entry))

    def enqueue(self, job_id: str, runtime_id: str, job_class: str, due_epoch: int,
                payload_cid: str | None = None, fee: int = 0) -> dict:
        epoch = self.current_epoch()
        entry = {
            "type": "RUNTIME_JOB_ENQUEUE",
            "job_id": job_id,
            "runtime_id": runtime_id,
            "job_class": job_class,
            "due_epoch": due_epoch,
            "payload_cid": payload_cid,
            "fee": fee,
            "epoch": epoch,
            "signed_by": self._account(),
        }
        return self._submit("/api/runtime/job/enqueue", self._signed(entry))

    def claim(self, lease_id: str, runtime_id: str, job_id: str, expires_epoch: int) -> dict:
        epoch = self.current_epoch()
        entry = {
            "type": "RUNTIME_CLAIM",
            "lease_id": lease_id,
            "runtime_id": runtime_id,
            "job_id": job_id,
            "host_id": self._account(),
            "expires_epoch": expires_epoch,
            "epoch": epoch,
            "signed_by": self._account(),
        }
        return self._submit("/api/runtime/job/claim", self._signed(entry))

    def attest(self, attestation_id: str, runtime_id: str, job_id: str,
               output_commitment: str, runtime_sha: str | None) -> dict:
        epoch = self.current_epoch()
        entry = {
            "type": "RUNTIME_ATTEST",
            "attestation_id": attestation_id,
            "runtime_id": runtime_id,
            "job_id": job_id,
            "host_id": self._account(),
            "output_commitment": output_commitment,
            "runtime_sha": runtime_sha,
            "epoch": epoch,
            "signed_by": self._account(),
        }
        return self._submit("/api/runtime/job/attest", self._signed(entry))

    # ── helpers ──────────────────────────────────────────────────────────────

    def _account(self) -> str:
        if not self.account_id:
            raise NodeError("HoneClient.account_id is not set")
        return self.account_id

    def _signed(self, entry: dict) -> dict:
        body = dict(entry)
        body.pop("type")
        body["signature"] = self.signer.sign(entry_signing_message(entry, self.chain_id))
        return body


def _summarise(jobs: list) -> dict:
    summary: dict[str, int] = {}
    for job in jobs:
        status = str(job.get("status", "unknown")).lower()
        summary[status] = summary.get(status, 0) + 1
    return summary
