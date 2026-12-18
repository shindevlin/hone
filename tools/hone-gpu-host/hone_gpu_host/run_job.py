"""Run exactly one job, inside the lease. Writes result.json for the host.

    python -m hone_gpu_host.run_job --job <job-dir>

<job-dir> holds `spec.json` (the runtime spec plus the job's payload path) and
receives `result.json` plus any files the runtime produced. Running the work in
this subprocess, under `gpu_lease.py run`, means the card is held for the whole
job - including HTTP waits against ComfyUI or llama-server - and released when
this process exits.

Nothing here prints or stores a key; it never sees one.
"""

from __future__ import annotations

import argparse
import json
import subprocess
import sys
import time
import urllib.error
import urllib.parse
import urllib.request
from pathlib import Path

from .runtimes import commitment_of_files, commitment_of_outputs, commitment_of_texts, sha256_bytes


def _post(url: str, body: dict, timeout: float = 120) -> dict:
    data = json.dumps(body).encode("utf-8")
    req = urllib.request.Request(
        url, data=data, method="POST", headers={"Content-Type": "application/json"}
    )
    with urllib.request.urlopen(req, timeout=timeout) as resp:
        return json.loads(resp.read().decode("utf-8") or "{}")


def _get_bytes(url: str, timeout: float = 300) -> bytes:
    with urllib.request.urlopen(url, timeout=timeout) as resp:  # noqa: S310 - configured local server
        return resp.read()


def _fill_placeholders(value, payload: dict):
    if isinstance(value, str):
        for key, replacement in payload.items():
            value = value.replace("{{payload." + str(key) + "}}", str(replacement))
        return value
    if isinstance(value, list):
        return [_fill_placeholders(v, payload) for v in value]
    if isinstance(value, dict):
        return {k: _fill_placeholders(v, payload) for k, v in value.items()}
    return value


# ── render_command ───────────────────────────────────────────────────────────

def run_render_command(spec: dict, payload_path: Path | None, outdir: Path, timeout: float) -> dict:
    artifact = Path(spec["artifact"])
    mapping = {
        "{artifact}": str(artifact),
        "{payload}": str(payload_path) if payload_path else "",
        "{outdir}": str(outdir),
    }
    argv = []
    for token in spec.get("command") or [str(artifact)]:
        for key, value in mapping.items():
            token = token.replace(key, value)
        argv.append(token)
    started = time.time()
    try:
        proc = subprocess.run(argv, capture_output=True, text=True, timeout=timeout)
    except OSError as exc:
        return {"ok": False, "error": f"could not start the render command: {exc}"}
    (outdir / "stdout.txt").write_text(proc.stdout or "", encoding="utf-8")
    if proc.stderr:
        (outdir / "stderr.txt").write_text(proc.stderr, encoding="utf-8")
    if proc.returncode != 0:
        return {"ok": False, "error": f"command exited {proc.returncode}",
                "stderr_tail": (proc.stderr or "")[-800:]}

    files: list[Path] = []
    for pattern in spec.get("outputs") or []:
        files.extend(sorted(outdir.glob(pattern)))
    files = [f for f in files if f.is_file() and f.name not in ("spec.json", "result.json")]
    if files:
        commitment = commitment_of_files(files)
        names = [f.name for f in files]
    else:
        commitment = commitment_of_texts([proc.stdout or ""])
        names = ["stdout.txt"]
    return {"ok": True, "commitment": commitment, "outputs": names,
            "detail": {"exit_code": proc.returncode, "seconds": round(time.time() - started, 3)}}


# ── comfy_workflow ───────────────────────────────────────────────────────────

def run_comfy_workflow(spec: dict, payload_path: Path | None, outdir: Path, timeout: float) -> dict:
    artifact = Path(spec["artifact"])
    workflow_path = Path(spec.get("workflow", artifact.name))
    if not workflow_path.is_absolute():
        workflow_path = artifact.parent / workflow_path
    workflow = json.loads(workflow_path.read_text(encoding="utf-8"))
    payload = {}
    if payload_path and payload_path.suffix.lower() == ".json":
        payload = json.loads(payload_path.read_text(encoding="utf-8"))
    workflow = _fill_placeholders(workflow, payload)

    server = spec.get("server", "http://127.0.0.1:8188").rstrip("/")
    queued = _post(server + "/prompt",
                   {"prompt": workflow, "client_id": spec.get("client_id", "hone-gpu-host")})
    prompt_id = queued.get("prompt_id")
    if not prompt_id:
        return {"ok": False, "error": f"ComfyUI refused the workflow: {queued}"}

    deadline = time.time() + timeout
    history = None
    while time.time() < deadline:
        try:
            data = json.loads(_get_bytes(f"{server}/history/{prompt_id}", timeout=60).decode("utf-8"))
        except urllib.error.HTTPError:
            data = {}
        if prompt_id in data:
            history = data[prompt_id]
            break
        time.sleep(2)
    if history is None:
        return {"ok": False, "error": f"ComfyUI produced no history for {prompt_id} within {timeout}s"}
    status = history.get("status", {})
    if status.get("status_str") == "error":
        return {"ok": False, "error": "ComfyUI reported an error", "detail": status}

    outputs = []
    for node in (history.get("outputs") or {}).values():
        for image in node.get("images", []) or []:
            query = urllib.parse.urlencode({
                "filename": image.get("filename", ""),
                "subfolder": image.get("subfolder", ""),
                "type": image.get("type", "output"),
            })
            raw = _get_bytes(f"{server}/view?{query}")
            name = Path(image.get("filename", "image.png")).name
            (outdir / name).write_bytes(raw)
            outputs.append({"filename": name, "sha256": sha256_bytes(raw)})
    if not outputs:
        return {"ok": False, "error": "ComfyUI produced no images"}
    return {"ok": True, "commitment": commitment_of_outputs(outputs),
            "outputs": [o["filename"] for o in outputs],
            "detail": {"prompt_id": prompt_id, "nodes": len(workflow)}}


# ── llama_batch ──────────────────────────────────────────────────────────────

def run_llama_batch(spec: dict, payload_path: Path | None, outdir: Path, timeout: float) -> dict:
    if payload_path is None:
        return {"ok": False, "error": "llama_batch needs a payload file of prompts"}
    prompts = [line.strip() for line in payload_path.read_text(encoding="utf-8").splitlines()
               if line.strip()]
    if not prompts:
        return {"ok": False, "error": "payload has no prompts"}
    server = spec.get("server", "http://127.0.0.1:8080").rstrip("/")
    n_predict = int(spec.get("n_predict", 256))
    texts = []
    for prompt in prompts:
        body = {
            "prompt": prompt,
            "n_predict": n_predict,
            "temperature": spec.get("temperature", 0),
            "stream": False,
        }
        if spec.get("model"):
            body["model"] = spec["model"]
        answer = _post(server + "/completion", body, timeout=timeout)
        texts.append(str(answer.get("content", "")))
    out_file = outdir / "completions.txt"
    out_file.write_text("\n\n".join(texts), encoding="utf-8")
    return {"ok": True, "commitment": commitment_of_texts(texts),
            "outputs": [out_file.name], "detail": {"prompts": len(prompts)}}


RUNNERS = {
    "render_command": run_render_command,
    "comfy_workflow": run_comfy_workflow,
    "llama_batch": run_llama_batch,
}


def main(argv: list) -> int:
    parser = argparse.ArgumentParser(prog="hone_gpu_host.run_job")
    parser.add_argument("--job", required=True, help="job directory holding spec.json")
    args = parser.parse_args(argv)
    jobdir = Path(args.job)
    spec = json.loads((jobdir / "spec.json").read_text(encoding="utf-8"))
    payload_path = Path(spec["payload_path"]) if spec.get("payload_path") else None
    timeout = float(spec.get("timeout_secs", 3600))
    runner = RUNNERS.get(spec.get("kind", ""))
    if runner is None:
        result = {"ok": False, "error": f"unknown runtime kind {spec.get('kind')!r}"}
    else:
        try:
            result = runner(spec, payload_path, jobdir, timeout)
        except subprocess.TimeoutExpired:
            result = {"ok": False, "error": f"runtime timed out after {timeout}s"}
        except Exception as exc:  # noqa: BLE001 - report, never crash the lease
            result = {"ok": False, "error": f"{type(exc).__name__}: {exc}"}
    result["runtime_id"] = spec.get("runtime_id")
    (jobdir / "result.json").write_text(json.dumps(result, indent=2), encoding="utf-8")
    print(json.dumps({"ok": result.get("ok"), "commitment": result.get("commitment"),
                      "error": result.get("error")}))
    return 0 if result.get("ok") else 1


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
