"""Offline Google-token and account tests using a throwaway signing certificate."""
import datetime, re, secrets, sqlite3, threading, time
import jwt
import pytest
from cryptography import x509
from cryptography.hazmat.primitives import hashes, serialization
from cryptography.hazmat.primitives.asymmetric import rsa
from cryptography.x509.oid import NameOID
from nacl.signing import SigningKey
import hone_accounts as a
from test_accounts import seat_proof


@pytest.fixture
def context(monkeypatch):
    db = sqlite3.connect(":memory:", check_same_thread=False)
    a.init(db, threading.RLock(), lambda *args: None)
    a._login_rate.clear()
    a._google_used.clear()
    monkeypatch.setenv("HONE_GOOGLE_CLIENT_IDS", "web-client,other-client")
    key = rsa.generate_private_key(public_exponent=65537, key_size=2048)
    name = x509.Name([x509.NameAttribute(NameOID.COMMON_NAME, "test")])
    now = datetime.datetime.now(datetime.timezone.utc)
    cert = (x509.CertificateBuilder().subject_name(name).issuer_name(name).public_key(key.public_key())
            .serial_number(x509.random_serial_number()).not_valid_before(now - datetime.timedelta(days=1))
            .not_valid_after(now + datetime.timedelta(days=1)).sign(key, hashes.SHA256()))
    monkeypatch.setattr(a, "_google_certs", {"key": cert.public_bytes(serialization.Encoding.PEM).decode()})
    monkeypatch.setattr(a, "_google_certs_until", time.time()+300)

    def token(**kw):
        c = dict(iss="https://accounts.google.com", aud="web-client", sub="subject-a", email="a@example.org",
                 email_verified=True, exp=int(time.time())+300, iat=int(time.time()), jti=secrets.token_hex(8))
        c.update(kw)
        return jwt.encode(c, key, algorithm="RS256", headers={"kid": "key"})
    return db, token


def _code():
    return re.search(r"\b(\d{6})\b", a.outbox()[0]["text"]).group(1)


def test_new_account_with_non_google_email_needs_hone_code(context):
    db, token = context
    seat = SigningKey.generate()
    proof = seat_proof(seat, "a@example.org")
    one = a.google(dict(id_token=token(), seat=proof, consent=True, ref="none"))
    assert one["new"] is True and one["user"]["verified"] is False   # example.org is not Google's to vouch for
    assert db.execute("select pw from users").fetchone()[0] is None
    assert a.outbox()[0]["to"] == "a@example.org"                     # the usual Hone code goes out
    # The same Google subject may come back before verifying; it is the same account, never a duplicate.
    two = a.google(dict(id_token=token(), seat=proof))
    assert two["new"] is False and two["user"]["handle"] == one["user"]["handle"]
    assert two["user"]["verified"] is False
    a.verify(one["user"]["handle"], {"code": _code()})
    three = a.google(dict(id_token=token(), seat=proof))
    assert three["user"]["verified"] is True and three["new"] is False


def test_gmail_account_is_verified_and_links_a_password_account(context):
    db, token = context
    seat = SigningKey.generate()
    b = dict(name="A", email="a@gmail.com", password="a long password", consent=True, ref="none",
             seat=seat_proof(seat, "a@gmail.com"))
    original = a.signup(b)
    assert original["user"]["verified"] is False
    out = a.google(dict(id_token=token(email="a@gmail.com"), seat=b["seat"]))
    assert out["new"] is False and out["user"]["handle"] == original["user"]["handle"]
    assert out["user"]["verified"] is True                            # Google hosts gmail.com, so it can vouch
    assert db.execute("select pw from users").fetchone()[0]           # the password is kept
    assert a.login(b)["user"]["handle"] == original["user"]["handle"]


def test_google_signup_referral_club_is_validated_and_stored(context, monkeypatch):
    db, token = context
    monkeypatch.setattr(a, "ref_ok", lambda ref: ref in ("sharer", "club"))
    seat = SigningKey.generate()
    proof = seat_proof(seat, "a@gmail.com")
    body = dict(id_token=token(email="a@gmail.com"), seat=proof, consent=True, ref="sharer", ref_club="club")
    result = a.google(body)
    assert (result["user"]["ref"], result["user"]["ref_club"]) == ("sharer", "club")
    assert db.execute("SELECT ref, ref_club FROM users").fetchone() == ("sharer", "club")


def test_google_signup_rejects_invalid_club_and_shared_seat(context, monkeypatch):
    db, token = context
    monkeypatch.setattr(a, "ref_ok", lambda ref: ref == "club")
    seat = SigningKey.generate()
    proof = seat_proof(seat, "a@gmail.com")
    with pytest.raises(a.Refused):
        a.google(dict(id_token=token(email="a@gmail.com"), seat=proof, consent=True, ref_club="missing"))
    pub, _ = a._seat(proof, "a@gmail.com")
    db.execute("INSERT INTO user_seats(handle, seat_pub, label, linked) VALUES(?,?,?,?)", ("club", pub, "", 0))
    with pytest.raises(a.Refused):
        a.google(dict(id_token=token(email="a@gmail.com"), seat=proof, consent=True, ref_club="club"))
    assert db.execute("SELECT count(*) FROM users").fetchone()[0] == 0


def test_non_authoritative_email_is_not_linked_until_verified(context):
    db, token = context
    seat = SigningKey.generate()
    b = dict(name="A", email="a@example.org", password="a long password", consent=True, ref="none",
             seat=seat_proof(seat, "a@example.org"))
    original = a.signup(b)
    with pytest.raises(a.Refused) as e:
        a.google(dict(id_token=token(), seat=b["seat"]))
    assert "already has a Hone account" in str(e.value)
    a.verify(original["user"]["handle"], {"code": _code()})           # they proved the address through Hone
    out = a.google(dict(id_token=token(), seat=b["seat"]))
    assert out["new"] is False and out["user"]["handle"] == original["user"]["handle"]
    assert out["user"]["verified"] is True



def test_second_google_subject_cannot_claim_a_linked_email(context):
    db, token = context
    seat = SigningKey.generate()
    proof = seat_proof(seat, "a@gmail.com")
    one = a.google(dict(id_token=token(email="a@gmail.com"), seat=proof, consent=True))
    assert one["new"] is True
    with pytest.raises(a.Refused): a.google(dict(id_token=token(email="a@gmail.com", sub="subject-b"), seat=proof))
    with pytest.raises(a.Refused): a.google(dict(id_token=token(email="b@gmail.com", sub="subject-b"), seat=proof))
    assert db.execute("select count(*) from users").fetchone()[0] == 1


def test_replayed_token_is_refused(context):
    db, token = context
    seat = SigningKey.generate()
    body = dict(id_token=token(email="a@gmail.com"), seat=seat_proof(seat, "a@gmail.com"), consent=True)
    assert a.google(body)["new"] is True
    with pytest.raises(a.Refused) as e: a.google(body)
    assert "already used" in str(e.value)


def test_reject_invalid_tokens_and_seats(context):
    db, token = context
    seat = SigningKey.generate()
    b = dict(id_token=token(), seat=seat_proof(seat, "a@example.org"), consent=True)
    other = rsa.generate_private_key(public_exponent=65537, key_size=2048)
    base = dict(iss="accounts.google.com", aud="web-client", sub="x", email="a@example.org", email_verified=True,
                exp=int(time.time())+300)
    invalid = [token(aud="wrong"), token(exp=int(time.time())-1), token(email_verified=False),
               token(iss="https://evil.example"), token(aud=["web-client", "someone-else"], azp="someone-else"),
               jwt.encode(base, other, algorithm="RS256", headers={"kid": "key"}),     # signed by another key
               jwt.encode(base, other, algorithm="RS256", headers={"kid": "absent"}),  # unknown kid
               jwt.encode(base, "not-a-real-secret", algorithm="HS256", headers={"kid": "key"}),
               "x" * 20000]
    for t in invalid:
        with pytest.raises(a.Refused): a.google(dict(b, id_token=t))
    with pytest.raises(a.Refused): a.google(dict(b, seat=None))
    with pytest.raises(a.Refused): a.google(dict(b, seat=seat_proof(seat, "other@example.org")))
    with pytest.raises(a.Refused): a.google(dict(b, consent=False))
    assert db.execute("select count(*) from users").fetchone()[0] == 0


def test_google_only_account_can_set_a_password_with_reset(context):
    db, token = context
    seat = SigningKey.generate()
    seat_p = seat_proof(seat, "a@gmail.com")
    a.google(dict(id_token=token(email="a@gmail.com"), seat=seat_p, consent=True))
    with pytest.raises(a.Refused): a.login(dict(email="a@gmail.com", password="anything at all", seat=seat_p))
    assert a.reset_start({"email": "a@gmail.com"})["ok"]
    a.reset_finish({"email": "a@gmail.com", "code": _code(), "password": "a long new password"})
    assert a.login({"email": "a@gmail.com", "password": "a long new password", "seat": seat_p})


def test_google_only_account_delete_asks_for_a_fresh_token(context):
    db, token = context
    seat = SigningKey.generate()
    result = a.google(dict(id_token=token(email="a@gmail.com"), seat=seat_proof(seat, "a@gmail.com"), consent=True))
    handle = result["user"]["handle"]
    with pytest.raises(a.Refused): a.delete_me(handle, {"id_token": token(email="a@gmail.com", iat=int(time.time())-600)})
    with pytest.raises(a.Refused): a.delete_me(handle, {"id_token": token(email="a@gmail.com", sub="subject-b")})
    with pytest.raises(a.Refused): a.delete_me(handle, {})
    assert a.delete_me(handle, {"id_token": token(email="a@gmail.com")})["deleted"]
    assert db.execute("select count(*) from users").fetchone()[0] == 0
