# Three-clock cross-machine lag gate proposal

Status: branch-only proposal; not run and not approved for deployment.

This gate exercises three throwaway clocks across distinct machines while preserving
the existing raw-numbers/no-verdict contract. It must never reuse a live clock's
data directory, identity, ports, chain ID, account, genesis, process, or network
interface.

## Orchestrator inputs

The orchestrator supplies one disposable runner on each target machine. A runner is
an ephemeral VM (preferred) or an equivalently isolated disposable network
namespace/container whose only interface belongs to that runner. Applying `netem`
to a host interface, a shared bridge, or an interface used by a live clock is out of
scope and must stop the job.

Inputs are public or gate-only:

- one reviewed, installable candidate artifact and its digest; never substitute a
  local build and never call a local build deployable;
- a throwaway three-account genesis and unique chain ID;
- three one-use gate identities delivered directly to their runners as masked
  secrets (never Ferryman or logs);
- runner addresses and unique API/P2P/WS ports;
- lag profile and observation duration;
- expected architecture label for every runner.

Use `scripts/three-clock-lag-gate.env.example` as the non-secret job contract.

## Required topology

```text
disposable runner A (x86_64) <-- gate-only network --> disposable runner B (aarch64)
             ^                                           ^
             +------------- disposable runner C --------+
```

All three nodes bind only inside their disposable runner. Bootstrap addresses must
resolve only on the gate network. Public discovery is disabled. The candidate must
run with a fresh data directory, a gate-only chain ID, and no live account names.

Lag is applied on the disposable runner's own egress interface. The runner records
the interface name, network-namespace inode, link creation time, and `tc -s qdisc`
before and after. The orchestrator rejects the setup before mutation unless the
interface is explicitly marked ephemeral by the runner provisioner and its creation
time is within the current run.

## Orchestrator phases

1. **Acquire:** reserve three disposable runners; record machine, architecture,
   runner ID, and artifact digest. Do not stop, inspect, or reconfigure live clocks.
2. **Provision:** create a unique chain ID and ports, install the reviewed artifact,
   place a throwaway genesis, and inject one-use credentials through the runner's
   masked secret channel.
3. **Safety preflight:** prove each data directory is empty, every port is unused,
   public discovery is disabled, and the proposed qdisc target is owned by the
   disposable runner. Capture `ip -details link` and the empty process list.
4. **Start without lag:** start A, obtain A's gate peer ID, then start B and C using
   only A's gate address. Record PIDs individually; broad process killing is banned.
5. **Baseline:** collect raw peer count, epoch/head, state root, supply response,
   seal/attendance counters, and qdisc statistics from all runners.
6. **Inject:** apply the same declared delay/jitter/loss profile to each disposable
   runner interface. Do not use `tc ... replace` on an unknown pre-existing qdisc.
7. **Observe:** retain raw samples at a fixed interval through at least reward depth
   20 plus the agreed settling window. A timeout records missing samples; it does not
   manufacture a verdict.
8. **Remove lag:** delete only the qdisc handle created by this run and collect the
   recovery samples.
9. **Stop and collect:** terminate only recorded PIDs, archive logs and raw samples,
   then destroy the runners. Gate credentials are destroyed and never archived.
10. **Human review:** compare byte-level `device_attend`, epoch/head, state roots and
    supply across architectures. Shin and the gate owners decide whether anything
    ships; the harness reports no pass/fail verdict.

## Raw output contract

Each sample is one JSON object per line with these fields:

```json
{"run_id":"...","phase":"lag","sample_utc":"...","runner":"a","machine":"...","arch":"x86_64","artifact_sha256":"...","chain_id":"...","lag_delay_ms":250,"lag_jitter_ms":75,"lag_loss_ppm":5000,"peer_count":2,"epoch":0,"head":"...","state_root":"...","device_attend_sha256":"...","supply_sha256":"...","qdisc_packets":0,"qdisc_drops":0,"query_error":null}
```

Null is valid when an endpoint is unavailable, accompanied by `query_error`. The
collector must also retain the unmodified endpoint bodies and node logs. It may
calculate hashes and byte diffs, but must not emit `PASS`, `FAIL`, `CONVERGED`,
`FORKED`, or an equivalent conclusion.

The final manifest records runner IDs, architectures, artifact and genesis digests,
lag parameters, start/stop timestamps, exact commands with secret values redacted,
file digests, qdisc before/after output, cleanup status, and missing samples.

## Ownership and approval boundary

- The orchestrator provisions disposable runners, distributes masked one-use gate
  credentials, schedules phases, and collects raw artifacts.
- Beastly's gate operator owns the cross-machine runner/interface inventory and
  confirms that every qdisc target is disposable.
- Codex may review scripts and raw results, but does not touch the live cohort.
- Grouchly/Nebra operators confirm attendance fields and architecture labels from
  offline gate artifacts only.
- Shin plus the gate approve or reject the candidate. This proposal cannot deploy,
  flip a clock, change the live cohort, or correct live state.

## Stop conditions

Stop before mutation if any runner is not disposable, any interface ownership is
ambiguous, a requested account/chain/data path matches live configuration, the
artifact digest differs between runners, a gate credential appears in output, or
cleanup cannot name the exact PID/qdisc/runner it owns.

