# Referral split: club owner 50 / sharer 50

Josh, 25 Nov 2026 (order `hone-referral-split-1125`). Birderlands proposed 70/30
(`hone-proposal-referral-split-2026-11-25`); Josh chose **50/50**, so both the club owner and the person
who shared the invite are pushed to share.

The share this applies to is the one that today goes to an email-only player's referrer, until the player
ties a chain account, per the existing payee rule.

| who is set | who is paid |
|---|---|
| sharer (`ref`) and club owner (`ref_club`) | club owner `HONE_REFERRAL_CLUB_SHARE` (default 0.5), the sharer the rest |
| sharer only | the sharer gets 100% |
| club owner only | the club owner gets 100% |
| neither | the community pool, as today |

Rounding: integer units only, the club owner gets `floor(total × share)` and the **remainder goes to the
sharer**, so the two always add up to `total`. If both fields name the same handle, that handle is paid
once, in full.

## Where this lives (and where it does not)

- **Sign-up fields: this repo.** `services/hone-birds/hone_accounts.py` accepts `ref` (the sharer, as
  before) and the new optional `ref_club` (the club owner), stores both on the account (`users.ref`,
  `users.ref_club`, `'none'` when absent), refuses either when it is not an existing chain account
  (`ref_ok`), when it is the account being created, when it shares that account's signing (posting) key, or
  when it shares a seat key with the phone. `GET /api/accounts/ref/<code>` answers for either kind of code,
  and `GET /api/accounts/me` shows both handles. A referrer who later ties a chain account is carried over
  by the merge, so the invite stays payable.
- **The payee rule is not in this repo.** There is no referrer payout in `services/hone-birds`, in
  `rust/hone-node`, in `rust/chain-core`, or in the app on this branch: the rule that pays an email-only
  player's share to a referrer lives in chain code, which chain recovery owns. Per the order it was **not
  touched** here. The exact change is below, and belongs in `X:\hone-bridge\NOTES-for-ash.md`.
- `services/hone-birds/hone_referral.py` is the reference implementation and the parameter reader
  (`HONE_REFERRAL_CLUB_SHARE`, unset = 0.5; values outside 0..1 clamp, an unreadable value falls back to
  0.5). `services/hone-birds/test_referral.py` covers the four cases, the rounding remainder, the
  unreadable/clamped parameter, the self-referral refusal, the shared-key and shared-seat refusals, the
  merge, and both handles on `/me`.

## The exact change for chain code (append to `X:\hone-bridge\NOTES-for-ash.md`)

1. Find the **payee rule**: the function that resolves an email-only player's referral share to a single
   referrer handle today. It must resolve **two** handles, the sharer (`ref`) and the club owner
   (`ref_club`), from the Hone account row (`users.ref`, `users.ref_club` in
   `/var/lib/hone-birds/birds.db`, handles, `'none'` when absent). Wait for the hone-birds release that
   carries `ref_club` before reading it.
2. **Re-check at payout time** that each handle is still an existing chain account, and never pay the
   player's own account (or one that shares its signing key or a seat) — the indexer refuses those at
   sign-up, but the chain must not rely on it.
3. **Split with integers** so the parts add up exactly, the club owner taking `floor(total × share)` and
   the sharer the remainder:

```rust
/// Club owner's share of a referral, in millionths. HONE_REFERRAL_CLUB_SHARE (a fraction of 1) tunes it;
/// unset = 0.5. Outside 0..1 clamps; unreadable falls back to 0.5. Read per payout, never cached at boot.
fn referral_club_share_ppm() -> u64 {
    std::env::var("HONE_REFERRAL_CLUB_SHARE").ok()
        .and_then(|v| v.trim().parse::<f64>().ok())
        .filter(|v| v.is_finite())
        .map(|v| (v.clamp(0.0, 1.0) * 1_000_000.0).round() as u64)
        .unwrap_or(500_000)
}

/// (payee, units). Club owner gets floor(total * share); the sharer gets the rest. One handle on both
/// sides is paid once, in full. Neither -> the community pool, exactly as today.
fn referral_split(total: u64, sharer: Option<&str>, club: Option<&str>) -> Vec<(&str, u64)> {
    let live = |h: Option<&str>| h.filter(|h| !h.is_empty() && *h != "none");
    match (live(sharer), live(club)) {
        (Some(s), Some(c)) if s != c => {
            let c_units = (u128::from(total) * u128::from(referral_club_share_ppm()) / 1_000_000) as u64;
            vec![(c, c_units), (s, total - c_units)]
        }
        (Some(s), _) => vec![(s, total)],
        (None, Some(c)) => vec![(c, total)],
        (None, None) => vec![(COMMUNITY_POOL_ACCOUNT, total)],
    }
}
```

4. **Tests to add beside it** (the same six as `test_referral.py`):
   - `(100, sharer, club)` → club 50, sharer 50
   - `(101, sharer, club)` → club 50, sharer 51 (remainder to the sharer)
   - `(100, sharer, none)` → sharer 100; `(100, none, club)` → club 100
   - `(100, none, none)` → the community pool 100
   - the same handle on both sides → that handle 100
   - `HONE_REFERRAL_CLUB_SHARE=0.7` → `(101, sharer, club)` is club 70, sharer 31; `2`, `-1`, `NaN` clamp or
     fall back to 0.5
5. **Do not change any amount outside this rule**: a player who has tied a chain account, or an invite with
   neither field, pays exactly what it paid before.

## Google sign-in (`hone-google-signin-1125`, a separate hand-in on the same base)

That branch builds its own account row in `google()`, so when both land it needs the club owner added. After
`ch = _chain(b.get("chain"), email, pub)` in `google()`, replace the two old lines inside `if new:`

```python
        ref = str(b.get("ref") or "none").strip().lower()
        if not ref_ok(ref):
            raise Refused("That invite code wasn't found. Check it, or leave it empty.")
```

with

```python
        ref, ref_club = _referrers(b, ch[0] if ch else None, pub)
```

and carry `ref_club` in the insert:

```python
-                _db.execute("INSERT INTO users(handle,email,pw,name,ref,verified,consent_text,consent_ms,created,kind,"
-                            "business,chain_proof,google_sub) VALUES(?,?,NULL,?,?,?,?,?,?,?,?,?,?)",
-                            (handle, email, name, ref, int(authoritative), str(b.get("consent_text", ""))[:300],
+                _db.execute("INSERT INTO users(handle,email,pw,name,ref,ref_club,verified,consent_text,consent_ms,"
+                            "created,kind,business,chain_proof,google_sub) VALUES(?,?,NULL,?,?,?,?,?,?,?,?,?,?,?)",
+                            (handle, email, name, ref, ref_club, int(authoritative), str(b.get("consent_text", ""))[:300],
```

Google sign-in signs up an account that may carry an invite, so it must refuse the same self/shared-key and
shared-seat codes as the password routes; `_referrers` does exactly that.
