# hone-gpu-host

> **Incomplete:** Do not deploy as a working service. Live lease renewal and
> older-node market discovery need correction and a real end-to-end GPU job
> remains unverified. Submission acceptance alone is not chain confirmation.
> Expired-lease reclaim is disabled until the coordinated chain activation
> epoch is set; before then an expired claimed job remains claimed.

Claims HONE runtime jobs of class `gpu/*` on beastly and runs them on the 3090,
through the line every GPU user already goes through
(`X:\ferry\tools\gpu-lease\gpu_lease.py`). One job at a time. Nothing is killed
to free the card: if someone more urgent is waiting, the host finishes, releases,
and waits for its turn before claiming the next job.

This is SYSTEMDIRECTIVES section 3, rollout step 5. The node already had the
job market (`/api/runtime/job/enqueue|claim|attest`); until now nothing enqueued
and nothing claimed. This is the thing that claims.

## What one job looks like

    status              queued (node)
      |
    1. yield check      gpu_lease.py waiting --than <prio>
      |                 -> someone more urgent waiting? wait, claim nothing
    2. claim            RuntimeClaim  (lease = now + 120 epochs)
      |                 -> after activation, an expired lease can be reclaimed;
      |                    until then, previously claimed jobs cannot be reclaimed
    3. lease            gpu_lease.py run hone-external-<job_id> --prio 0 -- \
      |                    python -m hone_gpu_host.run_job --job <dir>
    4. run              comfy_workflow | llama_batch | render_command
      |                 (the card is held for the whole runtime, HTTP waits included)
    5. attest           RuntimeAttest(output_commitment, runtime_sha)
      |                 -> runtime_sha must equal the runtime's manifest_cid
    6. release          gpu_lease.py exits, the card goes back to the line
      |
    completed (node)    fee share to the host account, the rest to the recycle fund

On-chain lease renewal is not yet safely implemented. The host skips attestation
when ownership is unconfirmed or close to expiry (`attest_skipped`, `lease_lost`
in the log).

## Install on beastly

    # once: copy the tool where the other ferry tools live
    X:\Python\python.exe X:\ferry\tools\hone-gpu-host\hone-gpu-host.py init --create-account

    # a runtime this host can run (see runtimes.example.json)
    notepad X:\ferry\hone-data\gpu-jobs\runtimes.json

    # check everything before the scheduled task starts
    X:\Python\python.exe X:\ferry\tools\hone-gpu-host\hone-gpu-host.py doctor

    # register + deploy the runtimes in runtimes.json under this host account
    # (needs the account funded: the node requires a 5 HONE bond per runtime)
    X:\Python\python.exe X:\ferry\tools\hone-gpu-host\hone-gpu-host.py bootstrap

    # run it as a user service that starts at logon
    powershell -ExecutionPolicy Bypass -File X:\ferry\tools\hone-gpu-host\deploy\beastly\install-service.ps1

Logs: `X:\ferry\hone-data\logs\hone-gpu-host.jsonl` - one JSON object per line:
ids, classes, priority, outcome, commitment. Never a payload, an argument list,
or a key (a test asserts this).

`init` writes `%USERPROFILE%\.hone\gpu-host.key` (32-byte hex ed25519 seed, mode
600) and registers the account on chain with that posting key. The key never
leaves the machine; it is not printed by anything except `init`, which prints
only the public key.

## Enqueue a job, one example per runtime

All three go through the same entry; only the runtime spec differs. Enqueue with
`hone-gpu-host enqueue` (signs as the host account - any account with HONE for
the fee works) or `hone-enqueue` in your own tooling with the same entry shape.

    # 1. render_command: a Blender/ffmpeg/torch script, payload is its input file
    X:\Python\python.exe X:\ferry\tools\hone-gpu-host\hone-gpu-host.py enqueue ^
      --runtime rt-blender-frame --job-class gpu/render ^
      --payload file:X:\ferry\hone-data\jobs\frame-0412.json --fee 0

    # 2. comfy_workflow: a ComfyUI workflow, payload overrides {{payload.<key>}}
    X:\Python\python.exe X:\ferry\tools\hone-gpu-host\hone-gpu-host.py enqueue ^
      --runtime rt-comfy-portrait --job-class gpu/image ^
      --payload file:X:\ferry\hone-data\jobs\portrait-seed.json

    # 3. llama_batch: a text file of prompts for llama-server
    X:\Python\python.exe X:\ferry\tools\hone-gpu-host\hone-gpu-host.py enqueue ^
      --runtime rt-llama-batch --job-class gpu/llm ^
      --payload file:X:\ferry\hone-data\jobs\prompts.txt

`--payload` accepts `file:<path>` (a path on the host), `inline:<base64>` (the
payload travels in the job entry) or `fs:<cid>` (fetched from
`HONE_GPU_FS_GATEWAY`). A job without a payload is fine for a runtime that needs
none.

A runtime must be registered and deployed on chain before jobs for it can be
enqueued. Register it with `manifest_cid` = the artifact's digest, which the
host prints and attests:

    X:\Python\python.exe -c "import sys;sys.path.insert(0,r'X:\ferry\tools\hone-gpu-host');from hone_gpu_host.runtimes import load_registry;print({k:v.manifest for k,v in load_registry(r'X:\ferry\hone-data\gpu-jobs\runtimes.json').items()})"

The host will not claim a job whose runtime manifest differs from the artifact it
has on disk (`runtime_manifest_mismatch`), so a stale registration costs no GPU
time.

## Status, by CLI or over HTTP

    X:\Python\python.exe X:\ferry\tools\hone-gpu-host\hone-gpu-host.py status
    X:\Python\python.exe X:\ferry\tools\hone-gpu-host\hone-gpu-host.py status --json
    curl http://127.0.0.1:4242/api/runtime/jobs?class_prefix=gpu/

`status` shows counts and age per class, who holds which lease and until when,
and the GPU line: holder, priority, who is waiting next. `--json` prints the node
answer untouched (plus the line), which is what a dashboard should read.

`GET /api/runtime/jobs` lives in `rust/hone-node/src/api.rs` (added with this
tool). Against a node that predates it the host says so and falls back to
`/api/runtime/:id/jobs` for the runtimes it serves, so the host works before the
node is upgraded and gains the whole-market view afterwards.

## Configuration

Everything is environment variables, so a scheduled task needs no arguments:

| variable | default | meaning |
|---|---|---|
| `HONE_NODE_URL` | `http://127.0.0.1:4242` | node to claim from |
| `HONE_CHAIN_ID` | `hone-testnet` | must match the node, or signatures are rejected |
| `HONE_GPU_HOST_ID` | - | HONE account that claims and is paid |
| `HONE_GPU_HOST_KEY_FILE` | `%USERPROFILE%\.hone\gpu-host.key` | ed25519 seed (hex) |
| `HONE_GPU_LEASE_SCRIPT` | `X:\ferry\tools\gpu-lease\gpu_lease.py` | the line |
| `HONE_GPU_PYTHON` | `X:\Python\python.exe` | interpreter for the line and jobs |
| `HONE_GPU_TENANT` | `hone-external` | ticket prefix in the line; each job takes `<tenant>-<job_id>` |
| `HONE_GPU_BASE_PRIO` | `0` | every job's priority, fixed - see "Priority" below |
| `HONE_GPU_MAX_WAIT` | unset (wait) | pass `--max-wait` to the line |
| `HONE_GPU_LEASE_EPOCHS` | `120` | on-chain lease length (30 s epochs) |
| `HONE_GPU_WORK_DIR` | `X:\ferry\hone-data\gpu-jobs` | job dirs + `runtimes.json` |
| `HONE_GPU_LOG_FILE` | `X:\ferry\hone-data\logs\hone-gpu-host.jsonl` | log |
| `HONE_GPU_JOB_CLASS` | `gpu/` | class prefix this host serves |
| `HONE_GPU_MAX_ATTEMPTS` | `3` | give up on a job that keeps failing |
| `HONE_GPU_FS_GATEWAY` | unset | base URL for `fs:<cid>` payloads |

### Priority (Josh's 10 Dec rule)

Hone's own runtime jobs (`gpu/*` on the chain job market) queue-jump ahead of
every desktop tenant on the shared 3090 line (comfy, music, fructly,
background) - never aged, never climbing, because 0 is the line's top
priority and has nowhere lower to go.

The mechanism is `gpu_lease.py`'s own ticket-priority queue, not preemption:
nothing already holding the card is killed. Two things make the queue-jump
actually land:

* **`base_prio = 0` beats every desktop tenant's priority.** `priority_for()`
  in `host.py` always returns `cfg.base_prio`; it no longer ages with wait
  time the way the host's own tenant used to (base 60, +1 per epoch waited).
* **Each job takes its own ticket**, `tenant_for()` building
  `<HONE_GPU_TENANT>-<job_id>` (default prefix `hone-external`), instead of
  one fixed tenant for the whole host. `waiting_above()`'s yield probe tells
  the line to exclude its own caller's ticket via `GPU_LEASE_TENANT`; with one
  shared tenant, a second concurrent job's probe would have excluded the
  first job's still-queued ticket too, hiding it. Per-job tenants under the
  same `hone-external*` prefix keep the priority rule matching while keeping
  each job's own probe honest about the others.

This host cannot itself clamp or exempt priority 0 from the line's own aging
of *other* tenants' tickets - that logic lives in `gpu_lease.py` on beastly,
outside this repo. If that script ages a waiting desktop ticket's effective
priority down to 0, it can tie a freshly-queued external job; confirm the
line's aging floor/ceiling directly against `gpu_lease.py` if a tie at 0 is
unacceptable.

## Tests

    cd tools/hone-gpu-host && python -m pytest

56 checks. They run the real host against a fake node that verifies ed25519
signatures and enforces the chain's job rules, and against a fake GPU line that
keeps `gpu_lease.py`'s real exit codes - including "no turn" (exit 0 without
running the command), which is the one that would otherwise let a host attest for
work it never did.

The signing format is pinned on both sides of the language boundary:
`rust/hone-node/src/tx.rs::runtime_entry_signing_vector_pinned_for_the_gpu_host`
asserts the same message and signature that `tests/test_signing.py` asserts, so a
change to the canonical form breaks a test rather than production.
