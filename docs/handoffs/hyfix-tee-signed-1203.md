# HyFix tee on the signed GNSS reader — handoff (2026-12-03)

Order: `ask: [hone] rebase the HyFix tee onto the signed gnss-capture source
(54fbc3e0), build, hold deploy`.

The deliverable is in this repo (Forgejo `estejosh/hone`), branch
`hyfix-tee-signed-1203-ichabod-grouchly-swarm`: the tee sits on top of the
signed GNSS source rather than main's older unsigned reader. This note is
committed on that branch, immediately after the code tip, so the handoff lives
with the code it describes.

- Branch: `hyfix-tee-signed-1203-ichabod-grouchly-swarm` (pushed to Forgejo)
- Base: `54fbc3e0f94b44df911ef4a4ba75b6c71696ba03` — the signed source, only on
  `integration/2026-10-unify`
- Tee commit: `0bc825cef2d9d7a23389a597131dac013ff6c8bd`
- Code tip: `affcd6fc660def6792c8aac02599ebf1edc1f2ee`
- Files: `rust/hone-gnss-capture/src/{main.rs,tee.rs,config.rs,chain.rs}`
- Build: `/home/ubuntclaw/ferry/tmp/hyfix-tee-signed-target/release/hone-gnss-capture`
  (`cargo build --release`, rustc 1.97.1, warnings: only the pre-existing unused
  `auth_token`)

## What this revision fixes

1. **`HONE_GNSS_LISTEN_ADDR` is now used.** It was parsed and then ignored, so a
   test run collided with the live `0.0.0.0:2201` socket. The NTRIP listener now
   binds `HONE_GNSS_LISTEN_ADDR:HONE_GNSS_LISTEN_PORT` (default `0.0.0.0`, so the
   production unit is unchanged).

2. **`HONE_GNSS_SENSOR_TYPE` is signed, default `event`.** The installed
   `/usr/local/bin/gnss-capture` reads this variable and defaults to `event`;
   `54fbc3e0` hardcodes `gps`. The sensor type is inside the signed
   `SENSOR_DATA_COMMIT` message, so without this the new build signs different
   bytes and would relabel `josh/gnss-base`, which is registered on chain as
   `event`. Evidence that the installed binary differs from the 54fbc3e0 tree:
   run with a clean environment it posts `sensor_type:"event"`, and with
   `HONE_GNSS_SENSOR_TYPE=weather` it posts `"weather"` — a variable that appears
   in no commit of the crate.

## Test results (grouchly, 2026-12-04 01:45–01:52 UTC)

Harness: a mock `/api/sensor/commit` node that records raw bodies, synthetic
CRC-24Q-valid RTCM3 frames, and the running reader's device key
(`/var/lib/hone-gnss-capture/device.key`, copied 0600 for the runs; never printed).

| Check | Installed `/usr/local/bin/gnss-capture` | Signed+tee build |
| --- | --- | --- |
| `pubkey` with the live key file | `josh/gnss-base`, `2dbe8365…126d0c` | identical |
| Same 12 frames, 5 s window, disconnect flush | 1 commit | identical body, byte for byte |
| Ed25519 signature over hone-node's canonical message (openssl `pkeyutl -verify`) | valid | valid |
| 120 frames @100 ms, `HONE_GNSS_COMMIT_SECS=5` | 3 commits, counts 51/50/19, gaps 5.01 s | identical batches and signature |
| 320 frames @200 ms, window unset (30 s default) | 3 commits, counts 151/150/19, gaps 30.04 s | identical batches and signature |
| Tee on `127.0.0.1:2948` with a reader | — (no tee) | 750 bytes received = the 750 bytes sent (same sha256), commit still posted |
| Tee with `HONE_GNSS_TEE_BIND` unset | — | binds `100.90.146.17:2948`, same bytes |
| Tee bound, no reader | — | capture streams and signs; no stall |
| `HONE_GNSS_TEE_BIND=` | — | no listener on :2948 (disabled) |
| `HONE_GNSS_LISTEN_ADDR=127.0.0.1` | ignored (binds `0.0.0.0`) | binds `127.0.0.1:<port>` |
| `HONE_GNSS_LISTEN_ADDR` unset | binds `0.0.0.0:2201` | binds `0.0.0.0:<port>`, as production |
| Enrolled key on the node (`GET /api/sensor/josh/gnss-base`) | `2dbe8365…126d0c` | matches both |

The canonical message audited was
`{"chain_id":"hone","type":"SENSOR_DATA_COMMIT","sensor_id":"josh/gnss-base","owner":"josh","batch_hash":…,"reading_count":…,"sensor_type":"event","signed_by":"josh"}`
— the field order in `rust/hone-node/src/tx.rs`.

## Deploy held

Nothing was installed, restarted or replaced. `gnss-capture.service` is still the
same process (PID 2572, up since 25 Oct) and the journal shows its batches
continuing; the unit file and `/usr/local/bin/gnss-capture` are unchanged. Tests
ran with an `iptables` stub on `PATH`, so no test run touched firewall rules.
Deployment waits on Josh's decision card in the Hone thread.

Reproduce with `/home/ubuntclaw/ferry/tmp/hyfix-tee-test/`
(`run_equivalence.sh`, `run_batching.sh`, `run_tee.sh`, `mocknode.py`,
`inject.py`, `teeread.py`, `verify_commit.py`).
