"""The whole lifecycle, in the order a new host walks it.

    key -> account -> bootstrap (register + deploy) -> enqueue -> claim -> lease
        -> run -> attest -> completed

Nothing is faked except the node process itself (it verifies the signatures) and
the GPU card (the fake line still has gpu_lease.py's real exit codes).
"""

from __future__ import annotations

import argparse
import base64
import json

from conftest import read_trace
from hone_gpu_host import cli


def _bootstrap_args(cfg):
    return argparse.Namespace(bond=5 * 10 ** 10)


def test_bootstrap_registers_and_deploys_then_a_job_runs_end_to_end(
        cfg, chain, client, registry, host, trace_path, host_account):
    assert cli.cmd_bootstrap(cfg, _bootstrap_args(cfg)) == 0
    runtime = chain.runtimes["rt-selftest"]
    assert runtime["status"] == "deployed"
    assert runtime["host_id"] == cfg.host_id
    assert runtime["manifest_cid"] == registry["rt-selftest"].manifest
    assert [e["event"] for e in read_trace(trace_path)] == ["register", "deploy"]

    payload = base64.b64encode(b"frame-0001").decode()
    client.enqueue("job-e2e", "rt-selftest", "gpu/render",
                   due_epoch=client.current_epoch() + 100, payload_cid="inline:" + payload)
    assert chain.jobs["job-e2e"]["status"] == "queued"

    assert host.work_once() is True

    job = chain.jobs["job-e2e"]
    assert job["status"] == "completed"
    attestation = chain.attests[job["attestation_id"]]
    assert attestation["runtime_sha"] == registry["rt-selftest"].manifest
    outputs = job_dir_outputs(cfg)
    assert outputs == {"frame.txt": "rendered:frame-0001"}


def job_dir_outputs(cfg):
    found = {}
    for path in (cfg.work_dir / "jobs").rglob("frame.txt"):
        found[path.name] = path.read_text(encoding="utf-8")
    return found


def test_bootstrap_is_idempotent(cfg, chain, host_account):
    assert cli.cmd_bootstrap(cfg, _bootstrap_args(cfg)) == 0
    assert cli.cmd_bootstrap(cfg, _bootstrap_args(cfg)) == 0
    assert chain.runtimes["rt-selftest"]["status"] == "deployed"


def test_bootstrap_refuses_a_manifest_that_does_not_match_the_artifact(
        cfg, chain, host_account, capsys):
    chain.add_runtime("rt-selftest", "sha256:" + "e" * 64)   # on chain: different code
    chain.runtimes["rt-selftest"]["status"] = "registered"
    assert cli.cmd_bootstrap(cfg, _bootstrap_args(cfg)) == 1
    assert "different manifest" in capsys.readouterr().out


def test_register_below_the_bond_floor_is_refused(cfg, client, host_account):
    import pytest

    from hone_gpu_host.client import NodeError

    with pytest.raises(NodeError) as exc:
        client.register_runtime("rt-cheap", "sha256:" + "1" * 64, bond=1)
    assert "below minimum" in str(exc.value)


def test_only_the_owner_can_deploy(cfg, client, chain, host_account):
    import pytest

    from hone_gpu_host.client import NodeError

    chain.add_runtime("rt-other", "sha256:" + "2" * 64)
    chain.runtimes["rt-other"]["owner"] = "alice"
    with pytest.raises(NodeError) as exc:
        client.deploy_runtime("rt-other", cfg.host_id)
    assert "only the runtime owner" in str(exc.value)


def test_dry_run_enqueue_prints_the_signed_message(cfg, capsys, host_account):
    args = argparse.Namespace(runtime="rt-selftest", job_class="gpu/render", payload=None,
                              fee=0, job_id="job-dry", due_epochs=10, dry_run=True)
    assert cli.cmd_enqueue(cfg, args) == 0
    message = capsys.readouterr().out.strip()
    assert message.startswith('{"chain_id":"hone-testnet","entry":"{\\"type\\":\\"RUNTIME_JOB_ENQUEUE')
    assert json.loads(message)["entry"].startswith('{"type":"RUNTIME_JOB_ENQUEUE"')
