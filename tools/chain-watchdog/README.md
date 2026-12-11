# HONE chain watchdog

One poll per run; schedule it every minute (n8n workflow `n8n-workflow.json`, or
`hone-watchdog.timer`). Python 3 stdlib only.

    python3 watchdog.py --config config.json            # one poll, sends alerts
    python3 watchdog.py --config config.json --dry-run --polls 3 --interval 30
    python3 watchdog.py --config config.json --snooze 30  # maintenance: hold new alerts 30 min
    python3 -m unittest test_watchdog                     # tests

What it watches, per poll, over every node in the config:

| key | bad when | level |
|---|---|---|
| head | newest stored block (`/api/latest`; `/api/node/info` epoch is the wall clock) unchanged > 150 s | urgent |
| finality | newest block minus settled height (`/api/chain/healer` applied_upto) > 10 epochs | urgent |
| fork | nodes report different `seal_hash` for a block 3 under the middle node's newest | urgent |
| quorum | fewer seal signers than the validator quorum in all of the last 3 blocks | urgent |
| voters | core validators that sealed none of the last 3 blocks (one message for all) | act |
| certvoters | a finality voter whose vote no node tallied for any of the last 10 final certificates, agreed by every node that answers (`/api/setcert/signers`; skipped on nodes without it) | act |
| witnesses | phone witness keys (`name@...`) offline | info |
| node:X | RPC down, garbage, healer down, or newest/settled height far from the others | act |
| watcher | sees no node (act) or only its own (urgent); cannot save its state (urgent) | act/urgent |

Chain keys alert after 2 bad of the last 3 polls, node/watcher keys after 4 of 5 (rides out a
restart). A key recovers after 3 good polls, alerts at most once an hour (flapping stays quiet),
and reminds every 4 h while bad. With more than 4 messages in one poll the rest fold into one.
Medians over 3+ nodes keep one lying node from hiding or faking a stall.

Channels (env, see `env.example`): `ferry notify send` (Ferryman, the fleet's one sender to
Josh), an optional JSON webhook, and `HEARTBEAT_URL`, an outside dead-man's switch pinged every
saved poll (`/fail` while urgent). Run it on at least two machines; snooze both for maintenance.
Use IP addresses in the config (no DNS on the alert path).

Finality voters by name need nodes with `GET /api/setcert/signers` (branch
ash/cert-signers-endpoint-1211, next node upgrade). Until then a stall shows as `finality` only;
with it, the finality alert also says which voter stopped signing.

## Install

- grouchly: `hone-watchdog.service` + `.timer` as a system unit (preferred; see the unit's header),
  or import `n8n-workflow.json` and activate it (needs n8n's Execute Command node enabled and the
  n8n user able to read `/etc/hone-watchdog/env`).
- beastly: Task Scheduler, every minute, "stop the task if it runs longer than 1 minute", as the
  user that runs `ferry`: `python X:\...\watchdog.py --config <config.json>` with the env vars
  set for that task (or WSL with systemd and the same unit).
- Set `HEARTBEAT_URL` on both: one outside check per machine, grace about 5 minutes.
