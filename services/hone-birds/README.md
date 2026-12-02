# hone-birds

Off-chain indexer for public bird sightings and user photos (v1). Runs on ferryvps:
`/opt/hone-birds/hone_birds.py`, systemd unit `hone-birds` (DynamicUser, 127.0.0.1:9460),
data in `/var/lib/hone-birds`. Caddy routes `https://honemesh.net/api/birds/*` to it.

Privacy: the phone publishes ~5 km cells inside the user's home area and GPS-precise cells
elsewhere. Sightings are anonymous with one-time ids unless the user opts in to show their
name, in which case they are signed with the phone's Ed25519 device key. Photos are
re-encoded on the phone (no EXIF) and published under UFL after the user agrees.

Next: anchor a daily hash of new sightings on chain; on-chain entry type later.

## Observation ledger

The ledger records existing indexer observations for later inspection. It makes no chain,
consensus, or reward decisions. In `obs_verdict`, source identity, account, device, cell,
window and received timestamp come from stored records; observation type is classified from
the source and metric name. Cells are reduced to resolution 9 at most. `decided_at` is the
received time initially and the ledger sync time on a status change, not a chain decision time.

For sightings, `accepted` means verified 1 or 4 (public); `held` means 0, 2, 3 or 5.
Other values, including 6 (superseded), are `unknown`. A reason is recorded only when
Hone stored a recognized hold reason (known-recording, playback or broadcast); otherwise it
is SQL NULL (unknown). Bird weight is 25 × conf_q8 / 255 for valid stored confidence,
including held rows; this is a strength, not an earned reward. Unknown confidence is NULL.
Coverage and Flipper status is `unknown`, and their reason and weight are NULL: the indexer
does not decide those verdicts or weights. Location confidence and corroboration are NULL.
Device mode is the latest explicitly reported carried/docked/fixed mode, or NULL if absent;
it is not historical proof of the mode at observation time.

`obs_first` chooses the first accepted sighting per cell, window and type, ordered by
ledger timestamp then record ID. `obs_fresh` summarizes accepted sightings using local
freshness parameters in `obs_params`. These are bookkeeping summaries, not consensus or
claims about streams with unknown status. The indexer fills the ledger on startup and on
writes. Manually backfill a **copy** of a database with:

```sh
HONE_BIRDS_DATA=/path/to/copy python3 hone_ledger.py
HONE_BIRDS_DATA=/path/to/copy python3 hone_ledger.py --verify
```

Admin routes expose status, verdicts, freshness and a sync operation under
`/api/birds/admin/ledger/`. Run `python3 test_ledger.py` and `python3 test_ledger_live.py`
for scratch-database and service integration checks.
