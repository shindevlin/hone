# Build-tier engine probes (beastly, 2026-10-26)

Probe: `claude -p "Reply with exactly: OK" --model <alias> --max-turns 1` (one real request each; `ferry engines` shows subscription engines as "unprobed" because it never spends one).

| engine | model alias | result |
|---|---|---|
| claude-sonnet | sonnet | up (answered "OK") |
| claude-haiku | haiku | up (answered "OK") |

Build tier: 2 of 2 engines up, so build scheduling on beastly can proceed.
