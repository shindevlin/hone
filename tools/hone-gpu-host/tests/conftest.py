"""Test fixtures: a fake HONE node, a fake GPU line, and a real host between them.

The fake node verifies ed25519 signatures over the node's canonical message
(`hone_gpu_host.signing.entry_signing_message`, pinned byte-for-byte against the
Rust node by `tx.rs::runtime_entry_signing_vector_pinned_for_the_gpu_host`), and
enforces the same state rules the real chain does: a job is claimable when it is
queued, or when its lease has expired; attestation needs a live lease held by
the attesting host; a completed job is finished. So a passing test means the
host speaks the real protocol, not a looser mock of it.
"""

from __future__ import annotations

import json
import os
import sys
import threading
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path

import pytest
from cryptography.exceptions import InvalidSignature
from cryptography.hazmat.primitives.asymmetric.ed25519 import Ed25519PublicKey

from hone_gpu_host.signing import entry_signing_message


class FakeChain:
    def __init__(self, chain_id="hone-testnet", epoch=1000, trace_path: Path | None = None):
        self.chain_id = chain_id
        self.epoch = epoch
        self.runtimes: dict[str, dict] = {}
        self.jobs: dict[str, dict] = {}
        self.leases: dict[str, dict] = {}
        self.accounts: dict[str, dict] = {}
        self.attests: dict[str, dict] = {}
        self.trace_path = trace_path
        self._lock = threading.Lock()

    # ── trace ────────────────────────────────────────────────────────────────

    def trace(self, event: str, **fields) -> None:
        if not self.trace_path:
            return
        line = json.dumps({"event": event, **fields}, separators=(",", ":"))
        with self._lock:
            with open(self.trace_path, "a", encoding="utf-8") as fh:
                fh.write(line + "\n")

    # ── state helpers used by tests ──────────────────────────────────────────

    def add_runtime(self, runtime_id: str, manifest_cid: str | None) -> None:
        self.runtimes[runtime_id] = {
            "runtime_id": runtime_id,
            "owner": "alice",
            "manifest_cid": manifest_cid,
            "status": "deployed",
        }

    def add_job(self, job_id: str, runtime_id: str, job_class="gpu/render",
                payload_cid=None, fee=0, enqueued_epoch=None) -> None:
        self.jobs[job_id] = {
            "job_id": job_id,
            "runtime_id": runtime_id,
            "job_class": job_class,
            "due_epoch": (enqueued_epoch or self.epoch) + 100,
            "payload_cid": payload_cid,
            "fee": fee,
            "status": "queued",
            "enqueued_by": "alice",
            "enqueued_epoch": self.epoch if enqueued_epoch is None else enqueued_epoch,
            "updated_epoch": self.epoch,
        }

    def listing(self, params: dict | None = None) -> dict:
        params = params or {}
        epoch_secs = 30
        summary: dict[str, int] = {}
        classes: dict[str, dict] = {}
        enriched = []
        for job in self.jobs.values():
            job = dict(job)
            age = max(0, self.epoch - int(job.get("enqueued_epoch", 0)))
            job["age_epochs"] = age
            job["age_secs"] = age * epoch_secs
            status = job.get("status", "unknown")
            if status == "claimed":
                lease = self.leases.get(job.get("lease_id", ""), {})
                job["lease_expired"] = (lease.get("status") != "active"
                                        or int(lease.get("expires_epoch", 0)) <= self.epoch)
                job["lease_expires_epoch"] = lease.get("expires_epoch")
            else:
                job["lease_expired"] = False
            summary[status] = summary.get(status, 0) + 1
            bucket = classes.setdefault(job.get("job_class", ""), {})
            bucket[status] = bucket.get(status, 0) + 1
            enriched.append(job)
        enriched.sort(key=lambda j: j.get("enqueued_epoch", 0))
        statuses = [s.strip().lower() for s in (params.get("status") or "").split(",") if s.strip()]
        prefix = params.get("class_prefix") or ""
        rid = params.get("runtime_id") or ""
        shown = [j for j in enriched
                 if (not statuses or j["status"].lower() in statuses)
                 and (not prefix or str(j.get("job_class", "")).startswith(prefix))
                 and (not rid or j.get("runtime_id") == rid)]
        limit = int(params.get("limit") or 500)
        return {
            "ok": True,
            "chain_id": self.chain_id,
            "current_epoch": self.epoch,
            "epoch_secs": epoch_secs,
            "total": len(enriched),
            "count": len(shown[:limit]),
            "summary": summary,
            "classes": classes,
            "jobs": shown[:limit],
        }

    # ── signatures and writes ────────────────────────────────────────────────

    def _verify(self, body: dict, account: str, entry: dict) -> str | None:
        pubkey_hex = (self.accounts.get(account) or {}).get("posting")
        if not pubkey_hex:
            return f"account '{account}' has no posting key on chain"
        signature = body.get("signature")
        if not signature:
            return "signature required"
        message = entry_signing_message(entry, self.chain_id).encode("utf-8")
        try:
            Ed25519PublicKey.from_public_bytes(bytes.fromhex(pubkey_hex)).verify(
                bytes.fromhex(signature), message
            )
        except (InvalidSignature, ValueError):
            return "signature verification failed"
        return None

    def claim(self, body: dict) -> str | None:
        job = self.jobs.get(body.get("job_id"))
        if job is None:
            return f"job '{body.get('job_id')}' not found"
        if job["runtime_id"] != body.get("runtime_id"):
            return "job belongs to a different runtime"
        status = job["status"]
        if status not in ("queued", "claimed"):
            return f"job is not claimable (status: {status})"
        if status == "claimed":
            previous = self.leases.get(job.get("lease_id", ""), {})
            expired = (previous.get("status") != "active"
                       or int(previous.get("expires_epoch", 0)) <= int(body.get("epoch", 0)))
            if not expired:
                return (f"job '{job['job_id']}' is leased by host '{job.get('claimed_by')}' "
                        f"until epoch {previous.get('expires_epoch')}")
            previous["status"] = "expired"
            previous["superseded_by_lease"] = body.get("lease_id")
            job["reclaim_count"] = int(job.get("reclaim_count", 0)) + 1
            job["previous_host_id"] = job.get("claimed_by")
        entry = {
            "type": "RUNTIME_CLAIM",
            "lease_id": body.get("lease_id"),
            "runtime_id": body.get("runtime_id"),
            "job_id": body.get("job_id"),
            "host_id": body.get("host_id"),
            "expires_epoch": body.get("expires_epoch"),
            "epoch": body.get("epoch"),
            "signed_by": body.get("signed_by"),
        }
        error = self._verify(body, body.get("host_id", ""), entry)
        if error:
            return error
        if body.get("host_id") != body.get("signed_by"):
            return "signed_by must match host_id"
        self.leases[body["lease_id"]] = {
            "lease_id": body["lease_id"],
            "runtime_id": body["runtime_id"],
            "job_id": body["job_id"],
            "host_id": body["host_id"],
            "status": "active",
            "claimed_epoch": body["epoch"],
            "expires_epoch": body["expires_epoch"],
        }
        job["status"] = "claimed"
        job["lease_id"] = body["lease_id"]
        job["claimed_by"] = body["host_id"]
        self.trace("claim", job_id=job["job_id"], lease_id=body["lease_id"],
                   host_id=body["host_id"], expires_epoch=body["expires_epoch"])
        return None

    def attest(self, body: dict) -> str | None:
        job = self.jobs.get(body.get("job_id"))
        if job is None:
            return f"job '{body.get('job_id')}' not found"
        lease = self.leases.get(job.get("lease_id", ""))
        if lease is None:
            return "job has no active lease"
        if lease.get("host_id") != body.get("host_id"):
            return f"host '{body.get('host_id')}' did not claim job '{job['job_id']}'"
        if lease.get("status") != "active":
            return f"lease '{lease['lease_id']}' is not active"
        entry = {
            "type": "RUNTIME_ATTEST",
            "attestation_id": body.get("attestation_id"),
            "runtime_id": body.get("runtime_id"),
            "job_id": body.get("job_id"),
            "host_id": body.get("host_id"),
            "output_commitment": body.get("output_commitment"),
            "runtime_sha": body.get("runtime_sha"),
            "epoch": body.get("epoch"),
            "signed_by": body.get("signed_by"),
        }
        error = self._verify(body, body.get("host_id", ""), entry)
        if error:
            return error
        manifest = (self.runtimes.get(job["runtime_id"]) or {}).get("manifest_cid")
        if body.get("runtime_sha") and manifest and body["runtime_sha"] != manifest:
            return (f"runtime_sha '{body['runtime_sha']}' does not match "
                    f"manifest_cid '{manifest}'")
        self.attests[body["attestation_id"]] = dict(entry)
        lease["status"] = "completed"
        job["status"] = "completed"
        job["attested_by"] = body["host_id"]
        job["attestation_id"] = body["attestation_id"]
        self.trace("attest", job_id=job["job_id"], attestation_id=body["attestation_id"],
                   output_commitment=body["output_commitment"],
                   runtime_sha=body.get("runtime_sha"))
        return None

    def register(self, body: dict) -> str | None:
        entry = {
            "type": "RUNTIME_REGISTER",
            "runtime_id": body.get("runtime_id"),
            "owner": body.get("owner"),
            "manifest_cid": body.get("manifest_cid"),
            "runtime_class": body.get("runtime_class"),
            "nonce": body.get("nonce"),
            "bond": body.get("bond"),
            "epoch": body.get("epoch"),
            "signed_by": body.get("signed_by"),
        }
        error = self._verify(body, body.get("signed_by", ""), entry)
        if error:
            return error
        if int(body.get("bond") or 0) < 5 * 10 ** 10:
            return f"bond {body.get('bond')} is below minimum 50000000000 hunits"
        if body.get("runtime_id") in self.runtimes:
            return f"runtime '{body.get('runtime_id')}' already registered"
        self.runtimes[body["runtime_id"]] = {
            "runtime_id": body["runtime_id"],
            "owner": body["owner"],
            "manifest_cid": body["manifest_cid"],
            "runtime_class": body.get("runtime_class"),
            "status": "registered",
        }
        self.trace("register", runtime_id=body["runtime_id"], manifest=body.get("manifest_cid"))
        return None

    def deploy(self, body: dict) -> str | None:
        entry = {
            "type": "RUNTIME_DEPLOY",
            "runtime_id": body.get("runtime_id"),
            "owner": body.get("owner"),
            "host_id": body.get("host_id"),
            "manifest_cid": body.get("manifest_cid"),
            "epoch": body.get("epoch"),
            "signed_by": body.get("signed_by"),
        }
        error = self._verify(body, body.get("signed_by", ""), entry)
        if error:
            return error
        runtime = self.runtimes.get(body.get("runtime_id"))
        if runtime is None:
            return f"runtime '{body.get('runtime_id')}' not found"
        if runtime.get("owner") != body.get("owner"):
            return "only the runtime owner can deploy"
        runtime["status"] = "deployed"
        runtime["host_id"] = body.get("host_id")
        self.trace("deploy", runtime_id=body["runtime_id"], host_id=body.get("host_id"))
        return None

    def enqueue(self, body: dict) -> str | None:
        entry = {
            "type": "RUNTIME_JOB_ENQUEUE",
            "job_id": body.get("job_id"),
            "runtime_id": body.get("runtime_id"),
            "job_class": body.get("job_class"),
            "due_epoch": body.get("due_epoch"),
            "payload_cid": body.get("payload_cid"),
            "fee": body.get("fee"),
            "epoch": body.get("epoch"),
            "signed_by": body.get("signed_by"),
        }
        error = self._verify(body, body.get("signed_by", ""), entry)
        if error:
            return error
        self.add_job(body["job_id"], body["runtime_id"], body.get("job_class", "gpu/render"),
                     payload_cid=body.get("payload_cid"), fee=body.get("fee", 0),
                     enqueued_epoch=body.get("epoch"))
        self.trace("enqueue", job_id=body["job_id"], runtime_id=body["runtime_id"])
        return None


def _make_handler(chain: FakeChain):
    class NodeHandler(BaseHTTPRequestHandler):
        protocol_version = "HTTP/1.1"

        def log_message(self, *args):  # silence
            pass

        def _send(self, code: int, payload: dict) -> None:
            raw = json.dumps(payload).encode("utf-8")
            self.send_response(code)
            self.send_header("Content-Type", "application/json")
            self.send_header("Content-Length", str(len(raw)))
            self.end_headers()
            self.wfile.write(raw)

        def _body(self) -> dict:
            length = int(self.headers.get("Content-Length") or 0)
            return json.loads(self.rfile.read(length) or b"{}")

        def do_GET(self):  # noqa: N802 - http.server API
            from urllib.parse import parse_qs, urlparse

            parsed = urlparse(self.path)
            path, params = parsed.path, {k: v[0] for k, v in parse_qs(parsed.query).items()}
            if path == "/api/latest":
                return self._send(200, {"epoch": chain.epoch, "current_epoch": chain.epoch})
            if path == "/api/runtime/jobs":
                return self._send(200, chain.listing(params))
            parts = [p for p in path.split("/") if p]
            if len(parts) == 4 and parts[:2] == ["api", "runtime"] and parts[3] == "jobs":
                runtime_id = parts[2]
                jobs = [dict(j) for j in chain.jobs.values() if j["runtime_id"] == runtime_id]
                return self._send(200, {"runtime_id": runtime_id, "jobs": jobs})
            if len(parts) == 3 and parts[:2] == ["api", "runtime"]:
                runtime = chain.runtimes.get(parts[2])
                if runtime is None:
                    return self._send(404, {"ok": False, "error": "not found"})
                return self._send(200, {"ok": True, "runtime": runtime})
            if len(parts) == 3 and parts[:2] == ["api", "account"]:
                account = chain.accounts.get(parts[2])
                if account is None:
                    return self._send(404, {"ok": False, "error": "not found"})
                return self._send(200, {"account": parts[2], "keys": account})
            return self._send(404, {"ok": False, "error": f"no route {path}"})

        def do_POST(self):  # noqa: N802 - http.server API
            path = self.path.split("?")[0]
            body = self._body()
            if path == "/api/runtime/job/enqueue":
                error = chain.enqueue(body)
            elif path == "/api/runtime/job/claim":
                error = chain.claim(body)
            elif path == "/api/runtime/job/attest":
                error = chain.attest(body)
            elif path == "/api/runtime/register":
                error = chain.register(body)
            elif path == "/api/runtime/deploy":
                error = chain.deploy(body)
            elif path == "/api/account/create":
                chain.accounts[body["account"]] = dict(body.get("keys") or {})
                chain.trace("account_create", account=body["account"])
                error = None
            else:
                return self._send(404, {"ok": False, "error": f"no route {path}"})
            if error:
                return self._send(200, {"accepted": False, "hash": None, "error": error})
            return self._send(200, {"accepted": True, "hash": "h" * 64, "error": None})

    return NodeHandler


# ── fixtures ─────────────────────────────────────────────────────────────────

def read_trace(path: Path) -> list[dict]:
    if not Path(path).exists():
        return []
    return [json.loads(line) for line in Path(path).read_text(encoding="utf-8").splitlines() if line]


@pytest.fixture
def trace_path(tmp_path) -> Path:
    return tmp_path / "trace.jsonl"


@pytest.fixture
def chain(trace_path) -> FakeChain:
    return FakeChain(trace_path=trace_path)


@pytest.fixture
def node(chain):
    server = ThreadingHTTPServer(("127.0.0.1", 0), _make_handler(chain))
    thread = threading.Thread(target=server.serve_forever, daemon=True)
    thread.start()
    try:
        yield f"http://127.0.0.1:{server.server_address[1]}"
    finally:
        server.shutdown()
        server.server_close()


@pytest.fixture
def signer():
    from hone_gpu_host.signing import Signer

    return Signer(bytes([1] * 32))


@pytest.fixture
def host_account(chain, signer) -> str:
    chain.accounts["host-a"] = {"posting": signer.pubkey_hex}
    return "host-a"


@pytest.fixture
def lease_script() -> Path:
    return Path(__file__).with_name("fake_gpu_lease.py")


@pytest.fixture
def lease_control(tmp_path) -> Path:
    path = tmp_path / "lease-control.json"
    path.write_text(json.dumps({"waiting": 0, "no_turn": False, "holder": "birderlands-art-1"}),
                    encoding="utf-8")
    return path


@pytest.fixture
def runtime_dir(tmp_path) -> Path:
    """One runnable GIF-less 'render': a python script that writes an output file."""
    root = tmp_path / "runtimes"
    root.mkdir()
    artifact = root / "selftest.py"
    artifact.write_text(
        "import argparse, pathlib\n"
        "p = argparse.ArgumentParser()\n"
        "p.add_argument('--payload', default='')\n"
        "p.add_argument('--out', required=True)\n"
        "a = p.parse_args()\n"
        "payload = pathlib.Path(a.payload).read_text() if a.payload else 'no-payload'\n"
        "out = pathlib.Path(a.out)\n"
        "out.mkdir(parents=True, exist_ok=True)\n"
        "(out / 'frame.txt').write_text('rendered:' + payload)\n"
        "print('rendered')\n",
        encoding="utf-8",
    )
    registry = {
        "rt-selftest": {
            "kind": "render_command",
            "artifact": str(artifact),
            "command": [sys.executable, "{artifact}", "--payload", "{payload}", "--out", "{outdir}"],
            "outputs": ["*.txt"],
        }
    }
    (root / "runtimes.json").write_text(json.dumps(registry), encoding="utf-8")
    return root


@pytest.fixture
def cfg(tmp_path, node, runtime_dir, lease_script, lease_control, trace_path, monkeypatch):
    from hone_gpu_host.config import Config

    monkeypatch.setenv("HONE_TEST_LEASE_CONTROL", str(lease_control))
    monkeypatch.setenv("HONE_TEST_TRACE", str(trace_path))
    cfg = Config()
    cfg.node_url = node
    cfg.host_id = "host-a"
    cfg.chain_id = "hone-testnet"
    cfg.key_file = tmp_path / "host.key"
    cfg.key_file.write_text("01" * 32 + "\n", encoding="utf-8")
    cfg.lease_python = sys.executable
    cfg.lease_script = str(lease_script)
    cfg.tenant = "hone-gpu-host-test"
    cfg.work_dir = tmp_path / "work"
    cfg.log_file = tmp_path / "logs" / "hone-gpu-host.jsonl"
    cfg.marker_dir = tmp_path / "marks"
    cfg.runtimes_file = runtime_dir / "runtimes.json"
    cfg.poll_secs = 0.01
    cfg.heartbeat_secs = 0.01
    cfg.validate()
    return cfg


@pytest.fixture
def client(cfg, signer):
    from hone_gpu_host.client import HoneClient

    return HoneClient(cfg.node_url, cfg.chain_id, signer=signer, account_id=cfg.host_id)


@pytest.fixture
def registry(cfg):
    from hone_gpu_host.runtimes import load_registry

    return load_registry(cfg.runtimes_path)


@pytest.fixture
def host(cfg, client, registry):
    from hone_gpu_host.host import Host, JsonlLog
    from hone_gpu_host.lease import GpuLine

    log = JsonlLog(cfg.log_file, cfg.host_id)
    line = GpuLine(cfg.lease_python, cfg.lease_script, cfg.tenant, cfg.marker_dir, log=log)
    return Host(cfg, client, line, registry, log)
