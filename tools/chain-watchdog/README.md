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

## Website watch

`site_watch.py` uses the same alerts for the website. Give it its own config (`site.example.json`), env file
(`site.env`, holding only its own `HEARTBEAT_URL`) and timer (`hone-site-watch.*`):

    python3 watchdog.py --config site.json --dry-run --polls 2

- Every minute: each host in `hosts` answers with the right status and text. Two bad polls of three is urgent.
- Every 10 minutes: follow our own links, scripts and literal GET calls from `crawl`, and report each one that
  fails and the page that needs it. Also certificates with under 21 days left, and private files being served.
- If the watcher's own internet is down it says so and does not blame the site.
- On Windows set `ca_file` to a CA bundle: Windows' own store can hold expired roots, and then every host looks down.
- Not covered: calls whose address is built at run time, POST calls, and pages that only fail inside a browser.
- Add a subdomain to `hosts` when it goes live. A name with no DNS does not belong there.

- The public node's chain is down when its newest settled block is over 30 minutes old (normal is about 7).
- Alerts go out on the second bad poll of three and again on recovery, and `HEARTBEAT_URL` in `site.env` (start from
  `site.env.example`) is the outside check that notices when this machine itself dies.

Install with the systemd timer, or import `n8n-site-watch.json`. Use one of them, not both: they share a state file.
Undo: disable the timer, or deactivate the workflow.

## Weekly review

`n8n-site-review.json` (Mondays 06:00 UTC) runs `site_review.py`: headers, old TLS, blocked chain routes, open ports, DNS and
mail records, and names that appeared. It compares with last week, writes a report and alerts only on something new. Its LLM
step is disabled and needs `SITE_REVIEW_LLM_URL` and `SITE_REVIEW_LLM_KEY`; it sees only those findings, not the code. The full
review, by an agent that reads the repo, is `adversary-review.md`: Ferryman gives that order to an agent each week.
