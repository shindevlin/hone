# Freeport specification

Version: F0 (2026-12-04). Status: authoritative design. Nothing here is live until the milestone named in GAPS.md ships.
Replaces, for the marketplace: docs/FREEPORT_PROTOCOL.md, the Freeport section of docs/NATIVE_PROTOCOLS.md, and Appendix M, Appendix N and sections 13.3/13.4 of docs/FREEPORT_PROTOCOL_WHITEPAPER.md. Where those disagree with this file, this file wins.
Differences between this spec and today's code: docs/freeport/GAPS.md.

Decisions this spec is built on (Josh, 4 Dec 2026, `_project/decisions.md`, q20 to q25):
- Freeport means only the marketplace.
- Digital goods first, on testnet.
- Escrow is held and moved by the chain itself (consensus), never by the hone-market sidecar.
- Digital goods settle instantly: payment, encrypted delivery and escrow release land in the same block.
- Listing policy and legal check before any public store. The protocol itself is permissionless (section 11).
- Fees (1% order fee split, store bonding curve) are off by default, testnet included, until Josh approves.
- Carrier shipping credentials never go on chain.

Anything in this spec that touches tokens, balances, fees, protocol accounts or needs a node upgrade ships only on Josh's go.

---

## 1. Scope and names

- **Freeport**: Hone's native marketplace. Stores, products, orders, escrow, digital delivery, auctions and reputation, as ledger entries applied by every node.
- **hone-tunnel**: the unrelated NAT port-routing design that today sits in the repo folder `freeport/`. It is renamed (q20) and is out of scope here.
- **hone-market**: an optional sidecar a seller runs for their own tooling (order inbox, label printing, fulfil service). It holds no money and is never a source of truth for orders or escrow.
- **Front end**: any page that shows the catalog (website/store.html, website/vendor.html, other people's sites). Front ends read the chain from any node.
- **Units**: every amount is an integer `Hunits` (u64, 1 HONE = 10^10 hunits). No floats anywhere in entries, state or APIs. Arithmetic is checked; overflow rejects the entry.
- **Token**: F1 to F5 accept only the native token (`token == "HONE"`, `NATIVE_TOKEN`). Other tokens are rejected until a later spec adds them.
- **Epoch**: 30 seconds. The epoch is the block.

In scope: the entry types, state, validity rules and settlement below. Out of scope: shipping labels, vendor order tooling, carrier accounts, Tor setup, Amazon import (all sidecar features), and the hone-tunnel router.

## 2. Accounts

| Account | Kind | Keys | Purpose |
|---|---|---|---|
| `freeport` | Protocol authority (named, in genesis) | posting only, held by Shin; never an active key while fees are off | Names the protocol. Receives nothing while fees are off. Cannot sign any order, escrow or auction entry. |
| `freeport-escrow` | Module account (reserved, keyless) | none | Holds every open order's payment and every live auction bid. Only protocol settlement can debit it. |

Rules:
- `freeport-escrow` has no keys. Any user entry with `signed_by`, `from` or `account` equal to `freeport-escrow` is rejected. A Transfer to it is rejected (funds enter only through OrderPlace and auction bids).
- Invariant, checked in tests and by `GET /api/freeport/escrow/audit`: balance of `freeport-escrow` == sum of `amount` over orders in state Placed, Fulfilled or Disputed + sum of current top bids over open auctions.
- `freeport-escrow` is created by a one-time protocol entry at `FREEPORT_ACTIVATION_EPOCH` (F2) with zero balance, and is added to `genesis-required-accounts.txt` as a reserved name. Creating it on the live chain is Josh's go (F2).
- `freeport` keeps its genesis posting key. It gets an active key only if and when fees are switched on (F8).

## 3. Key roles

One mapping, used by every Freeport entry:

| Role | Signs | Why |
|---|---|---|
| owner | key rotation only (existing AccountUpdateKey) | unchanged |
| **active** | everything that moves money or commits to a sale: OrderPlace, OrderDeliver, OrderCancel, OrderDispute, OrderFulfill for physical or manual orders, FreeportAuctionOpen, FreeportAuctionBid, FreeportAuctionCancel | value role: checked with `check_value_signature` (owner or active, **no posting fallback**) |
| **posting** | catalog and talk: StoreUpdate, ProductCreate, ProductUpdate, FlashSale, ReputationVote | operate role: a stolen posting key can deface a store but never move HONE |
| **memo** | nothing; its public key is the buyer's delivery address (encrypted goods and encrypted order data are addressed to it) | encryption inbox |
| **seek** | OrderFulfill for **digital auto-deliver orders only**, from the seller's always-on fulfil service | lets a seller's service deliver instantly without the seller's active key on a server; a stolen seek key can only deliver goods, never move money |
| hide | not used by Freeport | |

Validation: the signer's key for the role must be registered. For active and seek there is no fallback to posting (today's `check_signature` falls back, see GAPS). `signed_by` must equal the entry's actor field (buyer, seller, bidder, opener) on every entry.

**Which source this replaces.** This adopts the structure of whitepaper Appendix N.1 (posting for catalog, active for money, memo as the encryption inbox) and takes one idea from docs/FREEPORT_PROTOCOL.md (`seek` as the auto-delivery key, in place of N.5's separate fulfill key and its registration entries). It **replaces the key-role table of docs/FREEPORT_PROTOCOL.md** (memo signing OrderPlace, seek releasing escrow, hide receiving goods) and **the signer column of Appendix M.5** (active for store edits, posting for fulfil). Reasons: it matches the node's existing capability model (value entries need owner or active, `check_value_signature` in tx.rs), so no posting-key compromise can move funds; it needs no new key types because all six slots already exist on every account; and escrow release is written by the protocol, so no user key ever "releases escrow".

## 4. State

All state lives in the node's state store, rebuilt identically by replay. Keys:

- `fp:store:{seller}:{store_id}` → Store `{ seller, store_id, name, description, onion_address, metadata_cid, active, created_epoch, updated_epoch }`
- `fp:product:{product_id}` → Product `{ seller, store_id, title, category, product_type, price, token, stock, active, delivery_cid, content_hash, metadata_cid, flash: {sale_price, start_epoch, expires_epoch}?, created_epoch }`
- `fp:order:{order_id}` → Order `{ order_id, buyer, seller, product_id, quantity, amount, token, delivery_pubkey, state, placed_epoch, fulfilled_epoch, deadline_epoch, dispute: {...}?, delivery: {...}? }`
- `fp:deadline:{epoch}:{order_id}` → index for the settlement pass
- `fp:auction:{auction_id}` → as today's AuctionState, plus `product_id`
- `fp:rep:{order_id}:{from}` → ReputationVote

`product_id` and `order_id` are global. They are derived, not chosen:
- `product_id = "p-" + hex(sha256(chain_id | seller | store_id | nonce))[..32]`
- `order_id   = "o-" + hex(sha256(chain_id | buyer | nonce))[..32]`
- `auction_id = "a-" + hex(sha256(chain_id | seller | nonce))[..32]`

The node recomputes the id and rejects the entry if it does not match or already exists. Every entry that creates an object carries the actor's `nonce`; the node checks and bumps it (existing `check_nonce` / `bump_nonce`).

## 5. Entry types

All entries: `epoch` is set by the receiving node and excluded from the signature. The signature covers every other field via a dedicated `canonical_signing_message` arm (no field may be left out; the generic full-JSON arm is not used for Freeport). Strings are bounded (ids 64, titles 200, names 100, descriptions 2000, CIDs 100). Optional large data goes to HONE-FS and only its CID is on chain.

### 5.1 Catalog (posting)

**StoreUpdate** `{ seller, store_id, name?, description?, onion_address?, metadata_cid?, active?, nonce, signed_by, epoch }`
- Signer: posting of `seller`. `signed_by == seller`.
- Valid: `store_id` matches `[a-z0-9-]{1,40}`. First update for a `(seller, store_id)` creates the store and needs `name`. `onion_address`, if set, is a v3 onion name.
- Effect: create or update the store. `active = false` closes it: its products stop being orderable; open orders are unaffected.

**ProductCreate** `{ seller, store_id, product_id, title, category, product_type, price, token, stock?, delivery_cid?, content_hash?, metadata_cid?, nonce, signed_by, epoch }`
- Signer: posting of `seller`.
- Valid: store exists, is active and belongs to `seller`; `product_id` matches its derivation; `price >= 1`; `token == "HONE"`; `category` is in the category list v1 (section 11.3); `product_type` is `digital` | `physical` | `service`. `digital` requires `delivery_cid` and `content_hash` (sha256 of the encrypted blob). `stock` absent means unlimited.
- Effect: product stored, `active = true`.
- `delivery_cid` points at the content encrypted once with a random content key (section 8). It is not a secret; the content key is.

**ProductUpdate** `{ seller, product_id, price?, stock?, active?, delivery_cid?, content_hash?, metadata_cid?, category?, nonce, signed_by, epoch }`
- Signer: posting of `seller`; product belongs to `seller`. Same field rules as create. Changing `delivery_cid` requires `content_hash` with it.
- Effect: fields replaced. Open orders keep the amount they locked.

**FlashSale** `{ seller, product_id, sale_price, start_epoch, expires_epoch, nonce, signed_by, epoch }`
- Signer: posting of `seller`. Valid: `1 <= sale_price < price`, `start_epoch < expires_epoch`, `expires_epoch - start_epoch <= 20_160` (7 days). Replaces any existing flash on the product.
- Effect: while `start_epoch <= epoch < expires_epoch`, the product's current price is `sale_price`.

### 5.2 Orders (active, except digital fulfil by seek)

**OrderPlace** `{ order_id, buyer, seller, product_id, quantity, total_price, token, delivery_pubkey?, shipping_cid?, nonce, signed_by, epoch }`
- Signer: active of `buyer`.
- Valid: product active and its store active; `seller` is the product's seller; `buyer != seller`; `1 <= quantity <= 1000`; `quantity <= stock` when stock is set; `total_price == current_price * quantity` (checked mul) at the applying epoch, so the buyer never pays more than they signed; buyer's liquid balance `>= total_price`. Digital products need a delivery key: `delivery_pubkey` (32-byte X25519, hex) or, if absent, the buyer's registered memo key. `shipping_cid` (physical only, later) is a HONE-FS blob encrypted to the seller's memo key.
- Effect: debit `buyer` by `total_price`, credit `freeport-escrow`; decrement stock; order state **Placed**; `deadline_epoch = epoch + FULFIL_WINDOW` (digital) or `epoch + SHIP_WINDOW` (physical, service).

**OrderFulfill** `{ order_id, seller, delivery: { cid, wrapped_key, ephemeral_pubkey, nonce }?, tracking_cid?, signed_by, epoch }`
- Signer: for a digital order, seek **or** active of `seller`; for physical or service, active of `seller`.
- Valid: order exists in state Placed; `seller` matches; digital needs `delivery` with `cid == product.delivery_cid` at order time; physical may carry `tracking_cid` (carrier and tracking number encrypted to the buyer's memo key).
- Effect: state **Fulfilled**, `fulfilled_epoch = epoch`. Digital orders are released in the same epoch by the settlement pass (section 7). Physical: `deadline_epoch = epoch + CONFIRM_WINDOW`.
- An OrderFulfill whose OrderPlace is in the same epoch but sorts after it (sha256 order) is held and applied after all user entries of that epoch, so order within the epoch never matters.

**OrderDeliver** `{ order_id, buyer, nonce, signed_by, epoch }` (new; replaces the sidecar's ORDER_DELIVERED)
- Signer: active of `buyer`. Valid: order in Fulfilled or Disputed (withdraws the dispute).
- Effect: state **Delivered**; the settlement pass releases escrow this epoch.

**OrderCancel** `{ order_id, cancelled_by, reason_code, nonce, signed_by, epoch }`
- Signer: active of `cancelled_by`, which is the buyer or the seller.
- Valid: buyer may cancel only in Placed; seller may cancel in Placed or Fulfilled (a seller cancel is a full refund). `reason_code` is a u8 from a fixed list; free text goes off chain.
- Effect: state **Cancelled**; the settlement pass refunds the buyer this epoch; stock restored.

**OrderDispute** `{ order_id, buyer, reason_code, evidence_cid?, nonce, signed_by, epoch }`
- Signer: active of `buyer`. Valid: physical or service order in Placed or Fulfilled. Digital orders cannot be disputed on chain once released (they settle instantly; section 7.2).
- Effect: state **Disputed**, escrow frozen, `deadline_epoch = epoch + DISPUTE_WINDOW`.

### 5.3 Protocol-written entries (never user-submitted)

Both are added to `is_system_entry`, so the API rejects them from users. They are produced by every node in the settlement pass at the end of the epoch, sorted by `order_id`, and recorded with the epoch like reward entries.

**EscrowRelease** `{ order_id, seller, amount, fee, token, reason, epoch }` — debit `freeport-escrow` by `amount`, credit `seller` with `amount - fee`, route `fee` through the fee hook (section 10; zero by default). `reason`: `digital_instant` | `delivered` | `confirm_timeout` | `dispute_resolved` | `auction_settled`.

**EscrowRefund** `{ order_id, buyer, amount, token, reason, epoch }` (new) — debit `freeport-escrow`, credit `buyer`. `reason`: `cancelled` | `fulfil_timeout` | `dispute_timeout` | `dispute_resolved` | `outbid` | `auction_cancelled`.

### 5.4 Reputation (posting, F6)

**ReputationVote** `{ order_id, from, to, vote, memo_cid?, nonce, signed_by, epoch }`
- Signer: posting of `from`. Valid: order Released (not refunded); `from` is the buyer or the seller of that order and `to` is the other one; one vote per `(order_id, from)`; `vote ∈ {-1, 0, +1}`; `memo_cid` is encrypted to `to`'s memo key.
- Effect: stored. Scores are computed by readers, not by consensus.

### 5.5 Auctions (active)

See section 9.

## 6. Escrow state machine

```
                 OrderPlace (buyer active, funds -> freeport-escrow)
                        |
                        v
   +---------------- Placed ----------------+-------------------+
   | OrderCancel        | OrderFulfill       | deadline passed   | OrderDispute (physical)
   v                    v                    v                   v
Cancelled           Fulfilled            Expired             Disputed
 (refund)               |                 (refund)              |
             +----------+-----------+----------------+          | OrderDeliver (buyer withdraws)
             | digital: same epoch  | OrderDeliver    | confirm   | -> Delivered
             v                      v                 | timeout   | deadline passed
          Released <------------ Delivered            v           v
                                                   Released    Refunded (F1 rule)
                                                              or panel ruling (F6)
```

| From | Event | To | Money (written by settlement pass) |
|---|---|---|---|
| — | OrderPlace | Placed | buyer → escrow (in the entry itself) |
| Placed | OrderCancel (buyer or seller) | Cancelled | EscrowRefund `cancelled` |
| Placed | deadline_epoch reached | Expired | EscrowRefund `fulfil_timeout` |
| Placed | OrderFulfill, digital | Fulfilled → Released | EscrowRelease `digital_instant`, same epoch |
| Placed | OrderFulfill, physical | Fulfilled | none |
| Placed / Fulfilled | OrderDispute (physical) | Disputed | none (frozen) |
| Fulfilled | OrderCancel (seller) | Cancelled | EscrowRefund `cancelled` |
| Fulfilled | OrderDeliver | Delivered → Released | EscrowRelease `delivered` |
| Fulfilled | deadline_epoch reached | Released | EscrowRelease `confirm_timeout` |
| Disputed | OrderDeliver | Delivered → Released | EscrowRelease `delivered` |
| Disputed | OrderCancel (seller) | Cancelled | EscrowRefund `cancelled` |
| Disputed | deadline_epoch reached | Refunded | EscrowRefund `dispute_timeout` (F1); replaced by a verifier-panel ruling in F6 |

Terminal states: Released, Cancelled, Expired, Refunded. A terminal order accepts no further entry except ReputationVote.

**Settlement pass** (every node, deterministic, after the epoch's user entries and before rewards):
1. Apply held OrderFulfill entries (same-epoch place-after-fulfil).
2. Collect orders that changed to Fulfilled-digital, Delivered or Cancelled this epoch, plus every `fp:deadline:{e}:*` with `e <= epoch`.
3. Sort by `order_id`; write one EscrowRelease or EscrowRefund each; move the funds; delete the deadline index.
4. Settle auctions whose `end_epoch < epoch` (section 9).
5. Assert the escrow invariant; a failure halts the node's apply (bug, not user error).

Windows are chain parameters (proposal values; changing them is a node upgrade):

| Parameter | Proposal | At 30 s epochs |
|---|---|---|
| `FULFIL_WINDOW` (digital) | 20 epochs | 10 minutes |
| `SHIP_WINDOW` (physical, service) | 4 800 epochs | 40 hours (whitepaper value) |
| `CONFIRM_WINDOW` | 20 160 epochs | 7 days |
| `DISPUTE_WINDOW` | 20 160 epochs | 7 days |

## 7. Instant digital settlement

### 7.1 Path

1. Seller lists a digital product: content encrypted once with a random 256-bit content key K (AES-256-GCM), ciphertext stored in HONE-FS at `delivery_cid`, `content_hash = sha256(ciphertext)` in ProductCreate. K stays with the seller's fulfil service, encrypted at rest.
2. Buyer signs OrderPlace (active). It gossips into the pending pool.
3. The seller's fulfil service (hone-market, seller's own machine) sees the OrderPlace in the pool, wraps K to the buyer's delivery key, and submits OrderFulfill signed with the seller's **seek** key.
4. Both entries seal in the same epoch. In that epoch the node: debits the buyer into escrow (OrderPlace), marks the order Fulfilled (OrderFulfill, held if it sorted first), and the settlement pass writes EscrowRelease `digital_instant` to the seller.
5. The buyer reads the OrderFulfill from any node, unwraps K with their memo (or delivery) private key, fetches `delivery_cid` from any HONE-FS host, checks `content_hash`, decrypts.

Result: payment, encrypted delivery and escrow release are in one block whenever the seller's service is online. If the OrderFulfill lands in a later epoch, release happens in that later epoch (still the same block as delivery). If no OrderFulfill arrives within `FULFIL_WINDOW`, the protocol refunds the buyer in full. The buyer never pays for something they did not receive.

### 7.2 Limits stated plainly

- The chain cannot hold secrets, so a seller service must be online to wrap K. Instant means "same block as the seller's service answers", typically the same epoch.
- All buyers of one product share K. A buyer can leak K; that is true of every digital good. Sellers who need per-buyer content (licence keys) put a per-order blob in the delivery instead (`delivery.cid` then differs from `product.delivery_cid`; validity becomes "cid present", and `content_hash` is checked off chain).
- No on-chain dispute for released digital orders. Recourse is reputation (F6) and, later, a seller bond (F8 proposal). Josh chose instant settlement over held escrow for digital (q23).

## 8. Privacy and encrypted delivery

- **Public on chain**: stores, products, prices, buyer and seller account names, order amounts and states. This is a public ledger; the store UI says so at checkout.
- **Encrypted on chain**: the wrapped content key (to the buyer's key), shipping address blob (`shipping_cid`, to the seller's memo key), tracking (`tracking_cid`, to the buyer's memo key), reputation memo text (to the subject's memo key), dispute evidence (to the panel, F6).
- **Construction**: X25519 ECDH between a fresh ephemeral key and the recipient's key (Ed25519 memo keys are converted to X25519), HKDF-SHA256 with `info = "freeport-delivery-v1" | order_id`, AES-256-GCM. Fields: `ephemeral_pubkey`, `nonce`, `wrapped_key`. No long-lived fulfil keypair is needed (replaces Appendix N.5.2 / N.6's fulfill-key ECDH).
- **Buyer delivery key**: the buyer's registered memo public key by default. `delivery_pubkey` in OrderPlace overrides it (guest checkout with a password-derived key, Appendix N.6.2, is a later item). The no-key "signed download link" path (N.6.3) is dropped: it is not confidential and needs a server.
- **Never in plaintext anywhere on chain**: shipping addresses, carrier accounts, emails, phone numbers, real names.
- **Keys never leave the user's device.** Front ends sign in the browser. No page or service ever receives a private key (today's login form does; see GAPS).

## 9. Auctions

Freeport auctions price an order instead of selling an abstract item.

**FreeportAuctionOpen** `{ auction_id, seller, product_id, quantity, min_bid, end_epoch, nonce, signed_by, epoch }` — active of `seller`. Valid: `auction_id` matches its derivation and is new; product exists, is active, belongs to `seller`, has `stock >= quantity` (stock reserved now); `min_bid >= 1`; `epoch < end_epoch <= epoch + 40_320` (14 days). Replaces today's free-form `item_type` / `item_id`.

**FreeportAuctionBid** `{ auction_id, bidder, amount, nonce, signed_by, epoch }` — active of `bidder`, `bidder != seller`. Valid: open, `epoch <= end_epoch`, `amount >= min_bid` and `amount > top_bid`, balance covers it. Effect: debit bidder into `freeport-escrow`; EscrowRefund `outbid` to the previous top bidder in the same epoch.

**FreeportAuctionCancel** `{ auction_id, seller, nonce, signed_by, epoch }` (new) — active of `seller`; only with no bids. Stock released.

**Settlement**: no user entry. In the first settlement pass after `end_epoch`, a won auction becomes an order (state Placed, `amount = top_bid`, already in escrow, `order_id` derived from the auction id) and then follows the normal digital or physical path. No bids: closed, stock released. `FreeportAuctionSettle` stays decodable for replay but is rejected after activation.

## 10. Fees: hooks, default zero

Fee logic exists only as parameters read by the settlement pass. Default values are all zero, testnet included (q24):

| Parameter | Default | Whitepaper proposal (not active) |
|---|---|---|
| `ORDER_FEE_BPS` | 0 | 100 (1%) |
| `ORDER_FEE_SPLIT` | — | 50% `hone_recycle`, 40% store stakers pro rata, 10% reputation bonus pool |
| `STORE_OPEN_FEE` | 0 | linear bonding curve per slot, paid 50% `hone_recycle`, 50% `hone_treasury` |
| `STORE_STAKE_PER_SLOT` | 0 | 1 HONE per slot |
| `LISTING_STORAGE_FEE` | 0 | per active listing |

- `fee = amount * ORDER_FEE_BPS / 10_000`, integer, rounded down, computed only in EscrowRelease. With all zero, sellers receive the full amount and no account other than buyer, seller and `freeport-escrow` is touched.
- The bonding curve in hone-market is in USD floats and self-reported; it has no effect on chain and stays out of the protocol until F8.
- Any non-zero value is a node upgrade and Josh's go (F8).

## 11. Moderation model

### 11.1 The chain is permissionless

Freeport is on a blockchain, so the protocol never blocks anyone from opening a store or listing a product (Josh, 4 Dec 2026). Validity rules check form only: signatures, balances, ids, field formats, the category being one of the listed codes. No node rejects an entry for what it sells, and nothing is deleted from the chain.

### 11.2 Curation happens at the front end

- The listing policy (q23) applies only to what Hone's own front ends show: the store on honemesh.net, featured stores, and the default view of Hone-run gateways.
- Hone's front ends **hide** listings; they never delete or block them on chain. A hidden listing stays on chain and visible through the raw API and other front ends.
- Other front ends choose their own lists. The store page accepts `?node=` and can be pointed at any node; nothing in the protocol prefers Hone's lists.
- Hone's hide list lives with the website (`website/freeport/hidden.json`: product ids and store ids with a reason code), reviewed under the listing policy.

### 11.3 Regional view (Hone's own front ends only)

Hone's main site never shows anything illegal where the viewer is. The chain stays permissionless; this is display only.

- **Region from IP, automatically.** The viewer's region is picked per request from their IP: country, plus state or province where the laws differ (US states, Canadian provinces, Australian states, and so on as the rules file needs).
- **Visible switch.** The page shows the region it is using and lets the viewer change it. A manual choice is kept in the browser (localStorage), not on a server.
- **No IP logging.** Geolocation happens per request, in memory. The IP is never logged, stored, or sent to an outside service. The lookup uses a locally downloaded country/region database on the server that serves the page (for example a free GeoLite2-style country file refreshed monthly), never a third-party API.
- **Category is required.** Every ProductCreate carries `category`, one code from the fixed list v1 below. The node checks it is in the list; it does not judge it.
- **Rules file.** `website/freeport/region-rules.json` in this repo maps `region → category → allowed | hidden | age_gated`, with a `default` region entry. Age-gated listings need the viewer to confirm their age before they show.
- **Hidden until reviewed.** On the main site, a listing with no category (entries from before activation), a category the rules file does not cover, or a region with no rules is hidden until reviewed.
- **Per-region flags.** A listing flagged illegal in a region is hidden for that region only. Flags live in the rules file (`overrides: { product_id: { region: hidden } }`).

Category list v1 (codes): `software`, `app-build`, `firmware`, `data-feed`, `dataset`, `ai-model`, `ebook`, `music`, `video`, `image`, `font`, `template`, `course`, `game`, `digital-service`, `physical-general`, `electronics`, `clothing`, `books-physical`, `art-physical`, `food`, `alcohol`, `tobacco-nicotine`, `cannabis-hemp`, `adult`, `weapons-parts`, `medical`, `financial-service`, `other`. Regulated codes exist so listings can be classified and hidden where they are not allowed; `other` is hidden on Hone's main site until reviewed. Adding a code is a node upgrade; the rules file can change any time.

Open work (F7): who writes and maintains the region rules (comes out of the legal check per launch country), the review process for hidden-until-reviewed listings, and choosing and packaging the local geolocation database.

## 12. What stays off chain

- **Carrier credentials** (UPS, FedEx, USPS, DHL, Pirate Ship, ShipStation, EasyPost account ids and API keys): only in the seller's own hone-market, encrypted at rest with a key on the seller's machine. Never on chain, never in a gateway (q25). Replaces whitepaper M.3 "Shipping accounts", and STORE_SHIPPING_LINK / UNLINK are not ledger entries.
- **Vendor order tooling**: label printing, order inbox, notifications (Telegram), Amazon import, media hosting, Tor hidden-service setup, offers and counter-offers, wishlist, follows, product Q&A. These are sidecar or front-end features. Where one produces something binding (an accepted offer), it ends in an ordinary OrderPlace at the agreed price via a FlashSale or a per-buyer product.
- **The content key K** and the plaintext of digital goods.
- hone-market may cache chain state for speed, but rebuilds it from the chain and never writes order or escrow state of its own (F3).

## 13. Migration from today's entries

- **Activation**: everything above applies from `FREEPORT_ACTIVATION_EPOCH` (testnet first, a node upgrade on Josh's go). Entries before it replay exactly as today: StoreUpdate, ProductCreate, ProductUpdate, OrderPlace, OrderFulfill, OrderCancel, OrderDispute, EscrowRelease and FlashSale are no-ops, and the three auction entries keep today's apply. This keeps old epochs' state hashes identical.
- **Schema**: new fields are added with `#[serde(default)]` so old entries still decode. New variants: OrderDeliver, EscrowRefund, FreeportAuctionCancel, ReputationVote. `FreeportAuctionOpen.item_type` / `item_id` become optional and are rejected after activation in favour of `product_id`.
- **No balances to migrate**: no on-chain order ever moved HONE (they were inert), so there is no escrow to carry over. Open auctions at activation finish under the old rules.
- **Sellers republish**: stores and products in hone-market's `pending-entries.jsonl` were never on chain. Sellers re-sign them as StoreUpdate / ProductCreate with a category (a vendor-page "publish to chain" button, F3/F4). Old local orders stay readable in the sidecar as history only.
- **Retired**: the unsigned `/api/commerce/storefront` register (`peer_commerce.rs`) and its node-local `storefront:` keys; hone-market's own JWT login; sidecar entry names that are not ledger types (ORDER_DELIVERED, STORE_OPEN, PRODUCT_DELIST, STORE_SHIPPING_*, OFFER_*, REPUTATION_VOTE as sidecar records).
- **Docs**: FREEPORT_PROTOCOL.md and the Freeport section of NATIVE_PROTOCOLS.md become short pointers to this file; whitepaper Appendices M and N and 13.3/13.4 get a note that this spec supersedes them (F0 cleanup).

## 14. Tests every milestone must keep green

- Replay: a chain with Freeport entries before and after activation gives identical state hashes on two nodes.
- Escrow invariant after every epoch in a fuzzed sequence of place, fulfil, deliver, cancel, dispute and timeouts.
- Ordering: OrderFulfill sorting before its OrderPlace in the same epoch still settles in that epoch.
- Adversarial: wrong signer, posting key signing a value entry, `signed_by != actor`, duplicate ids, price changed between sign and apply, overflow, user-submitted EscrowRelease or EscrowRefund, entries from or to `freeport-escrow`.
- Fees zero: no account other than buyer, seller and `freeport-escrow` changes balance.
