# Google sign-in: what Josh (or Ash with his OK) must set up

Status: the server endpoint, account linking, tests and the app button are in the tree. What
is missing is the Google Cloud configuration below; until it exists, `POST
/api/accounts/google` answers 400 "Google sign-in is unavailable" and everything else
(email + password, reset, delete) works unchanged.

Nothing here is a secret except the keystores, and nothing in this file goes into the repo as
a value: client IDs are supplied through the steward, never committed.

## 1. Consent screen (once, for the Hone project)

Google Cloud console > APIs & Services > OAuth consent screen:

1. User type **External**. App name `Hone`, support email `hello@fungibility.group` (or the
   Hone help address), developer contact the same.
2. Authorised domains: `honemesh.net`.
3. Scopes: `openid`, `.../auth/userinfo.email`, `.../auth/userinfo.profile`. Nothing else —
   Hone needs no Gmail or Drive access.
4. While the app is in **Testing**, add each tester's Google account under Test users. The
   consent screen must be **Published** before release, or only testers can sign in.
5. Data deletion / privacy links: `https://honemesh.net/privacy` and
   `https://honemesh.net/terms` if the console asks for them.

## 2. OAuth clients

| Client | Type | What it is for | Identifier |
|---|---|---|---|
| Hone server | Web application | The audience the server checks (`aud`) and the ID Android asks for | client ID only; no secret is used |
| Hone app | Android | `network.hone.app` release certificate | package + SHA-1 |
| Hone app (debug/phone) | Android | `network.hone.app.debug` (debug and `phone` builds) | package + SHA-1 of the debug key |
| Birderlands | Android | `net.honemesh.birderlands` (+ `.debug`) | package + SHA-1 |
| Fieldwork Scout | Android | package name from the Fieldwork app; Ash to confirm | package + SHA-1 |

Create the **Web application** client with no redirect URIs (the app sends the ID token to
Hone, it never redirects). Create one **Android** client per row above:

- Package name exactly as in `applicationId` (`.debug` included for debug/phone builds).
- SHA-1 of the signing certificate. From the keystore that signs that build:

```sh
keytool -list -v -keystore <keystore> -alias <alias> | grep 'SHA1:'
# debug/phone key on a build machine:
keytool -list -v -keystore ~/.android/debug.keystore -alias androiddebugkey \
  -storepass android -keypass android | grep 'SHA1:'
```

The release keystore stays in the vault (see `docs/SECURE_CLOUD_BACKUP.md`); whoever builds
runs the command above there and reports only the SHA-1.

Google lets several Android clients share a package name with different certificates, so the
release, debug and phone certificates each need their own row.

## 3. Server environment (steward request, ferryvps)

The service is `hone-birds` on ferryvps (`/opt/hone-birds`, systemd, 127.0.0.1:9460, Caddy in
front — see `services/hone-birds/README.md`). Two changes:

1. Install the verifier: `pip install -r /opt/hone-birds/requirements-google.txt`
   (`PyJWT[crypto]>=2.10,<3`; carries the `cryptography` wheel).
2. Add to the unit environment (or `/etc/hone-birds.env`), through the steward, never in the
   repo:

```
HONE_GOOGLE_CLIENT_IDS=<web client id>[,<another web client id>...]
```

`HONE_GOOGLE_CLIENT_IDS` is a comma-separated audience allow-list. It holds the **web** client
ID; add more web client IDs only if another front end (the website console, a partner) will
send its own tokens. Android client IDs are not audiences and do not belong here.

Steward request text (file as `vps:` + `--kind chore` against the `ferryman` project):

> vps: hone-birds — Google sign-in. Install /opt/hone-birds/requirements-google.txt into the
> service environment and add HONE_GOOGLE_CLIENT_IDS=<web client id> to the hone-birds unit
> environment, then `systemctl restart hone-birds`. No other change; with the variable unset
> the route stays off and password sign-in is unaffected.

Then rebuild the app(s) with the same web client ID:

```sh
HONE_GOOGLE_WEB_CLIENT_ID=<web client id> ./gradlew assemblePhone   # Hone
```

The Gradle file bakes it in as `BuildConfig.GOOGLE_WEB_CLIENT_ID`; an empty value makes the
button say "Google sign-in is not set up yet" instead of failing mid-flow.

## 4. Verify it works (after 3)

1. `curl -s -XPOST https://honemesh.net/api/accounts/google -d '{"id_token":"x"}' -H 'Content-Type: application/json'`
   → 400 with a Google message, not 500 and not a traceback.
2. On a test phone (debug/phone build): Continue with Google → account picker → signed in;
   `GET /api/accounts/me` shows the same handle as before if the email already had an account.
3. A gmail address is verified at once; any other address gets the usual Hone code mail and
   `verified` stays false until it is entered.
4. Server log lines for the request name only the route and the HTTP code — no token, email or
   subject (`grep -c '@'` on the unit log around the request should stay at zero).

## 5. Rollback

Unset `HONE_GOOGLE_CLIENT_IDS` and restart: the route refuses with "Google sign-in is
unavailable" and nothing else changes. No schema rollback is needed — `users.google_sub` is
nullable and unused by password accounts.
