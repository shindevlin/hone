"""Runtime registry, commitments, payloads, and the two server-driven runtimes."""

from __future__ import annotations

import json
import threading
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer

import pytest

from hone_gpu_host import run_job, runtimes
from hone_gpu_host.runtimes import commitment_of_outputs, commitment_of_texts, sha256_bytes


# ── registry ─────────────────────────────────────────────────────────────────

def test_registry_loads_and_fingerprints(runtime_dir):
    registry = runtimes.load_registry(runtime_dir / "runtimes.json")
    spec = registry["rt-selftest"]
    assert spec.kind == "render_command"
    assert spec.manifest.startswith("sha256:")
    assert spec.manifest == "sha256:" + runtimes.sha256_file(spec.artifact)


def test_registry_rejects_an_unknown_kind(runtime_dir):
    path = runtime_dir / "bad.json"
    path.write_text(json.dumps({"rt": {"kind": "magic", "artifact": "x"}}), encoding="utf-8")
    with pytest.raises(runtimes.SpecError):
        runtimes.load_registry(path)


def test_registry_rejects_a_missing_artifact(runtime_dir):
    path = runtime_dir / "bad2.json"
    path.write_text(json.dumps({"rt": {"kind": "render_command",
                                      "artifact": str(runtime_dir / "nope.py")}}),
                    encoding="utf-8")
    with pytest.raises(runtimes.SpecError):
        runtimes.load_registry(path)


# ── commitments ──────────────────────────────────────────────────────────────

def test_file_commitment_is_order_independent(tmp_path):
    a = tmp_path / "a.txt"
    b = tmp_path / "b.txt"
    a.write_text("one")
    b.write_text("two")
    assert runtimes.commitment_of_files([a, b]) == runtimes.commitment_of_files([b, a])
    b.write_text("changed")
    assert runtimes.commitment_of_files([a, b]) != runtimes.commitment_of_files([a])


def test_text_commitment():
    assert commitment_of_texts(["x", "y"]) == commitment_of_texts(["x", "y"])
    assert commitment_of_texts(["x", "y"]) != commitment_of_texts(["y", "x"])


def test_comfy_commitment():
    outputs = [{"filename": "b.png", "sha256": "2"}, {"filename": "a.png", "sha256": "1"}]
    assert commitment_of_outputs(outputs) == commitment_of_outputs(list(reversed(outputs)))
    assert commitment_of_outputs(outputs).startswith("sha256:")


# ── payloads ─────────────────────────────────────────────────────────────────

def test_inline_payload():
    import base64

    assert runtimes.resolve_payload("inline:" + base64.b64encode(b"hi").decode()) == b"hi"


def test_file_payload(tmp_path):
    path = tmp_path / "p.txt"
    path.write_text("from a file")
    assert runtimes.resolve_payload(f"file:{path}") == b"from a file"
    assert runtimes.resolve_payload(str(path)) == b"from a file"


def test_no_payload():
    assert runtimes.resolve_payload(None) is None


def test_fs_payload_without_a_gateway_is_an_error():
    with pytest.raises(runtimes.SpecError):
        runtimes.resolve_payload("fs:bafybeigdyrzt")


# ── run_job against fake servers ────────────────────────────────────────────

class _Server:
    def __init__(self, handler):
        self.httpd = ThreadingHTTPServer(("127.0.0.1", 0), handler)
        threading.Thread(target=self.httpd.serve_forever, daemon=True).start()

    @property
    def url(self) -> str:
        return f"http://127.0.0.1:{self.httpd.server_address[1]}"

    def close(self):
        self.httpd.shutdown()
        self.httpd.server_close()


def _handler(routes):
    class Handler(BaseHTTPRequestHandler):
        def log_message(self, *args):
            pass

        def do_GET(self):  # noqa: N802
            body = routes["GET"].get(self.path.split("?")[0])
            if body is None:
                self.send_error(404)
                return
            self._send(body)

        def do_POST(self):  # noqa: N802
            length = int(self.headers.get("Content-Length") or 0)
            payload = json.loads(self.rfile.read(length) or b"{}")
            respond = routes["POST"].get(self.path.split("?")[0])
            if respond is None:
                self.send_error(404)
                return
            self._send(respond(payload))

        def _send(self, body):
            raw = body if isinstance(body, bytes) else json.dumps(body).encode()
            self.send_response(200)
            self.send_header("Content-Length", str(len(raw)))
            self.end_headers()
            self.wfile.write(raw)

    return Handler


def test_comfy_workflow_run(tmp_path):
    image = b"\x89PNG-fake"
    routes = {
        "GET": {
            "/history/p1": {"p1": {"status": {"status_str": "success"},
                                   "outputs": {"9": {"images": [
                                       {"filename": "portrait_001_.png", "subfolder": "",
                                        "type": "output"}]}}}},
            "/view": image,
        },
        "POST": {"/prompt": lambda body: {"prompt_id": "p1"}},
    }
    server = _Server(_handler(routes))
    try:
        artifact = tmp_path / "portrait.json"
        artifact.write_text(json.dumps({"3": {"class_type": "KSampler",
                                             "inputs": {"seed": "{{payload.seed}}"}}}),
                            encoding="utf-8")
        payload = tmp_path / "payload.json"
        payload.write_text(json.dumps({"seed": 4242}), encoding="utf-8")
        outdir = tmp_path / "out"
        outdir.mkdir()
        spec = {"artifact": str(artifact), "kind": "comfy_workflow",
                "server": server.url, "workflow": "portrait.json"}
        result = run_job.run_comfy_workflow(spec, payload, outdir, timeout=10)
        assert result["ok"] is True, result
        assert result["commitment"] == commitment_of_outputs(
            [{"filename": "portrait_001_.png", "sha256": sha256_bytes(image)}])
        assert (outdir / "portrait_001_.png").read_bytes() == image
    finally:
        server.close()


def test_llama_batch_run(tmp_path):
    routes = {
        "GET": {},
        "POST": {"/completion": lambda body: {"content": "echo:" + body["prompt"]}},
    }
    server = _Server(_handler(routes))
    try:
        artifact = tmp_path / "llama-server"
        artifact.write_text("binary")
        payload = tmp_path / "prompts.txt"
        payload.write_text("first\n\n second \n", encoding="utf-8")
        outdir = tmp_path / "out"
        outdir.mkdir()
        spec = {"artifact": str(artifact), "kind": "llama_batch", "server": server.url}
        result = run_job.run_llama_batch(spec, payload, outdir, timeout=10)
        assert result["ok"] is True, result
        assert result["commitment"] == commitment_of_texts(["echo:first", "echo:second"])
        assert (outdir / "completions.txt").read_text(encoding="utf-8") == (
            "echo:first\n\necho:second")
    finally:
        server.close()


def test_render_command_run(tmp_path, runtime_dir):
    import sys

    artifact = runtime_dir / "selftest.py"
    payload = tmp_path / "payload.bin"
    payload.write_text("body", encoding="utf-8")
    outdir = tmp_path / "out"
    outdir.mkdir()
    spec = {"artifact": str(artifact), "kind": "render_command",
            "command": [sys.executable, "{artifact}", "--payload", "{payload}",
                        "--out", "{outdir}"],
            "outputs": ["frame.txt"]}
    result = run_job.run_render_command(spec, payload, outdir, timeout=30)
    assert result["ok"] is True, result
    assert result["outputs"] == ["frame.txt"]
    assert result["commitment"] == runtimes.commitment_of_files([outdir / "frame.txt"])


def test_render_command_failure_is_reported(tmp_path):
    import sys

    outdir = tmp_path / "out"
    outdir.mkdir()
    artifact = tmp_path / "boom.py"
    artifact.write_text("import sys; sys.exit(9)", encoding="utf-8")
    spec = {"artifact": str(artifact), "kind": "render_command",
            "command": [sys.executable, "{artifact}"]}
    result = run_job.run_render_command(spec, None, outdir, timeout=30)
    assert result["ok"] is False
    assert "exited 9" in result["error"]


def test_unknown_kind_is_reported(tmp_path):
    jobdir = tmp_path / "job"
    jobdir.mkdir()
    (jobdir / "spec.json").write_text(json.dumps({"kind": "telepathy"}), encoding="utf-8")
    assert run_job.main(["--job", str(jobdir)]) == 1
    assert "unknown runtime kind" in (jobdir / "result.json").read_text(encoding="utf-8")
