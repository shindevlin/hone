# Identity NFTs — names as transferable assets

**Status: PROPOSED (2026-10-25).** Not built, not on the live chain. This is the
design for HONE's first NFT type. It requires Shin's approval and an activation
epoch before any code lands. Nothing here changes a running node.

## Why

Today a **name and a keypair are the same object**: an account *is* a claimed
name whose `keys` map lives on that name (`entry.rs` AccountCreate; Bible Part IV
"Account Model"). Selling a name therefore means `AccountTransfer` — rotating the
name's key set to the buyer. That conflates two things that should be separate:

- the **cryptographic identity** — a keypair, the durable thing that signs and
  holds value; and
- the **name** — a human-readable label that has market value and should trade.

The Identity NFT splits them. The keypair account stays put; the **name becomes a
transferable asset the account holds**. Shin can hold an inventory of reserved
names and sell them; a buyer can resell, or lock a name to their identity so it
can never be moved again. This is the "name is like an NFT / like a token" model.

## Model

An **Identity NFT** is a record:

| Field | Meaning |
|---|---|
| `name` | the human-readable label, globally unique (e.g. `bullship`) |
| `holder` | the keypair account that currently holds it |
| `soulbound` | when true, the NFT cannot be transferred |
| `minted_epoch` | first mint |
| `metadata` | optional (display, category, reserved-batch tag) |

Rules:

- A name is held by **exactly one keypair account** at a time. The keypair is the
  identity; the name is the asset it carries.
- **Transfer requires the holder's `active` key** — identity NFTs are value, and
  per the Bible key hierarchy only the active (or owner) key moves value. The
  `posting` key can never move a name. This is the same rule as a HONE transfer.
- **Permissive receipt:** a transfer creates a *pending* assignment; the recipient
  must `Accept` (or `Reject`) it, mirroring the existing token model
  (`TokenAccept` / `TokenReject`, `entry.rs:1771,1781`; core-design.md: "ALL
  tokens — fungible, NFT, soulbound — are permissive, receipt requires explicit
  acceptance"). A name cannot be dumped onto an unwilling account.
- **Soulbound** is a holder-set, one-way-by-active lock: set with the `active`
  key, cleared only with the `owner` key. So a stolen *active* key can lock a name
  (annoying, recoverable by owner) but can never **steal** a soulbound name — the
  security property Josh called for. AmberPill (`src/amber_pill.rs`) is the
  existing soulbound-NFT precedent; this reuses the concept, holder-controlled.
- **Minting** is done by a names-registry authority (genesis: Shin's holder
  account for the reserved batch). A name can be minted once; re-minting a live
  name is rejected.

## Proposed entry set

Reusing the token accept/reject pattern rather than inventing a parallel one:

| Entry | Signer (role) | Effect |
|---|---|---|
| `IdentityNftMint { name, to, soulbound, metadata }` | mint authority `active` | mint `name` to `to` (pending accept) |
| `IdentityNftTransfer { name, to }` | holder `active` | create pending assignment to `to` (rejected if soulbound) |
| `IdentityNftAccept { name }` | recipient `active` | take ownership of the pending name |
| `IdentityNftReject { name }` | recipient `active` | bounce it back to the sender |
| `IdentityNftSetSoulbound { name }` | holder `active` | lock (one-way) |
| `IdentityNftUnsetSoulbound { name }` | holder `owner` | unlock (owner-only — anti-theft) |

All are **identity/security entries**: they carry a fee weight but earn no reward
(Bible Part IV framing). The "Never Auto-Sign Transfers" human-intent gate applies
to `IdentityNftTransfer` exactly as it does to a value transfer.

## How it reconciles with what exists

- **`AccountTransfer` (built, key rotation)** stays as the *keypair* recovery /
  rotation primitive and the never-keyless invariant. It is about rotating an
  identity's keys, not about moving a name between identities. The two no longer
  overlap once names are NFTs.
- **`NameAuction*` (built: Open/Bid/Settle/Cancel)** becomes price discovery that
  *settles into* an `IdentityNftTransfer` — the auction decides the price and
  buyer; the NFT transfer is the settlement primitive underneath it.
- **Typed bech32 `ht` (token) HRP** already reserved in the address scheme covers
  the NFT's machine form; the name is the primary, human form (Bible: "name-
  primary").
- **Soulbound** generalizes AmberPill from per-hardware to per-name.

## Migration of the existing names

The chain currently has 1,165 name-accounts. Under this model:

- The **3 live identities** (shindevlin, josh, natoshisakamoto) keep their keypair
  accounts and each **holds its own name-NFT** (minted to self, not soulbound, or
  soulbound by choice).
- The **~1,162 reserved names** (all carrying Shin's posting key today, all empty)
  are **minted as Identity NFTs into a Shin holder account** — Shin's sale
  inventory. They stop being keyed accounts. Shin sells one by
  `IdentityNftTransfer` to the buyer's keypair account; the buyer accepts, then
  may resell or soulbound it.
- Migration is a **one-time, staged, activation-epoch'd** operation, scripted and
  dry-run-verified against a state snapshot before it touches the live chain. It
  is NOT a hot change. Exact mechanics (how existing name-accounts are converted
  without stranding anything) are a follow-up section once the entry set is
  approved.

## Dependency: the active-key value rule

This design assumes the key hierarchy the Bible already documents: **active moves
value, posting never does.** The live code currently deviates — `check_signature`
falls back to the `posting` key for `active`-role actions when no active key is
registered (the migration-era bootstrap). That fallback must be removed (behind
its own activation epoch, after the funded accounts register real active keys) so
that neither HONE nor an Identity NFT can ever move on a posting key. The identity
NFT sits on top of that corrected rule.

## Open questions for Shin

1. Soulbound reversibility: owner-key-reversible (proposed, anti-theft) or truly
   permanent like AmberPill?
2. Does minting new names (beyond the reserved batch) stay Shin-only, open via
   `NameAuction`, or both?
3. Should a keypair account be allowed to hold **multiple** names (aliases), or
   exactly one primary + a tradeable inventory?
4. Fee/escrow model for a sale — flat entry fee, or a `freeport`-style escrowed
   sale with the human-intent gate?

## Decisions (2026-10-25, Josh)

**Key authorization is hard-coded and exhaustive** — see `docs/KEY_AUTHORIZATION.md`.
All six roles are enumerated there; every entry maps to exactly one required role
via a single exhaustive `required_role()` match, and posting can never move value.

### 1. Soulbound — two modes
- **Soft lock:** set with the holder's `active` key, cleared with the `owner` key.
  Anti-theft: a stolen active key can lock but never *steal*; the owner recovers.
- **Permalock:** the holder can never move the name again. Unlockable **only via a
  founder multisig** (triumvirate 2-of-3: shindevlin / natoshisakamoto / josh) —
  an authority above any single owner key. For flagship identities.

### 2. Name issuance — phased
- **Phase 1 (now):** all names are **open, free, first-come**, EXCEPT reserved
  names. Shin also reserves a block of **large / trademarked names up front**
  (held as Shin inventory, soulbound) to avoid trademark disputes later.
- **Phase 2 (at 1,000 real registrations):** once `registered_count ≥ 1000`, all
  new names issue through **Namebase-style auctions** (`NameAuction*`). Reserved +
  trademark names stay Shin's regardless.
- `name_issuance` is a chain param: `open` → `auction` at the 1,000 threshold.

### 3. Primary name + tradeable inventory
- A keypair account holds an **inventory** of name-NFTs and designates **one
  primary** (its display identity). Multiple names per account are allowed.
- **Setting / changing the primary = `posting` key** — it is a display choice, not
  a value move. Doable from a dashboard, or by an agent holding only the posting
  key. (`IdentityNftSetPrimary`, posting-signed.)
- **Transferring a name-NFT = `active` key** — it is value. (`IdentityNftTransfer`.)
- **Client deliverable:** a primary-management dashboard (pick primary, view
  inventory, list/transfer). Agent can drive set-primary with the posting key.

### 4. Sale fee / escrow — recommendation
Reuse the **Freeport escrow** pattern for atomic, trustless sales:
- Seller **lists** a name at a fixed price (`active`-signed) **or** opens a
  `NameAuction`.
- Buyer's HONE **locks in escrow**; on the buyer's `Accept`, the name moves to the
  buyer and the HONE releases to the seller **atomically** — neither side can be
  cheated.
- The **"Never Auto-Sign Transfers" human-intent gate** applies to the seller's
  transfer.
- Cost: just the standard entry fee, unless Shin wants a small **marketplace fee
  to `__treasury__`** on each settled sale (open question — a flat bps cut is easy
  to add and funds the DAO; default none).
