"""The GPU line adapter: exit codes, the marker, and yielding.

`gpu_lease.py run` exits 0 in three different situations - the command ran and
succeeded, no turn came within --max-wait, and the tenant was already queued -
and only the first one means work happened. These tests pin that the host can
tell them apart, because attesting for a job that never ran would be a lie on
the chain.
"""

from __future__ import annotations

import json
import sys

import pytest
from conftest import read_trace

from hone_gpu_host.lease import GpuLine


def _line(cfg, lease_script, marker_dir, max_wait=None):
    return GpuLine(sys.executable, str(lease_script), cfg.tenant, marker_dir, max_wait=max_wait)


def _control(lease_control, **fields):
    lease_control.write_text(json.dumps(fields), encoding="utf-8")


def test_run_works_from_an_unrelated_working_directory(
        cfg, lease_script, lease_control, tmp_path, monkeypatch):
    """The scheduled task may start us anywhere; `-m hone_gpu_host...` must still
    import, which is what PYTHONPATH injection in GpuLine._exec guarantees."""
    _control(lease_control, waiting=0, no_turn=False)
    elsewhere = tmp_path / "elsewhere"
    elsewhere.mkdir()
    monkeypatch.chdir(elsewhere)
    monkeypatch.delenv("PYTHONPATH", raising=False)
    out = GpuLine(sys.executable, str(lease_script), cfg.tenant,
                  tmp_path / "m").run(
        [sys.executable, "-m", "hone_gpu_host.run_job", "--help"],
        prio=60, marker_name="cwd")
    assert out.ran is True
    assert out.returncode == 0, out.stderr


def test_waiting_reflects_the_line(cfg, lease_script, lease_control, tmp_path):
    _control(lease_control, waiting=1)
    assert _line(cfg, lease_script, tmp_path / "m").waiting_above(60) is True
    _control(lease_control, waiting=0)
    assert _line(cfg, lease_script, tmp_path / "m").waiting_above(60) is False


def test_waiting_on_a_broken_line_does_not_stop_work(cfg, tmp_path):
    line = GpuLine(sys.executable, str(tmp_path / "missing.py"), "t", tmp_path / "m")
    assert line.waiting_above(60) is False


def test_run_executes_the_command_and_records_the_marker(
        cfg, lease_script, lease_control, tmp_path, trace_path):
    _control(lease_control, waiting=0, no_turn=False)
    line = _line(cfg, lease_script, tmp_path / "marks")
    out = line.run([sys.executable, "-c", "print('ran under the card')"],
                   prio=64, marker_name="lease-1")
    assert out.ran is True
    assert out.returncode == 0
    assert out.ok is True
    assert "ran under the card" in out.stdout
    assert out.marker["exit_code"] == 0
    starts = [e for e in read_trace(trace_path) if e["event"] == "lease_start"]
    assert starts and starts[0]["prio"] == 64
    assert starts[0]["tenant"] == cfg.tenant


def test_no_turn_is_not_success_however_the_exit_code_reads(
        cfg, lease_script, lease_control, tmp_path):
    _control(lease_control, waiting=0, no_turn=True)
    line = _line(cfg, lease_script, tmp_path / "marks", max_wait=5)
    out = line.run([sys.executable, "-c", "print('must not run')"], prio=60,
                   marker_name="lease-2")
    assert out.ran is False
    assert out.ok is False
    assert "must not run" not in out.stdout
    assert out.marker is None


def test_already_queued_tenant_is_not_a_run(cfg, lease_script, lease_control, tmp_path):
    _control(lease_control, waiting=0, no_turn=False, already_queued=True)
    out = _line(cfg, lease_script, tmp_path / "marks").run(
        [sys.executable, "-c", "print('must not run')"], prio=60, marker_name="lease-3")
    assert out.ran is False
    assert "must not run" not in out.stdout


def test_a_failing_command_is_reported_but_did_run(
        cfg, lease_script, lease_control, tmp_path):
    _control(lease_control, waiting=0, no_turn=False)
    out = _line(cfg, lease_script, tmp_path / "marks").run(
        [sys.executable, "-c", "raise SystemExit(3)"], prio=60, marker_name="lease-4")
    assert out.ran is True
    assert out.returncode == 3
    assert out.ok is False


def test_marker_carries_timings_only_never_the_command(
        cfg, lease_script, lease_control, tmp_path):
    _control(lease_control, waiting=0, no_turn=False)
    marker_dir = tmp_path / "marks"
    _line(cfg, lease_script, marker_dir).run(
        [sys.executable, "-c", "print('payload-path-secret-xyz')"], prio=60,
        marker_name="lease-5")
    raw = (marker_dir / "lease-5.json").read_text(encoding="utf-8")
    assert "payload-path-secret-xyz" not in raw
    assert set(json.loads(raw)) <= {"started_at", "finished_at", "pid", "exit_code", "host"}


def test_status_passes_through_the_line(cfg, lease_script, lease_control, tmp_path):
    _control(lease_control, waiting=0, no_turn=False, holder="birderlands-art-1")
    status = _line(cfg, lease_script, tmp_path / "m").status()
    assert status["entries"][0]["id"] == "birderlands-art-1"
    assert status["entries"][0]["holder"] is True


def test_marker_name_is_safe_for_a_filename(cfg, lease_script, lease_control, tmp_path):
    _control(lease_control, waiting=0, no_turn=False)
    line = _line(cfg, lease_script, tmp_path / "marks")
    out = line.run([sys.executable, "-c", "pass"], prio=60,
                   marker_name="host-a/job:1 ../../etc/passwd")
    assert out.ran is True
    files = list((tmp_path / "marks").iterdir())
    assert len(files) == 1
    assert files[0].parent == tmp_path / "marks"


@pytest.mark.parametrize("prio", [0, 60, 99])
def test_priority_is_passed_through(prio, cfg, lease_script, lease_control, tmp_path, trace_path):
    _control(lease_control, waiting=0, no_turn=False)
    _line(cfg, lease_script, tmp_path / "m").run([sys.executable, "-c", "pass"],
                                                prio=prio, marker_name=f"p{prio}")
    starts = [e for e in read_trace(trace_path) if e["event"] == "lease_start"]
    assert starts[-1]["prio"] == prio
