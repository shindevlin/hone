---
title: HONE GPU host — the 3090 claims runtime jobs
status: incomplete
order: hone-gpu-host-1119
---

# HONE GPU host

> **Incomplete; do not deploy as a working service.** Mempool acceptance is not
> chain confirmation. The host now waits for the initial claim to appear in
> chain state and declines to attest near expiry, but live lease renewal remains
> unimplemented. The old-node market fallback does not enumerate all configured
> runtimes. The earlier deployment and test observations below are historical,
> not evidence of current service health or an end-to-end GPU job.

`tools/hone-gpu-host/` is the missing consumer of the runtime job market: it
claims `gpu/*` jobs from a HONE node and runs them on beastly's 3090, through the
one GPU line every other user goes through
(`X:\ferry\tools\gpu-lease\gpu_lease.py`). SYSTEMDIRECTIVES section 3, rollout
step 5.

Read `tools/hone-gpu-host/README.md` for installation, configuration and the
enqueue examples. This page records the two protocol decisions and the evidence.

## Decisions

1. **Expired leases can be reclaimed after activation.** Before this change a job moved
   `queued -> claimed` and never moved back: a host that died, or that waited
   past its lease in the GPU line, stranded the job forever, because the node
   refused every other claim. At `RUNTIME_RECLAIM_FROM_EPOCH`, `RuntimeClaim` accepts a job whose lease
   is expired, marks the old lease `expired` (with `superseded_by_lease`), and
   bumps the job's `reclaim_count`. Expiry is judged against the entry's epoch,
   never wall-clock, so every node reaches the same verdict for the same entry.
   A live lease is still refused, and a completed job is never claimable.
   The activation epoch is currently `u64::MAX` pending a coordinated upgrade;
   existing rules apply before it. Safe live renewal is not implemented.

2. **"No turn" is not success.** `gpu_lease.py run` exits 0 in three different
   situations: the command ran and succeeded, no turn came within `--max-wait`,
   and the tenant was already queued. Only the first is work. The command the
   host hands the line is wrapped by `hone_gpu_host.lease_exec`, which writes a
   marker when it starts and when it exits; the host attests only when the marker
   shows the runtime really ran. A marker holds timestamps and an exit code -
   never a command line, a payload, or a key.

3. **One place for the line.** `hone_gpu_host/lease.py` is the only file that
   knows about `gpu_lease.py`. When Ferryman's own GPU lane (gpu-scheduler-1115b)
   replaces it, that file changes and nothing else does.

## Node changes

- `rust/hone-node/src/chain.rs` - expired-lease reclaim in `RuntimeClaim`.
- `rust/hone-node/src/api.rs` - `GET /api/runtime/jobs`, the market view:
  counts, ages, classes, and whether a claimed job's lease has run out. The host
  falls back to `/api/runtime/:id/jobs` on nodes that predate the route.
- `rust/hone-node/src/tx.rs` - a pinned cross-language signing vector, so the
  Python host's signatures are checked against the node's own canonical message
  by a test on both sides.

## Evidence

- `cargo test -p hone-node --bin hone-node runtime_` - 5 passed: the two new
  chain tests, the existing phase-1 lifecycle test, and the signing vector.
- `cd tools/hone-gpu-host && python -m pytest` - 56 passed, including
  claim -> lease -> attest in order, yielding between jobs, takeover of an
  expired lease, "no turn" leaving the job claimable, and the log carrying no
  payload and no key.
- Against the live testnet node on grouchly (epoch 416061): `status` reports the
  chain id and zero jobs, and correctly notes the node build predates
  `/api/runtime/jobs`.
- On beastly, against the live node there and the real 3090 line:

      HONE GPU HOST  beastly-gpu   node chain hone-testnet  epoch 416070
      GPU line:  held by birderlands-art-62840-0 (prio -70)  1 waiting, next comfy-35360-0 (prio -10, waited 1813s)
      note: node has no /api/runtime/jobs; used /api/runtime/:id/jobs
      JOBS  total 0  |  queued 0  claimed 0  completed 0  expired 0

  `init --create-account` registered `beastly-gpu`'s posting key on the live
  chain, and `bootstrap` submitted `RuntimeRegister` + `RuntimeDeploy` for
  `rt-gpu-selftest`; the node accepted both (`accepted: true`) after verifying
  the host's signatures. `install-service.ps1` installed "Ferryman hone-gpu-host"
  as a logon task and it is running, logging `host_started` and `idle`.

## Open blocker (not this tool's doing)

The live testnet does not seal user entries. Both nodes (beastly and grouchly)
agree on the tip - epoch 416071, block `435759e0...`, `mempool pending_count 134`,
`base_fee 1000` - and entries submitted minutes apart are still
`{"status":"pending"}` by hash, so `beastly-gpu`, `rt-gpu-selftest` and any job
for it never reach chain state. Until the sealer drains the mempool (or the fee
floor is satisfied), no job can be created or claimed on chain, whatever the
host does. The moment entries apply, the host needs no change:

1. `init --create-account` (done: account entry pending)
2. `bootstrap` (done: register + deploy pending)
3. `hone-gpu-host enqueue --runtime rt-gpu-selftest --job-class gpu/render --payload inline:<b64>`
4. the running service claims it, takes a ticket at prio 60, runs the selftest on
   the 3090 and attests.
