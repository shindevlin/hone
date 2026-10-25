# Key Authorization — the hard-coded role model

**Status: PROPOSED / NORMATIVE (2026-10-25).** One source of truth for which key
authorizes which entry. Today `check_signature(role)` is called ad-hoc per entry
arm and falls back to `posting` when a higher key is missing — this spec replaces
that with a single, exhaustive, hard-coded table and a strict no-downgrade rule.

## The six roles (exhaustive — these are all of them)

| Role | Purpose | May sign | May NEVER |
|---|---|---|---|
| **owner** | highest authority: key rotation, policy, un-permalock | `AccountCreate`, `AccountUpdateKey`, `SetKeyPolicy`, `OwnerAuth`, `AccountTransfer` | — |
| **active** | **moves value** (HONE *and* name-NFTs) | `Transfer`, `Stake`/`Unstake`, `NodeRoleStake`/`Unstake`, `DeviceClaimStake`, token value moves, **all IdentityNft transfer/mint/accept/reject/soulbound-set**, auction bid/settle | key rotation, policy |
| **posting** | daily operational + display | mine, sensor, storage, service, mempool, clock seals, commerce, LinkGit, `HardwareClaim`, `LivenessProof`, **set-primary-name** | **move any value — HONE or a name** |
| **memo** | encrypted direct messages | memo entries | authorize value or keys |
| **hide** | private-content / private-repo encryption (LinkGit) | `LinkGitRepoRegister` hide key | authorize value or keys |
| **seek** | discovery/read counterpart to hide | discovery reads | authorize value or keys |

## The value ladder and the no-downgrade rule

Only three roles sit on the authority ladder: **posting < active < owner.**
`memo` / `hide` / `seek` are specialized crypto keys — they authorize **nothing**
on the value or key-management paths.

An entry declares one **required role**. A signature is accepted from that role
**or a strictly higher ladder role**, never a lower one:

| Entry class | Required | Accepted from | Rejected |
|---|---|---|---|
| key management | owner | owner | active, posting |
| **value (incl. name-NFT transfer)** | active | active, owner | **posting** |
| operational / display | posting | posting, active, owner | — |

This deletes the current `posting → active` fallback. **A posting key can never
move HONE or a name.** (The HONE Bible already documents active=value /
posting=operational; this makes the code match the Bible.)

## Implementation mandate (the "hard-code it" requirement)

One function, one place:

```
fn required_role(entry: &LedgerEntry) -> Role   // exhaustive match, NO `_ =>`
```

- Exhaustive over every `LedgerEntry` variant. Adding a new entry type **fails to
  compile** until its role is assigned — a key decision can never be forgotten or
  left to a catch-all.
- `validate_and_apply` authorizes **only** through `required_role` → the
  no-downgrade check above. No per-arm ad-hoc `check_signature(.., "active")`
  strings scattered through `tx.rs`.
- A companion exhaustive test asserts every variant maps to a role and that no
  value/key entry is reachable from `posting`.

## Rollout

1. Register real **active** (and **owner**) keys for the accounts that hold value
   — today only `josh` and `shindevlin` lack them; `natoshisakamoto` already has a
   full set, the ~1,163 reserved names hold nothing.
2. Then ship `required_role` + the no-downgrade rule behind an **activation
   epoch**, after all four nodes upgrade. Before the epoch, behaviour is
   unchanged; after it, posting-moves-value is impossible chain-wide.
