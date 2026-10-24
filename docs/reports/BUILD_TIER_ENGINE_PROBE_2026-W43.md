# Build-tier engine probe — 2026-W43

Improvement 2 of 5 for HONE, week 2026-W43. Probed the two build-tier engines
declared in the beastly worker's engine list (`ichabod-beastly-swarm`).

## Method

Each engine was called once through the Claude Code CLI with the same model
alias the engine entry uses, a one-line prompt asking for `PONG`:

```bash
claude -p "Reply with exactly the word PONG and nothing else." --model sonnet --output-format text
claude -p "Reply with exactly the word PONG and nothing else." --model haiku  --output-format text
```

Run on beastly, 2026-10-23, exit code 0 for both.

## Results

| engine        | model  | tier  | prior state                                  | probe result        | status |
|---------------|--------|-------|----------------------------------------------|---------------------|--------|
| claude-sonnet | sonnet | build | down (cooling off after a 900 s powershell timeout) | `PONG` in 10 s      | **up** |
| claude-haiku  | haiku  | build | unknown (unprobed)                           | `PONG` in 13 s      | **up** |

Both build-tier engines are confirmed up. No alternate build engine needs
designating.

## Not done here

- The signed engine status file `engines/ichabod-beastly-swarm.json` in the
  channel is written by the worker as it probes, and it is signed. It was not
  hand-edited, so its `claude-sonnet` / `claude-haiku` entries still show the
  old values until the worker next probes. Run `ferry agent run` on beastly
  (or the next worker pass) to refresh it.
- The one-line probe checks reachability and response only. It does not test
  code-change quality; trust scores come from the existing verified runs.
