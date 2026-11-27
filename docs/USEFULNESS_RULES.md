# Usefulness scoring rules (hone-node `usefulness.rs`)

Owner of the code: `rust/hone-node/src/usefulness.rs`. This page lists the rules by activation
epoch. Every rule is gated, so an old epoch replays exactly as it ran.

## Base rule (SensorSummary)

A report of (cell, window, metric) is *novel* if the cell has no estimate or the value moved
outside the metric's noise band. A novel report opens a pending **claim** (100 points). The first
reporter owns the estimate. A different owner within ±2 windows who matches (inside `band_at`)
**corroborates**; one who differs **contradicts**. From the decide-by epoch the verdict is taken
once, at `decide_by` (claim epoch + 2,880): evidence arriving later is ignored.

A device seat `owner@<pubkey>` counts as its owner (`owner_of`): one owner's devices never verify
or contradict each other.

## Trust fix (`TRUST_FIX_FROM_EPOCH`, 424,320)

- A claim is voided only when at least 3 owners took part and 2+ contradict and outnumber the
  corroborators; otherwise it is proven and marked `disputed`.
- Trust falls only when a claim is voided. A single contradiction of an immediate claim voids nothing.
- Hardware-dependent readings get a wider band. Trust loss is capped at 10 per owner per day
  (2,880 epochs = 96 windows). Negative trust recovers 1 point a day toward 0.

## Households (`HOUSEHOLD_FROM_EPOCH`, proposed 426,000 — Josh approves before any node upgrades)

Why: two honest phones in one home (Josh's Pixel and Shin's moto, cell `876d75d96ffffff`) read
different Wi-Fi and Bluetooth counts. Each disagreement voided a claim and cost 2 trust: josh went
to the floor (−1000, 2,123 void) while shindevlin stayed at 0.

1. **Household.** Two owners are one household when either holds:
   - *Shared home.* Their seats report the same hashed home Wi-Fi network. The phone adds one
     metric to its summary: `wifi.home:<16 hex>` (value 1), where the 16 hex are the first 8
     bytes of `SHA-256("hone-household-v1:" + lowercase home BSSID "aa:bb:cc:dd:ee:ff")`. The raw
     BSSID never leaves the phone. The metric is context: never scored, never paid, accepted only
     from the household epoch (phones must not send it before). At most 2 tokens count per owner.
   - *Signed link.* Both accounts signed a `HOUSEHOLD_LINK` entry (`a` signs as `signed_by` with
     its active key; `b_sig` is `b`'s active-key signature of the same canonical message).
     Either account revokes it with `HOUSEHOLD_UNLINK`.
   Groups are the connected sets of owners (union over shared tokens and links). The household
   id is the smallest owner in the group.
   Within a household, owners neither verify nor contradict each other (verdict `Repeat`, no
   neighbour-cell corroboration, no verification points).
2. **Bands by kind of reading.** `ble.crowd`, `wifi.ap_count`, `mobile_ap` and `wifi.rssi_*`
   use the larger of the current band and 50% of the estimate (`|est| / 2`).
3. **Two contradictors.** A claim is voided only when at least 2 distinct households, none the
   claim owner's own, contradict it and outnumber the corroborating households. One household
   alone never voids. Corroborators in the claim owner's household earn nothing.
4. **Trust.** As the trust fix: −2 per contradicting household on void, +1 per corroborating
   household on proven, daily loss cap 10, +1 a day recovery toward 0.
5. **One-time correction.** At `HOUSEHOLD_FROM_EPOCH`, `utrust:josh` is set to 0 and a system
   `TRUST_RESET { owner, from, to, reason }` record is written to the account history
   (`GET /api/account/josh/history`, role `trust_reset`) and the global index. Voided claims stay
   voided. One day later (`TRUST_SWEEP_DELAY_EPOCHS`, because home tokens only exist after phones
   update) the same reset applies once to every other owner with negative trust whose every
   voided claim was contradicted only by members of their own household. The list is stored
   under `utrust_sweep` and can be previewed with `GET /api/sensor/usefulness-reset-preview`.

Before `HOUSEHOLD_FROM_EPOCH` the trust-fix rule runs unchanged. Home tokens are not read and
HouseholdLink / HouseholdUnlink entries are rejected.

### API

`GET /api/sensor/usefulness/:owner` adds `household_from_epoch`, `household` (members of the
owner's household), `trust_reset`, and per claim `disputed`, `contra` (the owners that
contradicted) and `voided_by` (the contradicting owners, only when voided).
`POST /api/account/household/link` and `/unlink` take the entry body.

### Limits

A token is a salted hash of a public identifier, so someone who knows a victim's home BSSID
could claim its token and join that household; the cost is only that the two stop checking each
other. Each owner counts at most 2 tokens so one account cannot bridge many households.
