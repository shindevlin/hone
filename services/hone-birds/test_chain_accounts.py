"""Chain-linked email accounts, password reset and account deletion (temp server, throwaway keys)."""
import hashlib, json, os, re, sqlite3, subprocess, sys, tempfile, time

from nacl.signing import SigningKey

from test_accounts import ADMIN, BASE, HERE, PORT, call, canon, seat_proof
import urllib.request

sha = lambda s: hashlib.sha256(s.encode()).hexdigest()


def chain_proof(sk, handle, email, ts=None):
    ps = canon({"kind": "chain_link", "handle": handle, "email_sha": sha(email), "ts": ts or int(time.time())})
    return {"payload": ps, "pub": sk.verify_key.encode().hex(), "sig": sk.sign(ps.encode()).signature.hex()}


def main():
    data = tempfile.mkdtemp(prefix="hb-chain-")
    josh, ann = SigningKey.generate(), SigningKey.generate()
    json.dump({"josh": josh.verify_key.encode().hex(), "ann": ann.verify_key.encode().hex()}, open(os.path.join(data, "posting_keys.json"), "w"))
    env = dict(os.environ, HONE_BIRDS_DATA=data, HONE_BIRDS_PORT=str(PORT), HONE_DEVICES_ADMIN_TOKEN=ADMIN, HONE_BIRDS_ADMIN_TOKEN=ADMIN,
               HONE_NODE_URL="http://127.0.0.1:1", HONE_SEALS="0")
    env.pop("HONE_MAIL_WEBHOOK", None); env.pop("AGENTMAIL_HONEHELP", None)
    srv = subprocess.Popen([sys.executable, os.path.join(HERE, "hone_birds.py")], env=env, stderr=subprocess.PIPE)
    try:
        for _ in range(50):
            try: urllib.request.urlopen(BASE + "/api/birds/health", timeout=1); break
            except Exception: time.sleep(0.2)
        db = sqlite3.connect(os.path.join(data, [f for f in os.listdir(data) if f.endswith(".db")][0]))
        A = {"X-Hone-Admin": ADMIN}
        pw, seat = "correct horse battery", SigningKey.generate()
        base = {"name": "Josh", "password": pw, "ref": "none", "consent": True, "consent_text": "pool"}

        # a) posting-key proof: the email account is `josh`
        em = "josh@example.org"
        b = dict(base, email=em, seat=seat_proof(seat, em))
        c, r = call("POST", "/api/accounts/signup", dict(b, chain={"handle": "josh", "proof": chain_proof(ann, "josh", em)})); assert c == 400, r   # wrong key
        c, r = call("POST", "/api/accounts/signup", dict(b, chain={"handle": "josh", "proof": chain_proof(josh, "josh", "x@y.org")})); assert c == 400, r  # other email
        c, r = call("POST", "/api/accounts/signup", dict(b, chain={"handle": "nobody", "proof": chain_proof(josh, "nobody", em)})); assert c == 400, r
        c, r = call("POST", "/api/accounts/signup", dict(b, chain={"handle": "josh", "proof": chain_proof(josh, "josh", em)})); assert c == 200, r
        assert r["user"]["handle"] == "josh" and r["user"]["chain_proof"] == "posting", r
        c, r = call("POST", "/api/accounts/signup", dict(base, email="dup@example.org", seat=seat_proof(seat, "dup@example.org"),
                    chain={"handle": "josh", "proof": chain_proof(josh, "josh", "dup@example.org")})); assert "already" in r["error"], r

        # b) partner attestation, single use; then merge an existing u-... account
        em2, seat2 = "ann@example.org", SigningKey.generate()
        c, r = call("POST", "/api/accounts/signup", dict(base, email=em2, seat=seat_proof(seat2, em2))); assert c == 200
        old = r["user"]["handle"]; assert re.fullmatch(r"u-[0-9a-f]{10}", old)
        c, p = call("POST", "/api/birds/admin/api/partners", {"partner": "bl", "name": "Birderlands", "plan": "test"}, A); assert c == 200, p
        c, k = call("POST", "/api/birds/admin/api/keys", {"partner": "bl", "label": "t"}, A); assert c == 200, k
        key = k.get("key") or k.get("api_key"); H = {"Authorization": "Bearer " + key}
        spub = seat2.verify_key.encode().hex()
        att = {"handle": "ann", "email_sha": sha(em2), "seat_pub": spub, "evidence": "same-device"}
        c, r = call("POST", "/api/v1/accounts/attest", dict(att, evidence="guess"), H); assert c == 400, r
        c, r = call("POST", "/api/v1/accounts/attest", att); assert c == 401, r
        c, r = call("POST", "/api/v1/accounts/attest", att, H); assert c == 200, r
        tok = r["attest"]
        c, r = call("POST", "/api/accounts/login", {"email": em2, "password": pw, "seat": seat_proof(seat2, em2), "chain": {"handle": "ann", "attest": tok}}); assert c == 200, r
        assert r["user"]["handle"] == "ann" and r["user"]["chain_proof"] == "partner", r
        assert db.execute("SELECT COUNT(*) FROM users WHERE handle=?", (old,)).fetchone()[0] == 0
        c, r = call("POST", "/api/accounts/login", {"email": em2, "password": pw, "seat": seat_proof(seat2, em2), "chain": {"handle": "ann", "attest": tok}}); assert c == 400, r  # replay
        c, r = call("POST", "/api/accounts/login", {"email": em, "password": pw, "seat": seat_proof(seat, em), "chain": {"handle": "ann", "proof": chain_proof(ann, "ann", em)}}); assert "different" in r["error"], r
        # josh is owner of the partner; console sign-in works for a chain handle
        c, r = call("POST", "/api/birds/admin/api/members", {"partner": "bl", "email": em}, A); assert c == 200, r
        c, r = call("POST", "/api/v1/console/login", {"email": em, "password": pw}); assert c == 200, r
        C = {"Authorization": "Bearer " + r["token"]}
        c, r = call("GET", "/api/v1/console/me", None, C); assert [x["partner"] for x in r["partners"]] == ["bl"], r

        # password reset: always ok, 6-digit code, one use, rate limited, old sessions die
        c, r = call("POST", "/api/accounts/reset/request", {"email": "ghost@example.org"}); assert c == 200 and r["ok"], r
        c, r = call("POST", "/api/accounts/reset/request", {"email": em}); assert c == 200
        c, ob = call("GET", "/api/accounts/admin/outbox", None, A)
        code = re.search(r"code is (\d{6})", [m for m in ob if m["to"] == em and "reset" in m["subject"]][0]["text"]).group(1)
        c, r = call("POST", "/api/accounts/reset/confirm", {"email": em, "code": "000000" if code != "000000" else "111111", "password": "a brand new pass"}); assert c == 400, r
        c, r = call("POST", "/api/accounts/reset/confirm", {"email": em, "code": code, "password": "short"}); assert c == 400, r
        c, r = call("POST", "/api/accounts/reset/confirm", {"email": em, "code": code, "password": "a brand new pass"}); assert c == 200, r
        c, r = call("POST", "/api/accounts/reset/confirm", {"email": em, "code": code, "password": "another new pass"}); assert c == 400, r
        c, r = call("POST", "/api/v1/console/login", {"email": em, "password": pw}); assert c == 400, r
        c, r = call("GET", "/api/v1/console/me", None, C); assert c == 401, r   # session killed by the reset
        c, r = call("POST", "/api/v1/console/login", {"email": em, "password": "a brand new pass"}); assert c == 200, r
        C = {"Authorization": "Bearer " + r["token"]}

        # delete: wrong password refused, right password removes the account; admin delete by email
        c, r = call("POST", "/api/v1/console/delete", {"password": "nope nope nope"}, C); assert c == 400, r
        c, r = call("POST", "/api/v1/console/delete", {"password": "a brand new pass"}, C); assert c == 200, r
        assert db.execute("SELECT COUNT(*) FROM users WHERE email=?", (em,)).fetchone()[0] == 0
        assert db.execute("SELECT COUNT(*) FROM api_members WHERE handle='josh'").fetchone()[0] == 0
        c, r = call("POST", "/api/accounts/admin/delete", {"email": em2}); assert c == 401 or c == 403, r
        c, r = call("POST", "/api/accounts/admin/delete", {"email": em2}, A); assert c == 200 and r["deleted"], r
        c, r = call("POST", "/api/accounts/admin/delete", {"email": em2}, A); assert c == 200 and not r["deleted"], r
        print("chain accounts ok")
    finally:
        srv.terminate()


if __name__ == "__main__":
    main()
