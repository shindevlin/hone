"""claim -> lease -> attest, yielding between jobs, and lease recovery.

Everything here runs the real host against the real protocol: the fake node
verifies ed25519 signatures and enforces the node's job rules, and the fake GPU
line keeps gpu_lease.py's real exit codes, including "no turn" (exit 0 without
running the command).
"""

from __future__ import annotations

import base64
import json

from conftest import read_trace


def _manifest(registry) -> str:
    return registry["rt-selftest"].manifest


def _setup(chain, registry, job_id="job-1", payload="hello-frame", cls="gpu/render",
           enqueued_epoch=None):
    chain.add_runtime("rt-selftest", _manifest(registry))
    chain.add_job(job_id, "rt-selftest", job_class=cls,
                  payload_cid="inline:" + base64.b64encode(payload.encode()).decode(),
                  enqueued_epoch=enqueued_epoch)
    return chain.jobs[job_id]


def _events(trace_path, *names):
    return [e for e in read_trace(trace_path) if e["event"] in names]


def test_claim_lease_attest_in_order(chain, host, registry, trace_path, cfg,
                                     host_account):
    _setup(chain, registry)

    assert host.work_once() is True

    order = [e["event"] for e in read_trace(trace_path)
             if e["event"] in ("waiting", "claim", "lease_start", "lease_end", "attest")]
    assert order == ["waiting", "claim", "lease_start", "lease_end", "attest"], order

    job = chain.jobs["job-1"]
    assert job["status"] == "completed"
    assert job["claimed_by"] == "host-a"
    attestation = chain.attests[job["attestation_id"]]
    assert attestation["runtime_sha"] == _manifest(registry)
    assert attestation["output_commitment"].startswith("sha256:")

    # The commitment covers the file the runtime really wrote.
    jobdir = next((cfg.work_dir / "jobs").iterdir())
    frame = jobdir / "frame.txt"
    assert frame.read_text() == "rendered:hello-frame"

    # Every job takes the host's fixed base priority, under its own
    # per-job ticket (Josh's 10 Dec rule: queue-jump, never aged).
    lease = _events(trace_path, "lease_start")[0]
    assert lease["prio"] == cfg.base_prio
    assert lease["tenant"] == host.tenant_for({"job_id": "job-1"})


def test_log_has_no_payload_and_no_key(chain, host, registry, cfg, host_account, signer):
    _setup(chain, registry, payload="SECRET-PAYLOAD-TEXT")
    host.work_once()
    log = cfg.log_file.read_text(encoding="utf-8")
    assert "SECRET-PAYLOAD-TEXT" not in log
    assert signer.pubkey_hex not in log
    events = [json.loads(line)["event"] for line in log.splitlines()]
    assert {"claimed", "job_finished", "attested"} <= set(events)


def test_yields_between_jobs_when_a_more_urgent_ticket_waits(
        chain, host, registry, trace_path, lease_control, host_account, cfg):
    _setup(chain, registry, "job-1", enqueued_epoch=chain.epoch - 10)
    _setup(chain, registry, "job-2", enqueued_epoch=chain.epoch - 5)

    assert host.work_once() is True          # job-1 runs and completes
    assert chain.jobs["job-1"]["status"] == "completed"

    lease_control.write_text(json.dumps({"waiting": 1, "no_turn": False}), encoding="utf-8")
    assert host.work_once() is False         # yields: nothing claimed, nothing run
    assert chain.jobs["job-2"]["status"] == "queued"
    assert [e for e in _events(trace_path, "claim") if e["job_id"] == "job-2"] == []
    yields = _events(trace_path, "waiting")
    # Fixed base priority, never aged: job-2's age (5 epochs) does not change it.
    assert yields and yields[-1]["than"] == cfg.base_prio

    lease_control.write_text(json.dumps({"waiting": 0, "no_turn": False}), encoding="utf-8")
    assert host.work_once() is True
    assert chain.jobs["job-2"]["status"] == "completed"
    assert len(_events(trace_path, "lease_start")) == 2


def test_a_live_lease_on_another_host_is_never_taken(chain, host, registry, host_account):
    _setup(chain, registry)
    chain.jobs["job-1"].update({"status": "claimed", "claimed_by": "host-b",
                               "lease_id": "lease-b"})
    chain.leases["lease-b"] = {"lease_id": "lease-b", "job_id": "job-1", "host_id": "host-b",
                               "status": "active", "expires_epoch": chain.epoch + 50}
    assert host.next_job() is None


def test_expired_lease_is_recovered_and_the_job_still_completes(
        chain, host, registry, host_account):
    _setup(chain, registry)
    chain.jobs["job-1"].update({"status": "claimed", "claimed_by": "host-b",
                               "lease_id": "lease-b"})
    chain.leases["lease-b"] = {"lease_id": "lease-b", "job_id": "job-1", "host_id": "host-b",
                               "status": "active", "expires_epoch": chain.epoch - 1}

    assert host.work_once() is True
    job = chain.jobs["job-1"]
    assert job["status"] == "completed"
    assert job["claimed_by"] == "host-a"
    assert job["reclaim_count"] == 1
    assert chain.leases["lease-b"]["status"] == "expired"
    assert chain.leases["lease-b"]["superseded_by_lease"].startswith("host-a-")


def test_no_turn_leaves_the_job_claimable_and_is_not_attested(
        chain, host, registry, lease_control, host_account):
    _setup(chain, registry)
    lease_control.write_text(json.dumps({"waiting": 0, "no_turn": True}), encoding="utf-8")

    assert host.work_once() is True
    job = chain.jobs["job-1"]
    assert job["status"] == "claimed"          # claim kept, nothing attested
    assert chain.attests == {}
    assert host.state["jobs"]["job-1"]["last_outcome"] == "no_turn"

    # Once that lease has run out, the same host reclaims and finishes the job.
    chain.leases[job["lease_id"]]["expires_epoch"] = chain.epoch - 1
    lease_control.write_text(json.dumps({"waiting": 0, "no_turn": False}), encoding="utf-8")
    assert host.work_once() is True
    assert chain.jobs["job-1"]["status"] == "completed"
    assert len(chain.attests) == 1


def test_job_for_a_runtime_this_host_cannot_run_is_left_alone(chain, host, registry,
                                                              trace_path, host_account):
    chain.add_runtime("rt-somebody-else", "sha256:" + "0" * 64)
    chain.add_job("job-x", "rt-somebody-else")
    assert host.work_once() is False
    assert chain.jobs["job-x"]["status"] == "queued"
    assert _events(trace_path, "lease_start") == []


def test_manifest_mismatch_is_caught_before_the_gpu_is_taken(chain, host, registry,
                                                            trace_path, cfg, host_account):
    chain.add_runtime("rt-selftest", "sha256:" + "f" * 64)   # registered code differs
    chain.add_job("job-1", "rt-selftest")
    assert host.work_once() is False
    assert chain.jobs["job-1"]["status"] == "queued"
    assert _events(trace_path, "lease_start") == []
    assert "runtime_manifest_mismatch" in cfg.log_file.read_text(encoding="utf-8")


def test_priority_is_the_fixed_base_prio_never_aged(host):
    assert host.priority_for({"age_epochs": 0}) == host.cfg.base_prio
    assert host.priority_for({"age_epochs": 20}) == host.cfg.base_prio
    assert host.priority_for({"age_epochs": 500}) == host.cfg.base_prio


def test_tenant_for_is_per_job_under_the_configured_prefix(host):
    first = host.tenant_for({"job_id": "a/b"})
    assert first.startswith(f"{host.cfg.tenant}-")
    assert first == host.tenant_for({"job_id": "a/b"})
    assert first != host.tenant_for({"job_id": "a-b"})
    assert host.tenant_for({"job_id": "a" * 81 + "x"}) != host.tenant_for({"job_id": "a" * 81 + "y"})


def test_artifact_digest_is_what_gets_attested(registry):
    from hone_gpu_host.runtimes import sha256_file

    spec = registry["rt-selftest"]
    assert spec.manifest == "sha256:" + sha256_file(spec.artifact)


def test_mempool_acceptance_does_not_start_gpu_work(chain, host, registry, trace_path, monkeypatch):
    _setup(chain, registry)
    monkeypatch.setattr(host.client, "claim", lambda *args: {"accepted": True})
    assert host.work_once() is False
    assert chain.jobs["job-1"]["status"] == "queued"
    assert not _events(trace_path, "lease_start", "attest")
    assert host.work_once() is False
    assert len(host.pending_claims) == 1
