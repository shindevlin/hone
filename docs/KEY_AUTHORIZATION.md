# Key Authorization — capabilities + an extensible key-type registry

**Status: PROPOSED / NORMATIVE (2026-10-25).** The one source of truth for which
key may authorize which action. Designed so new key types can be added later **by
governance, not by a chain fork** (Josh, 2026-10-25). Keys are **not per-app** —
every key type works anywhere, each in its own specific way.

## Two layers

**1. Capabilities — the fixed vocabulary (hard-coded).** The atomic things a
signature can authorize. Every ledger entry declares exactly one required
capability, via a single exhaustive `required_capability(entry) -> Capability`
match (no catch-all → a new entry type cannot compile without a capability).

**2. Key types — the extensible registry (governance data).** A key type is a
named row mapping to *which capabilities it grants*, its *authority rank*, and
*which key type may rotate it*. The registry lives in chain state. Authorization
asks: does the signing key's type grant the capability this entry requires?
Adding a key type is an `AddKeyType` governance entry — **no binary release.**

Separating the two is what makes it extensible: the capability set is small and
stable; key types are data that map onto it.

## Capabilities (fixed set)

| Capability | Authorizes | Example entries |
|---|---|---|
| `ROTATE` | change keys / key policy — highest | `AccountUpdateKey`, `SetKeyPolicy`, `AddKeyType` |
| `VALUE` | move value — HONE **and** name-NFTs | `Transfer`, `Stake`, `NodeRoleStake`, `IdentityNftTransfer`, escrow lock/release |
| `OPERATE` | everyday account operations | mine, storefront, git push, `SensorRegister`, set-primary-name |
| `DELIVER` | fulfill / deliver + release escrow after fulfillment | `OrderFulfill`, `EscrowRelease` |
| `SERVICE` | liveness only — proves a node runs | `*Heartbeat`, clock seals, service logs, `SensorDataCommit` |
| `MESSAGE` | encrypted messaging / purchase intent | `OrderPlace`, reputation memos |
| `DECRYPT` | *(not an entry signer)* holds the key others encrypt **to** | inbound private content (goods, repo keys) |

No-downgrade rule: an entry requiring capability X is signed only by a key type
that grants X **or** a strictly higher-ranked type; never a lower one. In
particular **no key short of `VALUE` can ever move HONE or a name** — posting,
service, fulfill, etc. cannot touch value.

## Key-type registry (extensible — governance data)

Built-in genesis rows (derived from the one BIP-39 seed at `m/44'/6942'/idx'/0'`,
except device keys which are generated per device and registered):

| Key type | idx | Grants | Rank | Rotatable by | Status |
|---|---|---|---|---|---|
| `owner` | 0 | ROTATE (root — subsumes all) | 100 | founder 2-of-3 multisig | built |
| `active` | 1 | VALUE | 80 | owner | built |
| `posting` | 2 | OPERATE (+ rotates delegated keys) | 60 | owner | built |
| `memo` | 3 | MESSAGE | 40 | posting | built |
| `hide` | 4 | DECRYPT | 40 | posting | built |
| `seek` | 5 | DELIVER | 40 | posting | built |
| `fulfill` | — | DELIVER | 30 | posting | **to add** (today folded into `seek`) |
| `service` | — | SERVICE | 20 | posting | **to add** (today: device keys) |
| `device` | n/a | SERVICE | 20 | posting | built (`SensorKeyRegister`/`DeviceKeyRegister`) |

- `fulfill` and `service` become first-class, general key types that **work for
  any account, any app** — a fulfill key signs any `DELIVER`, a service key signs
  any `SERVICE` liveness, not scoped to Freeport.
- Delegated keys (`memo`/`hide`/`seek`/`fulfill`/`service`/`device`) are
  **safely losable** — they live on service nodes and the `posting` key rotates
  them. Losing one never risks funds or identity. (This is exactly how the HyFix
  and phone device keys already work.)

## Extensibility — adding a key type with no fork

`AddKeyType { name, grants: [Capability], rank, rotatable_by, keying }`, signed by
the founder multisig, writes a new registry row. `UpdateKeyType` / `RevokeKeyType`
likewise. Because it maps onto the **existing** capability vocabulary, no node
binary changes — every node already knows how to check capabilities.

- Adding a *key type* over existing capabilities → **data only** (governance entry).
- Adding a *new capability* → needs a release (a new capability only exists because
  some new entry type requires it). Kept rare and deliberate.

`keying` says how the type is held: a SLIP-10 role index (derived from the seed) or
`registered` (a per-instance pubkey enrolled on-chain, like device keys).

## Implementation mandate

- `required_capability(&LedgerEntry) -> Capability` — exhaustive match, no `_ =>`.
- `authorize(account, signer_type, cap)` reads the registry, applies rank +
  no-downgrade. One path; no scattered `check_signature(.., "active")` strings.
- Registry in chain state, seeded at genesis with the built-in rows above.
- A test asserts every entry maps to a capability and no `VALUE`/`ROTATE` entry is
  reachable from an `OPERATE`-or-lower key type.

## Rollout

1. Register real `active` (+`owner`) keys for the value-holding accounts (`josh`,
   `shindevlin`; `natoshisakamoto` already has them).
2. Ship the capability table + registry + no-downgrade rule behind an **activation
   epoch**, after all nodes upgrade. Before it, behaviour is unchanged.
3. `fulfill` / `service` added as registry rows at or after activation — no second
   release needed for later key types.
