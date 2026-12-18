"""The runtime registry: what this host can run, and how to fingerprint it.

A runtime is a local spec keyed by the on-chain `runtime_id`. Three kinds ship:

    render_command   run a command with the payload, hold the card for it
                     (Blender/ffmpeg/torch scripts - anything that renders)
    comfy_workflow   drive a ComfyUI server through /prompt + /history
    llama_batch      send a file of prompts to a llama-server /completion

`artifact` is the file whose SHA-256 the host attests as `runtime_sha`. Register
the runtime on chain with `manifest_cid` equal to that same `sha256:<hex>`
string and the node's own check ("runtime_sha must match manifest_cid") proves
the host ran the registered code. The host refuses to claim a job whose runtime
manifest does not match the artifact it has on disk, so a mismatch is caught
before a lease is taken, not after the GPU time is spent.

Specs are read from <work_dir>/runtimes.json (override: HONE_GPU_RUNTIMES):

    {
      "rt-gpu-selftest": {
        "kind": "render_command",
        "artifact": "X:\\\\ferry\\\\hone-data\\\\gpu-jobs\\\\selftest.py",
        "command": ["X:\\\\Python\\\\python.exe", "{artifact}",
                    "--payload", "{payload}", "--out", "{outdir}"],
        "outputs": ["*.txt"]
      }
    }
"""

from __future__ import annotations

import hashlib
import json
import os
from dataclasses import dataclass, field
from pathlib import Path

KINDS = ("render_command", "comfy_workflow", "llama_batch")


class SpecError(ValueError):
    pass


@dataclass
class RuntimeSpec:
    runtime_id: str
    kind: str
    artifact: Path
    raw: dict = field(default_factory=dict)

    @property
    def manifest(self) -> str:
        """The value to register as `manifest_cid`, and to attest as `runtime_sha`."""
        return "sha256:" + sha256_file(self.artifact)


def sha256_file(path: Path) -> str:
    digest = hashlib.sha256()
    with open(path, "rb") as fh:
        for chunk in iter(lambda: fh.read(1024 * 1024), b""):
            digest.update(chunk)
    return digest.hexdigest()


def sha256_bytes(data: bytes) -> str:
    return hashlib.sha256(data).hexdigest()


def load_registry(path: Path, require_artifacts: bool = True) -> dict:
    """runtime_id -> RuntimeSpec. A spec whose artifact is missing is an error:
    claiming work we cannot run would strand a job on the chain."""
    if not Path(path).exists():
        return {}
    raw = json.loads(Path(path).read_text(encoding="utf-8"))
    registry: dict[str, RuntimeSpec] = {}
    for runtime_id, spec in raw.items():
        if not isinstance(spec, dict):
            raise SpecError(f"runtime '{runtime_id}' must be an object")
        kind = spec.get("kind")
        if kind not in KINDS:
            raise SpecError(f"runtime '{runtime_id}': kind must be one of {KINDS}, got {kind!r}")
        artifact = spec.get("artifact")
        if not artifact:
            raise SpecError(f"runtime '{runtime_id}': artifact is required")
        artifact_path = Path(os.path.expandvars(os.path.expanduser(str(artifact))))
        if require_artifacts and not artifact_path.is_file():
            raise SpecError(f"runtime '{runtime_id}': artifact not found: {artifact_path}")
        registry[runtime_id] = RuntimeSpec(runtime_id, kind, artifact_path, spec)
    return registry


# ── commitments ──────────────────────────────────────────────────────────────

def commitment_of_files(paths: list[Path]) -> str:
    """One value over every output file: name and content, order-independent."""
    parts = []
    for path in sorted(paths, key=lambda p: p.name):
        parts.append(f"{path.name}:{sha256_file(path)}")
    return "sha256:" + sha256_bytes("\n".join(parts).encode("utf-8"))


def commitment_of_texts(texts: list[str]) -> str:
    return "sha256:" + sha256_bytes("\n".join(texts).encode("utf-8"))


def commitment_of_outputs(outputs: list[dict]) -> str:
    """ComfyUI outputs: [{filename, sha256}, ...] in a stable order."""
    parts = [f"{o['filename']}:{o['sha256']}" for o in sorted(outputs, key=lambda o: o["filename"])]
    return "sha256:" + sha256_bytes("\n".join(parts).encode("utf-8"))


# ── payloads ─────────────────────────────────────────────────────────────────

def resolve_payload(payload_cid: str | None, fs_gateway: str = "") -> bytes | None:
    """Turn a job's `payload_cid` into bytes.

    Accepted forms, in the order a host should prefer them:
      inline:<base64>     the payload travelled with the job
      file:<path>         a path on this host
      a bare existing path
      fs:<cid> | <cid>    fetched from HONE-FS/Hive through `fs_gateway`
    """
    if not payload_cid:
        return None
    if payload_cid.startswith("inline:"):
        import base64

        return base64.b64decode(payload_cid[len("inline:"):])
    if payload_cid.startswith("file:"):
        return Path(payload_cid[len("file:"):]).read_bytes()
    candidate = Path(payload_cid)
    if candidate.is_file():
        return candidate.read_bytes()
    cid = payload_cid[len("fs:"):] if payload_cid.startswith("fs:") else payload_cid
    if not fs_gateway:
        raise SpecError(
            f"payload '{payload_cid}' is not inline and no HONE_GPU_FS_GATEWAY is set"
        )
    import urllib.request

    url = fs_gateway.rstrip("/") + "/" + cid
    with urllib.request.urlopen(url, timeout=120) as resp:  # noqa: S310 - configured gateway
        return resp.read()
