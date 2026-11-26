"""Referral share: how an invite's reward is split between the club owner and the sharer.

Josh, 25 Nov 2026: the share that today goes to an email-only player's referrer (until the player ties a chain
account), per the payee rule, is split 50/50 between the club owner (`ref_club`) and the person who shared the
invite (`ref`). Birderlands proposed 70/30; Josh chose 50/50.

  both set       club owner REFERRAL_CLUB_SHARE (0.5), the sharer the rest; the rounding remainder goes to the sharer
  sharer only    the sharer gets 100%
  club only      the club owner gets 100%
  neither        the community pool, as today

The split is a Hone parameter so it can be tuned without a code change: `HONE_REFERRAL_CLUB_SHARE` (a fraction of
1; unset means 0.5). Values outside 0..1 are clamped; an unreadable value logs and falls back to 0.5.

Where it is paid: this indexer only records and validates the two handles (`hone_accounts.py`). The payee rule
that routes an email-only player's share to a referrer lives in chain code, which chain recovery owns, so this
module is the reference implementation and the tests for it; `docs/REFERRAL_CLUB_SPLIT.md` carries the exact
change for that code (and for `X:\\hone-bridge\\NOTES-for-ash.md`).
"""
import os

DEFAULT_CLUB_SHARE_PPM = 500_000     # REFERRAL_CLUB_SHARE = 0.5, in millionths
POOL = "pool"                        # the community pool, as before
NONE = "none"                        # an absent referrer on the account row


def club_share_ppm():
    """The club owner's share of the referral, in millionths (0..1_000_000). Read on every call, so an env change
    takes effect without a restart of any payout it drives."""
    raw = os.environ.get("HONE_REFERRAL_CLUB_SHARE", "").strip()
    if not raw:
        return DEFAULT_CLUB_SHARE_PPM
    try:
        v = float(raw)
    except ValueError:
        print("referral: HONE_REFERRAL_CLUB_SHARE unreadable; using 0.5", flush=True)
        return DEFAULT_CLUB_SHARE_PPM
    if v != v:                                   # NaN
        return DEFAULT_CLUB_SHARE_PPM
    return int(round(min(max(v, 0.0), 1.0) * 1_000_000))


def split(total, sharer=NONE, club=NONE, club_ppm=None):
    """Split `total` (integer units) between the two referrers. Returns {handle: units}; {POOL: total} when neither.

    Integer arithmetic only; the club owner gets floor(total * share) and the sharer the remainder, so the two
    always add up to `total` and a rounding unit never goes to the club owner. One handle on both sides is paid
    once, in full.
    """
    total = int(total)
    if total <= 0:
        return {}
    sharer = None if (not sharer or sharer == NONE) else str(sharer).lower()
    club = None if (not club or club == NONE) else str(club).lower()
    if sharer and club and sharer != club:
        ppm = club_share_ppm() if club_ppm is None else min(max(int(club_ppm), 0), 1_000_000)
        c = total * ppm // 1_000_000
        return {club: c, sharer: total - c}
    one = sharer or club
    return {one: total} if one else {POOL: total}
