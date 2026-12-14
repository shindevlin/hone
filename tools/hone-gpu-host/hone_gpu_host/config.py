"""Configuration for hone-gpu-host, from environment variables and flags.

Defaults are the beastly ones from SYSTEMDIRECTIVES section 3: the node in WSL
on 127.0.0.1:4242, the GPU line at X:\\ferry\\tools\\gpu-lease, data under
X:\\ferry\\hone-data. On a POSIX box the same names work with ~/ferry/... paths,
which is how the tests run.
"""

from __future__ import annotations

import os
import sys
from dataclasses import dataclass, field
from pathlib import Path


def _is_windows() -> bool:
    return sys.platform.startswith("win")


def ferry_root() -> Path:
    """X:\\ferry on beastly, ~/ferry elsewhere."""
    env = os.environ.get("FERRY_ROOT")
    if env:
        return Path(env)
    return Path("X:/ferry") if _is_windows() else Path.home() / "ferry"


def default_python() -> str:
    return os.environ.get("HONE_GPU_PYTHON") or ("X:\\Python\\python.exe" if _is_windows() else sys.executable)


def default_lease_script() -> str:
    env = os.environ.get("HONE_GPU_LEASE_SCRIPT")
    if env:
        return env
    return str(ferry_root() / "tools" / "gpu-lease" / "gpu_lease.py")


@dataclass
class Config:
    node_url: str = "http://127.0.0.1:4242"
    chain_id: str = "hone-testnet"
    host_id: str = ""
    key_file: Path = field(default_factory=lambda: Path.home() / ".hone" / "gpu-host.key")

    # the 3090 line
    #
    # Josh's 10 Dec rule: Hone's own runtime jobs (gpu/* on the chain job market -
    # as opposed to a person's desktop tenants: comfy, music, fructly, background)
    # queue-jump ahead of everyone else on the shared line. `tenant` is the prefix
    # the line's own priority rule matches (`hone-external*`); each job gets its
    # own ticket (`tenant_for()` in host.py) so a waiting probe from one job never
    # counts another job's ticket as "someone else".
    lease_python: str = field(default_factory=default_python)
    lease_script: str = field(default_factory=default_lease_script)
    tenant: str = "hone-external"
    base_prio: int = 0
    max_wait: float | None = None      # None = wait for the card (never give up)
    lease_epochs: int = 120            # on-chain lease length, renewed while working
    lease_renew_secs: float = 10.0     # how often the renew thread looks at the lease

    # where work and bookkeeping live
    work_dir: Path = field(default_factory=lambda: Path("X:/ferry/hone-data/gpu-jobs")
                           if _is_windows() else Path.home() / "ferry" / "hone-data" / "gpu-jobs")
    log_file: Path = field(default_factory=lambda: Path("X:/ferry/hone-data/logs/hone-gpu-host.jsonl")
                           if _is_windows() else Path.home() / "ferry" / "hone-data" / "logs" / "hone-gpu-host.jsonl")
    marker_dir: Path = field(default_factory=lambda: Path("X:/ferry/hone-data/gpu-lease-marks")
                             if _is_windows() else Path.home() / "ferry" / "hone-data" / "gpu-lease-marks")
    runtimes_file: Path | None = None  # default: <work_dir>/runtimes.json
    fs_gateway: str = ""               # e.g. http://127.0.0.1:8081/ipfs for fs:<cid> payloads

    # loop
    job_class_prefix: str = "gpu/"
    poll_secs: float = 15.0
    heartbeat_secs: float = 300.0
    max_attempts: int = 3
    one_job: bool = False

    @property
    def runtimes_path(self) -> Path:
        return self.runtimes_file or (self.work_dir / "runtimes.json")

    def validate(self) -> None:
        if not self.host_id:
            raise SystemExit(
                "HONE_GPU_HOST_ID is not set: give the HONE account this host claims as "
                "(for beastly, e.g. `beastly-gpu`). It must exist on chain with this "
                "host's posting key; `hone-gpu-host init --create-account` does that."
            )
        self.work_dir.mkdir(parents=True, exist_ok=True)
        self.log_file.parent.mkdir(parents=True, exist_ok=True)
        self.marker_dir.mkdir(parents=True, exist_ok=True)

    @classmethod
    def from_env(cls) -> "Config":
        cfg = cls()
        cfg.node_url = os.environ.get("HONE_NODE_URL", cfg.node_url)
        cfg.chain_id = os.environ.get("HONE_CHAIN_ID", cfg.chain_id)
        cfg.host_id = os.environ.get("HONE_GPU_HOST_ID", cfg.host_id)
        if os.environ.get("HONE_GPU_HOST_KEY_FILE"):
            cfg.key_file = Path(os.environ["HONE_GPU_HOST_KEY_FILE"])
        cfg.tenant = os.environ.get("HONE_GPU_TENANT", cfg.tenant)
        cfg.base_prio = int(os.environ.get("HONE_GPU_BASE_PRIO", cfg.base_prio))
        if os.environ.get("HONE_GPU_MAX_WAIT"):
            cfg.max_wait = float(os.environ["HONE_GPU_MAX_WAIT"])
        cfg.lease_epochs = int(os.environ.get("HONE_GPU_LEASE_EPOCHS", cfg.lease_epochs))
        if os.environ.get("HONE_GPU_WORK_DIR"):
            cfg.work_dir = Path(os.environ["HONE_GPU_WORK_DIR"])
        if os.environ.get("HONE_GPU_LOG_FILE"):
            cfg.log_file = Path(os.environ["HONE_GPU_LOG_FILE"])
        if os.environ.get("HONE_GPU_MARKER_DIR"):
            cfg.marker_dir = Path(os.environ["HONE_GPU_MARKER_DIR"])
        if os.environ.get("HONE_GPU_RUNTIMES"):
            cfg.runtimes_file = Path(os.environ["HONE_GPU_RUNTIMES"])
        cfg.fs_gateway = os.environ.get("HONE_GPU_FS_GATEWAY", cfg.fs_gateway)
        cfg.job_class_prefix = os.environ.get("HONE_GPU_JOB_CLASS", cfg.job_class_prefix)
        cfg.poll_secs = float(os.environ.get("HONE_GPU_POLL_SECS", cfg.poll_secs))
        cfg.max_attempts = int(os.environ.get("HONE_GPU_MAX_ATTEMPTS", cfg.max_attempts))
        return cfg
