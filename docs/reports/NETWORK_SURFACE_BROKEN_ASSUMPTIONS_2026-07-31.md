# HONE network-surface broken-assumption report

Date: 2026-07-31  
Base: authenticated finalizer `07ed9d391fd718475d6b2219e1196178c907ed58`  
Method: offline source review and attack-reproduction tests only. No node, interface, chain state, account, or key was contacted.

## Executive result

The reviewed base must not be treated as safe for public write exposure. Nine attack assumptions were reproduced. Two permit unauthenticated repository mutation, one permits unauthenticated persistent bootstrap-registry mutation, and one lets an invalid sensor signature mutate reward-supporting auxiliary state. The Android client also violates the stated key-boundary and transport assumptions.

The tests intentionally pass when the vulnerable condition is present. A green result means the attack was reproduced, not that the implementation is safe.

## Critical findings

### N-01 — LinkGit REST authentication is optional

`linkgit_server::require_auth` checks an ed25519 signature only when `X-HONE-Signature` is present. With only `X-HONE-Account`, an attacker can impersonate any existing account. All REST handlers using this helper inherit the flaw, including repository deletion/update, issue and pull-request mutation, hooks, and token administration.

Broken assumption: an existing account name is evidence of control of its posting key.

Required correction: require signature and timestamp unconditionally for every mutating operation; bind the signature to method, normalized path, body digest, account, nonce, and chain ID. A timestamp-only account message is replayable across every endpoint for its five-minute window.

### N-02 — LinkGit smart HTTP push has no cryptographic authentication

`api::git_auth` extracts an arbitrary account name from `Authorization: account NAME`. `git_receive_pack` passes it directly to `can_write`, which checks only owner/grant string equality. Anyone knowing an owner or grantee name can push objects and ref updates as that account. The resulting `LinkGitRefUpdate` is applied and broadcast without an entry signature.

Broken assumption: an HTTP authorization header naming an account proves account ownership.

Required correction: replace name-only smart-HTTP auth with a scoped API token or challenge signature. Ref updates must pass the same canonical ledger authorization as gossip/replay, including nonce and previous-ref compare-and-swap.

### N-03 — Sensor side-state precedes authentication

`post_sensor_commit` writes `sensor_net` and `sensor_readings` before `apply_and_broadcast` validates the ledger signature. It then runs consensus and strike mutation regardless of whether the returned JSON says `accepted: false`. An unauthenticated caller can therefore poison network-diversity, readings, and strike state.

Broken assumption: a rejected ledger entry has no state effects.

Required correction: authenticate first, then commit all ledger and auxiliary effects atomically. Add negative tests asserting byte-for-byte unchanged prefixes after every rejection path. The later T2 proposal reportedly addresses part of this; it must be rebased and independently tested.

## High findings

### N-04 — Bootstrap registry is an unsigned persistent write

`POST /api/peers/bootstrap` accepts arbitrary `chain_id`, `node_id`, and any string beginning `/`, then writes `peer_announce:{chain_id}:{node_id}`. An attacker can overwrite a known node, create unbounded keys, publish non-libp2p addresses, or fill discovery with attacker destinations.

Broken assumption: a node ID and multiaddr supplied over HTTP are self-authenticating.

Required correction: validate `Multiaddr`, require its `/p2p/PeerId` to match a signed announcement, restrict chain ID, cap records, and keep discovery registry data outside consensus/state namespaces. GET must not mutate by pruning; use bounded maintenance.

### N-05 — Peer Identify creates a storage-sync SSRF boundary

Identify listen addresses are peer-controlled. `multiaddr_to_http` rejects only exact `127.0.0.1` and `169.254/16`, leaving other loopback forms, RFC1918, unspecified, multicast, carrier-grade NAT, and special ranges. A matching gossip message triggers an HTTP request to port 4242. `resp.bytes()` buffers the complete response before pack parsing.

Broken assumption: an authenticated libp2p peer's advertised address is a safe HTTP fetch destination and a successful response is reasonably sized.

Required correction: remove address-derived HTTP entirely or bind a signed, allowlisted storage endpoint to PeerId. Resolve DNS/IP immediately before connection, reject all non-approved ranges, prohibit redirects, stream through strict byte/object/decompression limits, and cap concurrent fetches per peer/repo.

### N-06 — No HTTP request-body ceiling

The router has no `DefaultBodyLimit` or `RequestBodyLimitLayer` while exposing JSON, pack, inference, snapshot, and blob upload routes. Axum extractors may buffer attacker-controlled bodies. The per-IP request-count limiter does not constrain bytes, concurrency, or GET cost.

Broken assumption: 60 requests per minute bounds resource use.

Required correction: global conservative body and concurrency limits plus narrower route-specific limits, timeouts, and streaming parsers. Apply independent limits before decompression and database allocation.

## Medium findings

### N-07 — Sensor ASN diversity is caller-spoofable

The sensor handler trusts `X-Real-IP` or the first `X-Forwarded-For` value from every request. A direct client can choose arbitrary network prefixes, bypass diversity, or frame another network.

Broken assumption: forwarding headers are trustworthy without a trusted-proxy boundary.

Required correction: ignore forwarding headers unless the TCP peer is in an explicit proxy allowlist; have that trusted proxy overwrite rather than append headers. IP diversity should not be the sole Sybil signal.

### N-08 — Rate-limit identity map is unbounded

The POST/PATCH limiter retains one `HashMap` key per observed source IP. It prunes timestamps within an entry but never removes empty entries or bounds total identities. IPv6 gives an attacker a large identity space.

Broken assumption: expiring timestamps also expires limiter identities.

Required correction: bounded cache with idle eviction, global concurrency/throughput ceilings, IPv6 prefix normalization, and metrics. Do not rely on this limiter for authentication.

### N-09 — Android key and transport boundary contradicts the security model

The canonical client permits cleartext traffic globally, defaults to a hardcoded Grouchly LAN HTTP URL, and stores a raw 32-byte owner posting seed in `filesDir/owner_posting.seed`. This conflicts with comments elsewhere claiming private material never leaves the Rust encrypted keystore. A device compromise exposes an account-wide key rather than a revocable device key.

Broken assumption: app-private files are an adequate long-lived posting-key boundary and LAN HTTP preserves authenticated request intent.

Required correction: enroll a per-device key through Android Keystore-backed wrapping/attestation, never import the owner posting seed, use TLS with an explicit configurable endpoint and network security config, and display chain ID/account/sensor ID before enrollment. Remove hardcoded machine addresses from repository defaults.

## Additional trust-boundary observations

- Gossipsub uses `ValidationMode::Permissive`. Transport signatures identify a peer, not an authorized clock/account. Every event consumer must independently validate semantic signer, chain ID, epoch window, size, and replay. This invariant is not enforced at the network boundary.
- Gossip message IDs use Rust `DefaultHasher`. It is not a protocol-stable digest and message dedup must not be treated as replay protection or identity.
- `/api/sync/snapshot` exports complete account records. Public-key/account state may be intended public, but the schema needs an explicit allowlist so later private fields cannot leak automatically.
- `get_bootstrap_peers` performs database deletion from a GET handler. Read-only API calls should not create nondeterministic writes or lock contention.
- Each storage notification spawns a task without a semaphore. A gossip flood can create many concurrent 60-second HTTP jobs even with the channel's finite capacity.

## Gate plan

Before public exposure or integration, add isolated adversary gates for:

1. Every mutation fails with missing, malformed, stale, replayed, cross-route, cross-body, and wrong-chain credentials.
2. Rejected entries leave all state column families and auxiliary prefixes unchanged.
3. Bootstrap announcements prove PeerId ownership and remain within fixed record/byte quotas.
4. HTTP and gossip byte, object, decompression, task, connection, and queue limits hold under boundary values.
5. Storage sync cannot reach loopback, private, special-use, redirected, or DNS-rebound destinations.
6. Forwarded IP headers are ignored from non-allowlisted peers.
7. Android contains no account private key, hardcoded node address, or production cleartext allowance.
8. Sync exports use an explicit public schema and deterministic ordering.

## Disposition

This is a branch-only diagnostic artifact. It makes no consensus change and fixes no live system. N-01 through N-06 should block public write exposure. N-03 and any ledger-auth correction need Shin plus the gate before shipping. Nothing in this report authorizes deployment.
