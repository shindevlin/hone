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
| head | lower-median head unchanged for > 150 s | urgent |
| finality | head minus settled height (`/api/chain/healer` applied_upto) > 10 epochs | urgent |
| fork | nodes report different `seal_hash` for the same epoch | urgent |
| quorum | fewer seal signers than the validator quorum in all of the last 3 epochs | urgent |
| voter:X | validator X sealed none of the last 3 epochs (`@` witness keys: info) | act |
| node:X | RPC down or garbage; head > 10 or settled > 120 epochs behind the others | act |
| watcher | this watcher sees no node, or no node but its own: its network, not the chain | act |

A key alerts after bad on 2 of the last 3 polls, recovers after 2 good polls in a row,
and reminds every 4 h while bad. Chain-level keys need 2 or more visible nodes.

Channels (env, see `env.example`): `ferry notify send` (Ferryman, the fleet's one sender to
Josh), an optional JSON webhook, and `HEARTBEAT_URL`, pinged only on a fully healthy poll,
for an outside dead-man's switch. Run it on at least two machines.
