# Google sign-in security review — 25 November 2026 (revision 2)

Scope: the Google account endpoint, token verification, account linking, deletion, rate
limits, and the Android credential flow in this worktree. This is a source review plus
offline integration tests against the real HTTP handler; it is not an independent audit and
not a production configuration review. Release still needs Josh's approval and the Google
Cloud setup in `docs/GOOGLE_SIGNIN_SETUP.md`.

## 1. Account takeover through a non-authoritative email — fixed in code

Google reports `email_verified` for any address it verified at some point; for addresses it
does not host, ownership may have moved on. The first draft linked an existing Hone account to
a Google subject purely on that claim, which is an account takeover path.

Now:

- `gmail.com` / `googlemail.com` addresses, and Workspace addresses whose domain matches the
  token's `hd` claim, are authoritative: Google keeps them current, so linking and the verified
  flag follow the token.
- Any other address: an **existing** account is linked only when it has already proved that
  address itself (Hone's signup code, a completed password reset, or a previous authoritative
  sign-in). Otherwise the request is refused with a message pointing at the password / reset,
  which proves the address and then allows the link. A new account in that case is created
  unverified and gets the usual 6-digit code (the response says `verified: false`).
- A second Google subject claiming an email already linked is refused, and a subject whose
  email changed is refused rather than silently re-pointed.
- Residual: an account whose email was proved years ago on a domain that later changed hands is
  only as strong as Hone's own email proof — the same exposure password reset already has. The
  fix above does not make Google vouch for what it does not host, which is the documented
  Google position: https://developers.google.com/identity/sign-in/android/backend-auth

Tests: `test_non_authoritative_email_is_not_linked_until_verified`,
`test_gmail_account_is_verified_and_links_a_password_account`,
`test_new_account_with_non_google_email_needs_hone_code`,
`test_second_google_subject_cannot_claim_a_linked_email`.

## 2. ID token replay and deletion freshness — fixed in code (one process)

- A verified token is accepted once. Spent tokens are remembered by SHA-256 (never by value)
  for an hour, the lifetime Google gives them; a replay is refused before any account work.
  Deletion uses its own purpose key, so a sign-in token cannot be spent as a delete proof.
- Deletion of a Google-only account still requires `iat` within the last 5 minutes, so it is a
  fresh interaction, and the subject must match the stored one.
- Residual: the spent-token cache is in memory and per process. `hone-birds` runs as a single
  systemd process (`services/hone-birds/README.md`), so a replay is refused everywhere. If the
  service is ever run multi-process or replica-behind-a-load-balancer, move the cache into the
  shared database first; replay protection then becomes per-process until that is done.

Tests: `test_replayed_token_is_refused`, `test_http_replayed_token_is_refused`,
`test_google_only_account_delete_asks_for_a_fresh_token`.

## 3. Rate limits and the forwarded address — fixed in code

- The handler used the first `X-Forwarded-For` value, which the client can write. Caddy appends
  the address it saw, so the **last** hop is the only one it wrote; `client_ip()` now uses that
  and only when the connection itself came from loopback (the service is 127.0.0.1:9460 behind
  Caddy). A client-supplied prefix no longer chooses the rate-limit key. `hone_web.py`'s setup
  link limit was changed the same way.
- Google sign-in shares login's per-email counter (10/hour, cleared only on success) and the
  indexer's per-IP limit (120/hour), and the attempt is counted before the seat check so a bad
  seat cannot probe for free.
- Residual: counters are in-memory and reset on restart, and they are not atomic across
  processes (same single-process note as above). An ingress other than Caddy that overwrites
  `X-Forwarded-For` with the peer address keeps the behaviour correct; one that appends a
  client-supplied list to a non-loopback peer would not — check the deployment before relying
  on it elsewhere.

Tests: `test_http_email_and_ip_limits`, `test_http_forwarded_for_prefix_cannot_pick_the_limit_key`.

## 4. Verification behaviour and what remains unverified — mostly closed

Token checks (all exercised over HTTP in `test_google_http.py`): RS256 only (no `none`, no
HS256 downgrade), Google's published certificates by `kid`, honouring `Cache-Control`
`max-age` minus `Age`, failing closed on expiry or outage, unknown `kid` refused without
letting a client force unlimited fetches, `iss` in Google's two forms, `aud` in
`HONE_GOOGLE_CLIENT_IDS` with the multi-audience `azp` rule, `exp` required and in the future,
`email_verified` true, a non-empty subject, and the seat envelope exactly as signup/login.
Errors never echo the token, email, or subject, and the route logs only the path.

Still open, and outside this worktree:

1. Josh (or Ash with his OK) must create the consent screen, the web client and the per-app
   Android clients, then set `HONE_GOOGLE_CLIENT_IDS` and build with
   `HONE_GOOGLE_WEB_CLIENT_ID`. Exact steps, package names and the steward request text are in
   `docs/GOOGLE_SIGNIN_SETUP.md`.
2. No real Google token has been exchanged, and no phone has run the credential flow end to end;
   both need the client IDs above. The Kotlin side is compiled, not device-tested.
3. `PyJWT[crypto]` must be installed in the service environment (`requirements-google.txt`)
   before the route will verify anything; without `HONE_GOOGLE_CLIENT_IDS` it stays off.
