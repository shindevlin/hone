# HoneTsk serve and build rewards: phase 2 (signed receipts)

Status: design only, no code. Phase 1 is on branch `ash/tsk-serve-signed-1204`.
Ships only on Josh's go: it changes how rewards are earned.

## Where phase 1 leaves us

Phase 1 (follow-up B in `docs/PLAN_FABLE5_STABILIZATION.md`):

- `LinkGitServeHeartbeat` gains `signed_by`. From `SIGNED_SERVE_HEARTBEAT_EPOCH`
  (default `u64::MAX`, OFF) a heartbeat must be signed by a registered node
  (`clock_reg:{node}`), via `check_node_signature`. Unsigned ones are rejected.
- A signed heartbeat counts once per (repo, requester_hash, epoch, serving node).
- Unsigned history replays exactly as before (same JSON, same hash, same dedup key).

What phase 1 does not stop: a registered node operator can still farm. The
`requester_hash` is computed by the serving node from the client's IP and is
self-declared, so an operator can sign as many distinct hashes as they like for
their own repo. Phase 1 makes that attributable to a staked node key (and so
slashable), not impossible. Build rewards (`LinkGitBuildReward`) are counted from
signed ref updates, so anyone can push junk commits to their own repo to raise
`push_count`.

Phase 2 makes both rewards depend on evidence that a second, independent party
produced.

## Part A: retrieval receipts (serve rewards)

### Idea

The requester, not the server, attests that it fetched. The server is paid per
**distinct registered requester** that signed a receipt, not per IP hash.

### Flow

1. Client asks `git-upload-pack` as today. In the response trailer the server
   returns a serve ticket: `{repo_id, pack_sha256, server, epoch, nonce}`.
2. The client checks the pack, then signs a receipt over the ticket with its own
   account key and returns it (HTTP POST to the server, or gossip directly).
3. The server (or client) submits a new entry:

```
LinkGitServeReceipt {
    repo_id, owner,
    server: AccountId,          // node that served
    requester: AccountId,       // account that fetched; signs the receipt
    pack_sha256: String,
    nonce: String,              // from the ticket, binds receipt to one serve
    epoch: Epoch,
    signed_by: AccountId,       // == requester
    server_sig: String,         // server's node-key signature over the ticket
}
```

### Validation

- `signed_by == requester`, verified with `check_signature(.., "posting")`.
- `server_sig` verifies under `clock_reg:{server}` (server really served it).
- `requester != owner` and `requester != server` (no self-dealing on one account).
- `requester` must be an established account: created at least N epochs ago and
  holding at least a minimum balance or stake (raises the cost of sybil requesters).
- Dedup: one count per (repo_id, requester, epoch). Not per server: a requester
  fetching from three mirrors counts once for the owner.
- Per-requester budget: a requester's receipts across all repos in an epoch share
  one unit of weight (each receipt counts `1 / k` where k is that requester's
  receipt count that epoch). One account cannot boost many repos for free.

### Reward split

At seal, `serve_count` for a repo = number of distinct weighted requesters. The
`LinkGitServeReward` pool splits on that, as today. A share (proposal: 20%) can go
to the serving node, so mirrors are paid for bandwidth, the rest to the owner.

### Migration

- New `RECEIPT_SERVE_EPOCH` constant, default OFF. From it, heartbeats still apply
  (for stats) but stop feeding `serve_count`; only receipts do.
- Clients (`git` remote helper in `linkgit/`, desktop, android) need a receipt step.
  Fetches from plain `git` without the helper earn nothing, by design.

## Part B: verified builds (build rewards)

### Idea

A push earns a build reward only when a second builder rebuilds the pushed commit
and gets the same artifact hash.

### Flow

1. Builder A pushes (signed `LinkGitRefUpdate`, as today) and submits
   `LinkGitBuildClaim { repo_id, commit, artifact_sha256, builder, recipe_hash }`.
   `recipe_hash` pins the build command and toolchain.
2. The claim opens a verification window of W epochs. Verifiers are picked
   deterministically from registered nodes by `sha256(seal_hash || claim_hash)`,
   so A cannot choose a friend.
3. A picked verifier rebuilds and submits
   `LinkGitBuildVerify { claim_hash, artifact_sha256, verifier, signed_by }`.
4. At seal after the window, a claim with at least one matching verify (verifier
   != builder, not the same owner) is **verified**. Mismatch or no verify: no reward.

### Reward split

- `push_count` for `LinkGitBuildReward` counts verified claims only.
- Verifiers earn a fixed slice of the build pool per matching verify, so the work
  is paid. A verifier whose hash disagrees with a later quorum gets nothing.
- Builds that are not reproducible never pay. That is intended: it pushes repos
  toward reproducible builds.

### Migration

- New `VERIFIED_BUILD_EPOCH`, default OFF. Before it, build rewards are as today.
- Needs a builder runtime on nodes (sandboxed, pinned toolchain). Reuse the
  decentralized runtime job queue (`docs/PLAN_DECENTRALIZED_RUNTIMES_V1.md`)
  rather than a new executor.

## Open questions for Josh

1. Serve split between owner and serving node (proposal 80/20).
2. Minimum requester age and balance for a receipt to count.
3. Verification window W and how many verifiers per claim (proposal: W = 20
   epochs, 1 verifier, 2 for claims above a size threshold).
4. Whether to slash a node whose signed heartbeats or claims are later proved
   fake, and by how much.

## Tests to write with the code

- Receipt signed by the owner, or by the server's own account: not counted.
- One requester, many repos: total weight 1.
- Receipt without a valid server signature: rejected.
- Build claim verified only by the builder: no reward. Mismatched hash: no reward.
- Flags OFF: serve and build counts identical to phase 1 on replay.
