"""Referral split (order hone-referral-split-1125): the sharer (`ref`) and club owner (`ref_club`) on sign-up,
the refusals around them, and the 50/50 split the payee rule applies.

Run: /home/ubuntclaw/ferry/tmp/hone-venv/bin/python test_referral.py
"""
import os, sqlite3, threading

for k in ("AGENTMAIL_HONEHELP", "HONE_MAIL_WEBHOOK", "HONE_REFERRAL_CLUB_SHARE"):
    os.environ.pop(k, None)

import hone_accounts as A
import hone_referral as R

ok = 0
KEYS = {"sharer": "aa" * 32, "owner": "bb" * 32, "alias": "aa" * 32}   # alias shares the sharer's signing key


def check(name, cond):
    global ok
    assert cond, name
    ok += 1
    print("ok", name)


def refused(name, **b):
    try:
        new_user(**b)
    except A.Refused:
        check(name, True)
        return
    check(name, False)


def new_user(ref=None, ref_club=None, ch=None, seat_pub=None, email=None):
    global ok
    email = email or f"r{ok}@example.org"
    b = {"name": "Joe", "password": "correct horse battery", "consent": True, "consent_text": "pool"}
    if ref is not None:
        b["ref"] = ref
    if ref_club is not None:
        b["ref_club"] = ref_club
    return A._new_user(b, email, ch, seat_pub), email


A._db, A._lock = sqlite3.connect(":memory:", check_same_thread=False), threading.RLock()
A._bind = lambda *a: None
A.init(A._db, A._lock, A._bind, lambda h: KEYS.get(h))
A.ref_ok = lambda r: r in ("none", "sharer", "owner", "u-old")
A._db.execute("INSERT INTO user_seats VALUES('sharer','PUB','their phone',1)")
A._db.commit()

# ── sign-up keeps both handles ───────────────────────────────────────────────────────────
h, _ = new_user(ref="Sharer", ref_club="OWNER")
u = A._user(h)
check("both referrers stored, lowercased", u["ref"] == "sharer" and u["ref_club"] == "owner")
check("GET /me carries both handles", A._public(u)["ref"] == "sharer" and A._public(u)["ref_club"] == "owner")
h, _ = new_user()
check("no invite: both 'none'", (A._user(h)["ref"], A._user(h)["ref_club"]) == ("none", "none"))
h, _ = new_user(ref_club="owner")
check("club owner alone", (A._user(h)["ref"], A._user(h)["ref_club"]) == ("none", "owner"))
h, _ = new_user(ref="sharer")
check("sharer alone", (A._user(h)["ref"], A._user(h)["ref_club"]) == ("sharer", "none"))
h, _ = new_user(ref="sharer", ref_club="owner", ch=("newbie", "posting"))
check("one identity: chain sign-up keeps both", (A._user(h)["ref"], A._user(h)["ref_club"]) == ("sharer", "owner"))
check("GET /me shows both handles", (A.me(h, lambda _h, _d: None)["ref"], A.me(h, lambda _h, _d: None)["ref_club"])
      == ("sharer", "owner"))
h = A.web_signup({"name": "Web", "email": "web@example.org", "password": "correct horse battery", "consent": True,
                  "consent_text": "pool", "ref": "sharer", "ref_club": "owner"})
check("website sign-up accepts both", (A._user(h)["ref"], A._user(h)["ref_club"]) == ("sharer", "owner"))

# ── refusals: existing chain account, never yourself or a shared key/seat ───────────────
refused("unknown sharer refused", ref="ghost")
refused("unknown club owner refused", ref_club="ghost")
refused("malformed code refused", ref_club="Not A Code")
refused("own chain account as sharer refused", ref="owner", ch=("owner", "posting"))
refused("own chain account as club owner refused", ref_club="owner", ch=("owner", "posting"))
refused("shared signing key refused", ref="alias", ch=("sharer", "posting"))
refused("shared phone seat refused", ref_club="sharer", seat_pub="PUB")

# ── a referrer who ties a chain account stays payable ───────────────────────────────────
h, _ = new_user(ref="u-old")
A._merge("u-old", "sharer", "posting")
check("merge moves invites to the chain handle", A._user(h)["ref"] == "sharer")

# ── the split: 50/50, remainder to the sharer, four cases ──────────────────────────────
check("both: 100 -> 50/50", R.split(100, "s", "c") == {"c": 50, "s": 50})
check("both: 101 -> remainder to the sharer", R.split(101, "s", "c") == {"c": 50, "s": 51})
check("both: 1 -> 0/1", R.split(1, "s", "c") == {"c": 0, "s": 1})
check("either: 1,000,001 -> club floor, sharer rest", R.split(1_000_001, "s", "c") == {"c": 500_000, "s": 500_001})
check("sharer only: 100%", R.split(100, "s", "none") == {"s": 100})
check("club only: 100%", R.split(100, "none", "c") == {"c": 100})
check("neither: community pool", R.split(100, "none", "none") == {R.POOL: 100})
check("same handle paid once", R.split(100, "s", "s") == {"s": 100})
check("nothing to split", R.split(0, "s", "c") == {})

# ── the parameter is Hone's, tunable without a code change ────────────────────────────
check("default club share is 0.5", R.club_share_ppm() == 500_000)
os.environ["HONE_REFERRAL_CLUB_SHARE"] = "0.7"
check("0.7 tunes the split", R.split(101, "s", "c") == {"c": 70, "s": 31})
os.environ["HONE_REFERRAL_CLUB_SHARE"] = "2"
check("above 1 clamps to 1", R.split(101, "s", "c") == {"c": 101, "s": 0})
os.environ["HONE_REFERRAL_CLUB_SHARE"] = "-1"
check("below 0 clamps to 0", R.split(101, "s", "c") == {"c": 0, "s": 101})
for bad in ("NaN", "", "half"):
    os.environ["HONE_REFERRAL_CLUB_SHARE"] = bad
    check(f"unreadable {bad!r} falls back to 0.5", R.club_share_ppm() == 500_000)
os.environ.pop("HONE_REFERRAL_CLUB_SHARE", None)

print(f"\n{ok} checks passed\nREFERRAL TESTS PASSED")
