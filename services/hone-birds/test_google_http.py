"""Exercise Google authentication through the real HTTP handler, offline."""
import datetime
import http.client
import json
import secrets
import threading
import time

import jwt
import pytest
from cryptography import x509
from cryptography.hazmat.primitives import hashes, serialization
from cryptography.hazmat.primitives.asymmetric import rsa
from cryptography.x509.oid import NameOID
from nacl.signing import SigningKey

from test_accounts import seat_proof


def signing_key():
    key = rsa.generate_private_key(public_exponent=65537, key_size=2048)
    name = x509.Name([x509.NameAttribute(NameOID.COMMON_NAME, "test")])
    now = datetime.datetime.now(datetime.timezone.utc)
    cert = (x509.CertificateBuilder().subject_name(name).issuer_name(name)
            .public_key(key.public_key()).serial_number(x509.random_serial_number())
            .not_valid_before(now - datetime.timedelta(days=1))
            .not_valid_after(now + datetime.timedelta(days=1)).sign(key, hashes.SHA256()))
    return key, cert.public_bytes(serialization.Encoding.PEM).decode()


def token(key, kid, **claims):
    payload = dict(iss="https://accounts.google.com", aud="web-client", sub="subject-a",
                   email="person@example.org", email_verified=True, exp=int(time.time()) + 300,
                   iat=int(time.time()), jti=secrets.token_hex(8))
    payload.update(claims)
    return jwt.encode(payload, key, algorithm="RS256", headers={"kid": kid})


@pytest.fixture
def service(tmp_path, monkeypatch):
    monkeypatch.setenv("HONE_BIRDS_DATA", str(tmp_path))
    monkeypatch.setenv("HONE_GOOGLE_CLIENT_IDS", "web-client")
    import hone_birds as birds
    from http.server import ThreadingHTTPServer
    a = birds.accounts
    a._login_rate.clear()
    a._google_used.clear()
    birds.rate.clear()
    monkeypatch.setattr(a, "_google_certs", None)
    monkeypatch.setattr(a, "_google_certs_until", 0)
    server = ThreadingHTTPServer(("127.0.0.1", 0), birds.H)
    thread = threading.Thread(target=server.serve_forever, daemon=True)
    thread.start()

    def post(path, body, ip="192.0.2.1"):
        conn = http.client.HTTPConnection("127.0.0.1", server.server_port, timeout=5)
        try:
            conn.request("POST", path, json.dumps(body), {"Content-Type": "application/json", "X-Forwarded-For": ip})
            response = conn.getresponse()
            return response.status, json.loads(response.read())
        finally:
            conn.close()
    yield a, birds, post
    server.shutdown()
    thread.join()
    server.server_close()


def test_http_certificate_expiry_rotation_and_outage(service, monkeypatch):
    a, _, post = service
    key1, cert1 = signing_key()
    key2, cert2 = signing_key()
    responses = [({"old": cert1}, "max-age=120", "20"), ({"new": cert2}, "max-age=60", "0")]
    calls = []

    class Response:
        def __init__(self, item):
            certs, cache, age = item
            self.data = json.dumps(certs).encode()
            self.headers = {"Cache-Control": cache, "Age": age}
        def read(self, size): return self.data[:size]
        def __enter__(self): return self
        def __exit__(self, *args): pass

    def fetch(url, timeout):
        if url != "https://www.googleapis.com/oauth2/v1/certs":
            raise OSError("external service disabled in test")
        calls.append(url)
        if not responses:
            raise OSError("unavailable")
        return Response(responses.pop(0))
    monkeypatch.setattr(a.urllib.request, "urlopen", fetch)
    seat = seat_proof(SigningKey.generate(), "person@example.org")

    def body(key, kid, **claims):
        return {"id_token": token(key, kid, **claims), "seat": seat, "consent": True}

    start = time.time()
    status, result = post("/api/accounts/google", body(key1, "old"))
    assert status == 200 and result["new"] is True
    assert 98 <= a._google_certs_until - start <= 102
    assert post("/api/accounts/google", body(key1, "old"))[1]["new"] is False
    assert len(calls) == 1                                   # cached until Google's max-age, not per request
    rotated = lambda: body(key2, "new")
    assert post("/api/accounts/google", rotated())[0] == 400  # unknown kid cannot force a fetch
    assert len(calls) == 1
    a._google_certs_until = time.time() - 1
    assert post("/api/accounts/google", rotated())[0] == 200  # refreshed after expiry, new kid trusted
    assert len(calls) == 2
    assert post("/api/accounts/google", body(key1, "old"))[0] == 400   # the replaced certificate is gone
    assert post("/api/accounts/google", body(key2, "new", exp=int(time.time()) - 1))[0] == 400
    a._google_certs_until = time.time() - 1
    assert post("/api/accounts/google", rotated())[0] == 400
    assert len(calls) == 3                                   # expired keys are never used during an outage



def test_http_email_and_ip_limits(service, monkeypatch):
    a, birds, post = service
    key, cert = signing_key()
    monkeypatch.setattr(a, "_google_certs", {"key": cert})
    monkeypatch.setattr(a, "_google_certs_until", time.time() + 300)
    email = "person@example.org"
    seat = seat_proof(SigningKey.generate(), email)

    def good(): return {"id_token": token(key, "key"), "seat": seat, "consent": True}
    def bad(): return {"id_token": token(key, "key"), "seat": None, "consent": True}

    for _ in range(10):                                   # the per-email limit counts attempts, as login does
        assert post("/api/accounts/google", bad())[0] == 400
    status, result = post("/api/accounts/google", good(), ip="192.0.2.2")
    assert status == 400 and "Too many tries" in result["error"]
    assert "Too many tries" in post("/api/accounts/login", {"email": email, "password": "bad"}, ip="192.0.2.3")[1]["error"]
    a._login_rate[email][0] -= 3601                       # an hour later it is clear again
    assert post("/api/accounts/google", good())[0] == 200
    assert email not in a._login_rate
    birds.rate.clear()
    for _ in range(120):                                  # the per-IP limit applies to every request
        assert post("/api/accounts/google", {"id_token": "invalid"}, ip="192.0.2.4")[0] == 400
    assert post("/api/accounts/google", good(), ip="192.0.2.4")[0] == 429
    assert post("/api/accounts/google", good(), ip="192.0.2.5")[0] == 200


def test_http_forwarded_for_prefix_cannot_pick_the_limit_key(service, monkeypatch):
    a, birds, post = service
    key, cert = signing_key()
    monkeypatch.setattr(a, "_google_certs", {"key": cert})
    monkeypatch.setattr(a, "_google_certs_until", time.time() + 300)
    for i in range(120):
        assert post("/api/accounts/google", {"id_token": "invalid"}, ip=f"10.0.0.{i % 250}, 192.0.2.7")[0] == 400
    # Caddy appends the address it saw, so the last hop is the key; a client-written prefix changes nothing.
    assert post("/api/accounts/google", {"id_token": "invalid"}, ip="10.0.0.99, 192.0.2.7")[0] == 429
    assert post("/api/accounts/google", {"id_token": "invalid"}, ip="10.0.0.99, 192.0.2.8")[0] == 400


def test_http_token_claims_are_enforced(service, monkeypatch):
    a, _, post = service
    key, cert = signing_key()
    monkeypatch.setattr(a, "_google_certs", {"key": cert})
    monkeypatch.setattr(a, "_google_certs_until", time.time() + 300)
    seat = seat_proof(SigningKey.generate(), "claims@example.org")
    before = a._db.execute("select count(*) from users").fetchone()[0]
    bad = [token(key, "key", exp=int(time.time()) - 60),            # expired
           token(key, "key", exp=None),                              # exp missing
           token(key, "key", iss="https://evil.example"),            # not Google
           token(key, "key", aud="another-app"),                     # not one of Hone's client IDs
           token(key, "key", aud=["web-client", "another-app"], azp="another-app"),
           token(key, "key", email_verified=False),
           token(key, "key", email="claims@example.org", email_verified=False),
           token(key, "key", email="not-an-email"),
           token(key, "key", sub=""),
           jwt.encode({"iss": "https://accounts.google.com", "aud": "web-client", "sub": "s",
                       "email": "person@example.org", "email_verified": True, "exp": int(time.time()) + 300},
                      "secret", algorithm="HS256", headers={"kid": "key"})]
    for t in bad:
        status, result = post("/api/accounts/google", {"id_token": t, "seat": seat, "consent": True})
        assert status == 400 and "Google" in result["error"], result
    assert a._db.execute("select count(*) from users").fetchone()[0] == before


def test_http_route_is_off_without_client_ids(service, monkeypatch):
    a, _, post = service
    monkeypatch.delenv("HONE_GOOGLE_CLIENT_IDS", raising=False)
    monkeypatch.setattr(a, "_google_certs", None)
    monkeypatch.setattr(a, "_google_certs_until", 0)
    status, result = post("/api/accounts/google", {"id_token": "anything"})
    assert status == 400 and "unavailable" in result["error"]


def test_http_replayed_token_is_refused(service, monkeypatch):
    a, _, post = service
    key, cert = signing_key()
    monkeypatch.setattr(a, "_google_certs", {"key": cert})
    monkeypatch.setattr(a, "_google_certs_until", time.time() + 300)
    before = a._db.execute("select count(*) from users").fetchone()[0]
    body = {"id_token": token(key, "key", sub="replay-subject", email="replay@example.org"),
            "seat": seat_proof(SigningKey.generate(), "replay@example.org"), "consent": True}
    status, result = post("/api/accounts/google", body)
    assert status == 200 and result["new"] is True
    status, result = post("/api/accounts/google", body)
    assert status == 400 and "already used" in result["error"]
    assert a._db.execute("select count(*) from users").fetchone()[0] == before + 1
