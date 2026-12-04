# Freeport gaps: spec vs code

Checked 2026-12-04 against `main` at 4731a794. Spec: docs/freeport/SPEC.md. Line numbers are for that commit.

Severity: **critical** = funds can be taken or lost, or anyone can act as anyone; **high** = the spec's core guarantee is missing or state is forgeable; **medium** = wrong or missing behaviour with limited harm; **low** = cleanup, naming, docs.

Milestones: F0 cleanup (docs and names), F1 escrow on chain, F2 accounts, F3 sidecar reads chain, F4 store UI, F5 digital pilot, F6 trust layer, F7 rules, F8 fees.

**Josh's go**: every item marked "Josh" touches tokens, balances, fees, protocol accounts or needs a node upgrade, and ships only on Josh's go. Fixing them in a branch with tests is fine; deploying to a running node is not.

| # | Where | Gap | Severity | Fix in | Josh |
|---|---|---|---|---|---|
| 1 | rust/hone-node/src/tx.rs:2241 | `FreeportAuctionBid` never checks `signed_by == bidder`. Any account with a key can sign a bid naming someone else as `bidder`; `apply_bid` (auction.rs:128) debits the victim. A seller can open an auction, bid with a victim's balance, and settle to themselves. Same pattern on Open (tx.rs:2233, `seller`) and Settle (tx.rs:2249). The name-auction arms (tx.rs:2199-2230) have the same hole, outside Freeport but same fix. | critical | F1 | Josh (node upgrade) |
| 2 | rust/hone-node/src/auction.rs:82 | `apply_freeport_open` does not check that `auction_id` is new. A second open with the same id overwrites the state, and the current top bidder's debited funds are never refunded. | critical | F1 | Josh |
| 3 | rust/hone-market/src/routes/auth.rs:19 | Login accepts any 64-hex string as a "posting key" and issues a 24 h JWT for any username. It never checks the key against the chain, so anyone can act as any buyer or seller in hone-market. | critical | F3 | |
| 4 | website/store.html:1593, website/vendor.html:1025 | Sign-in asks the user to paste their posting key into a form that is sent to the server. If users paste the private key (the usual meaning), it leaves their device; if they paste the public key, the login is open to anyone (item 3). Spec section 8: keys never leave the device, front ends sign in the browser. | critical | F4 (with F3) | |
| 5 | rust/hone-node/src/tx.rs:830-834 | OrderPlace, OrderFulfill, OrderCancel, OrderDispute and EscrowRelease are unsigned pass-through: no signature, no `signed_by` binding, no validity check. Anyone can put any order record on chain for any account. | high | F1 | Josh |
| 6 | rust/hone-node/src/chain.rs:2246-2254 | All nine commerce entries apply as no-ops. No store, product, order, stock or escrow state exists on chain; no HONE moves. Spec sections 4 to 6. | high | F1 | Josh |
| 7 | rust/hone-node/src/tx.rs:216 | `is_system_entry` does not include `EscrowRelease`; users can submit it (entry.rs:1013 has no signer at all). Spec: EscrowRelease and EscrowRefund are protocol-only. | high | F1 | Josh |
| 8 | rust/hone-node/crates/hone-types/src/entry.rs:929-1028 | Missing entry types: OrderDeliver, EscrowRefund, FreeportAuctionCancel (section 2558), ReputationVote. No settlement pass or timeouts in the node; the only timeout sweep is local to the sidecar (rust/hone-market/src/main.rs:55-80). | high | F1 (ReputationVote, AuctionCancel: F6) | Josh |
| 9 | rust/hone-node/src/tx.rs:2972 | `check_signature` falls back to the posting key when the requested role has no key. The auction arms ask for "active" through it (tx.rs:2236, 2244, 2252), so a posting key can move funds. Spec: value entries use `check_value_signature` (tx.rs:3122), no fallback; seek is strict too. | high | F1 | Josh |
| 10 | rust/hone-node/src/tx.rs:3433-3457 | Canonical signing messages leave fields out: ProductCreate omits `delivery_cid`, `stock`, `metadata`; ProductUpdate and StoreUpdate omit `metadata`. A relay can swap a product's `delivery_cid` without breaking the seller's signature. | high | F1 | Josh |
| 11 | rust/hone-node/src/auction.rs:128, 133, 162 | Bids are debited into nothing (no escrow account) and credited back from nothing; `apply_settle` ignores credit errors (`let _ =`). Spec: bids sit in `freeport-escrow` and the escrow invariant holds. | high | F1 | Josh |
| 12 | rust/hone-node/src/api.rs:527, rust/hone-node/src/peer_commerce.rs:22 | `POST /api/commerce/storefront` writes `storefront:{account}` straight into node state: no ledger entry, no signature. Anyone can overwrite any storefront on that node, and nodes disagree. Spec section 13: retire it. | high | F3 | |
| 13 | rust/hone-market/src/ledger.rs:12, 61 | hone-market keeps stores, products, orders and the escrow flag in its own `pending-entries.jsonl`, never submits anything to a node, and only reads legacy `data/blocks/*.bin` files. Orders and escrow are not on chain at all. | high | F3 | |
| 14 | rust/hone-market/src/routes/orders.rs:114, 203 | Digital "delivery" is a licence key `sha256(order_id | seller)` that anyone can compute, plus an unencrypted CID. Spec section 7: content encrypted with K, K wrapped to the buyer's key. | high | F5 | |
| 15 | rust/hone-market/src/routes/orders.rs:112-130 | Auto-deliver writes an ORDER_FULFILL in the seller's name without any seller key, inside the buyer's request. Spec: the seller's own fulfil service signs with the seller's seek key. | high | F5 | |
| 16 | rust/hone-node/genesis.json:9, rust/hone-node/genesis-required-accounts.txt:29 | `freeport` exists with a posting key only; `freeport-escrow` exists nowhere (not in genesis, not in the required list, not reserved). Neither was recreated on the live chain after re-genesis. | medium | F2 | Josh (Josh signs) |
| 17 | rust/hone-node/crates/hone-types/src/entry.rs:942 | ProductCreate has no `category`, no `content_hash`, no `nonce`; `product_type` is free text; `product_id` is client-chosen with no uniqueness check. Spec 5.1 and 11.3. | medium | F1 (category list also F7) | Josh |
| 18 | rust/hone-node/crates/hone-types/src/entry.rs:970 | OrderPlace `order_id` is client-chosen; no price check against the product, no stock check, `token` is free text, `buyer_pubkey` free-form. Spec 5.2: derived id, `total_price == current_price * quantity`, HONE only, memo key default. | medium | F1 | Josh |
| 19 | rust/hone-node/crates/hone-types/src/entry.rs:985 | OrderFulfill has no `wrapped_key`, `ephemeral_pubkey` or AEAD nonce; `tracking` is plaintext. Spec 5.2 and 8. | medium | F5 | Josh |
| 20 | rust/hone-node/crates/hone-types/src/entry.rs:931, 1021 | StoreUpdate has no `active` (no way to close a store) and no `nonce`; FlashSale has no `start_epoch` and no cap on length. | medium | F1 | Josh |
| 21 | rust/hone-node/src/auction.rs:82, 171 | Freeport auctions take free-form `item_type` / `item_id`, never check the seller owns the item, and settlement only writes `freeport_owner:*` (read by nothing). The winner gets no order and no delivery. Spec 9: auctions are tied to a product and settle into an order. | medium | F6 | Josh |
| 22 | rust/hone-node/src/api.rs:10508, rust/hone-node/src/tx.rs:3842 | The auction routes set `auction_id` and `epoch` on the server, and auctions sign through the generic full-JSON arm, which includes `epoch`. A client cannot sign before the server picks the epoch. Spec 5: epoch excluded, ids derived from nonce. | medium | F1 | Josh |
| 23 | rust/hone-market/src/models.rs:12, 120, 175; routes/orders.rs:75 | Amounts are `f64` (price, total, escrow_amount, tips). Spec 1: integer hunits only. | medium | F3 | |
| 24 | rust/hone-market/src/routes/orders.rs:92 | Shipping address stored in plaintext in the order record. Spec 8: encrypted to the seller's memo key (`shipping_cid`). Physical goods are later. | medium | F3 | |
| 25 | rust/hone-market/src/routes/stores.rs:276 | Carrier `account_id` written in plaintext to `pending-entries.jsonl`, in the same stream that is meant to mirror ledger entries. Spec 12: off chain is right (q25), but encrypted at rest and never in a ledger-shaped record. | medium | F3 | |
| 26 | rust/hone-market/src/routes/stores.rs:37-50, bonding_curve.rs:4-6 | Store opening records a client-reported `stake_paid_usd` against a USD float bonding curve. No payment happens. Spec 10: store fees and stakes are zero hooks until F8. | medium | F8 | Josh |
| 27 | rust/hone-market/src/state.rs:33-54 | Sidecar entry names that are not ledger types: STORE_OPEN, ORDER_DELIVERED, PRODUCT_DELIST, STORE_SHIPPING_LINK/UNLINK, OFFER_*, REPUTATION_VOTE, Q&A. Schema drift from the node. | medium | F3 | |
| 28 | website/store.html, website/vendor.html | No category on listings, no region detection, no region switch, no hide list, no age gate; `website/freeport/region-rules.json` and `hidden.json` do not exist. Spec 11. | medium | F7 (UI in F4) | |
| 29 | (missing) | No local IP-to-region database and no decision on who writes and maintains the region rules. Spec 11.3 open work. | medium | F7 | |
| 30 | rust/hone-node/src/api.rs:492-494 | No API for stores, products or orders on the node (only auctions and the unsigned storefront). Front ends must read catalog and orders from any node. | medium | F3 | |
| 31 | rust/hone-node/crates/hone-types/src/entry.rs:1021; chain.rs:2254 | FlashSale is stored nowhere, so it changes no price. | low | F1 | Josh |
| 32 | rust/hone-market/src/main.rs:164 | CORS allows any origin, method and header on authenticated routes. | low | F3 | |
| 33 | docs/FREEPORT_PROTOCOL.md:13-21, docs/NATIVE_PROTOCOLS.md:33 | Key-role table (memo signs OrderPlace, seek releases escrow, hide receives goods) contradicts the spec's mapping. | low | F0 cleanup | |
| 34 | docs/FREEPORT_PROTOCOL_WHITEPAPER.md:1399, 1437, 1472, 1493, 1535, 1215 | Appendix M.3 puts carrier credentials on chain; M.5 signer column; N.1/N.5 separate fulfill and service keys; N.2 "Phase G" social escrow; 13.3 presents fees as active. All superseded by the spec. | low | F0 cleanup | |
| 35 | CLAUDE.md:98, AGENTS.md:98, freeport/ | The NAT routing design still uses the name `freeport` (folder and both instruction files). Rename to hone-tunnel (q20). | low | F0 cleanup | |
| 36 | docs/FREEPORT_PROTOCOL_WHITEPAPER.md:1 | The chain whitepaper is still titled "Freeport Protocol (FP)". Retitle so Freeport means only the marketplace (q20). | low | F0 cleanup | |

## Count by severity

| Severity | Count |
|---|---|
| critical | 4 |
| high | 11 |
| medium | 15 |
| low | 6 |
| **total** | **36** |

Items needing Josh's go: 1, 2, 5, 6, 7, 8, 9, 10, 11, 16, 17, 18, 19, 20, 21, 22, 26, 31 (18 items: every node-side change ships as one node upgrade; 16 needs his signature; 26 is fees).

## Note on today's exposure

Items 1, 2, 9 and 11 are live on any node running `main` now: Freeport auction entries already move real balances. Items 3 and 4 matter wherever hone-market is reachable. Until F1 ships, the safe interim is to keep hone-market and the auction routes off public gateways. That interim step is itself a running-node change and is for Josh to decide.
