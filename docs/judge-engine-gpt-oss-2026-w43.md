# gpt-oss judge engine: status and decision (2026-W43)

Order: improve-2026-w43-3, "Fix or reconfigure the gpt-oss judge engine".

## Finding

- `ferry engines` on beastly (`ichabod-beastly-swarm`, probed 2026-10-24 01:54 UTC):
  `gpt-oss` (`openai/gpt-oss-20b`, judge tier, http, host `integrate.api.nvidia.com`)
  reports **up, answered in 12.9 s** (`proof: answered`).
- The failure in `improve/2026-W43/evidence.md` ("no completion within 20s") was
  recorded before this probe. The 12.9 s answer is inside the 20 s cutoff, but the margin
  is thin: a judge call that runs slower than 20 s will fail again.
- `glm` (`z-ai/glm-5.3`, same host) answered in 1.4 s on the same probe.
- The worker's engine definition (`engine.gpt-oss.*`, including any timeout) is not in
  this repository or the hone channel. It lives in beastly's Ferryman worker config,
  which this worktree cannot read or edit. So no timeout or base-URL change was made here.

## Decision

- gpt-oss is up now, so it is **not disabled**. Judge tier keeps two engines (glm and gpt-oss).
- Open item for whoever owns beastly's worker config: raise gpt-oss's per-request timeout
  above 20 s, or pin the call to a faster judge. Re-check with `ferry engines` after the change.
- Fallback if gpt-oss drops out again: disable it by setting `weekly_requests` to `0`
  for `engine.gpt-oss` in the same worker config. Judge tier then runs on glm alone,
  without repeated failed attempts. This is the "disable" path from the order's acceptance
  criteria. It was not applied, because gpt-oss is up.
