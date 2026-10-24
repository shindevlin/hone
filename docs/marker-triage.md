# Marker triage (TODO/FIXME)

- `ludicrous/*` is a vendored Warp fork. Its TODO/FIXMEs are third-party and **off-limits**: do not count, triage, or edit them. Exclude with e.g. `grep -rnE "TODO|FIXME" --exclude-dir=ludicrous --exclude-dir=node_modules`.
- Project-owned markers: `bots/honebot/index.js` and `clients/hone-flipper/*`.
  - honebot: `/api/bot/export-mnemonic`, `/api/bot/import`, `/api/bot/send` are not implemented server-side; the bot replies "not available" (intentional stubs, no TODO left in code).
  - hone-flipper: remaining BLE/scan work is tracked once, in the README "Phase 9 TODOs" list.
