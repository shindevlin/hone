# hone-birds

Off-chain indexer for public bird sightings and user photos (v1). Runs on ferryvps:
`/opt/hone-birds/hone_birds.py`, systemd unit `hone-birds` (DynamicUser, 127.0.0.1:9460),
data in `/var/lib/hone-birds`. Caddy routes `https://honemesh.net/api/birds/*` to it.

Privacy: the phone publishes ~5 km cells inside the user's home area and GPS-precise cells
elsewhere. Sightings are anonymous with one-time ids unless the user opts in to show their
name, in which case they are signed with the phone's Ed25519 device key. Photos are
re-encoded on the phone (no EXIF) and published under UFL after the user agrees.

Next: anchor a daily hash of new sightings on chain; on-chain entry type later.

## Library recordings (Birderlands N5)

`hone_recordings.py` holds the only copy of a Library clip and gives the verdict; the game reads
it instead of grading its own clips. Each phone signs the clip like a sighting (Ed25519 over the
canonical JSON payload: `json.dumps(payload, sort_keys=True, separators=(",", ":"))`, as
`devices.verify_env` checks it) with its posting key or a seat linked to the account.

- `POST /api/birds/recordings` — multipart `envelope` + `audio` (JSON `{envelope, audio_b64}` also
  works). WAV mono 32 kHz, 0.5-60 s, <= 4 MB, sha256 must match, `voices_removed` true, `cell`
  H3 res <= 9. Returns `{id, status, reason}`; idempotent on (account, sha256).
- `GET /api/birds/recordings/<id>` — `{id, status, grade, reason, terms}`; no account, place or audio.
- `POST /api/birds/recordings/mine` — signed, fresh (`ts` within 10 min), the player's own rows.
- `POST /api/birds/recordings/<id>/withdraw` — signed by the owner; deletes the audio and keeps
  the verdict record and the hash.
- `GET /api/birds/recordings/health` — counts by status and disk use.
- `POST /api/v1/birds/recordings/import` — server to server with a partner API key
  (`HONE_IMPORT_PARTNERS`, default `birderlands`), the partner moving its players' signed clips.
  Same checks on the player's original signature; no per-IP limit and no minimum Terms version.

Status is `accepted | checking | held | withdrawn`. In the background Hone runs its own speech check
(`hone_voicecheck`): speech anywhere means `held` and the audio is deleted. Then the species is
checked against the area's range: in range is `accepted`, out of range stays `checking` for a
person to review (`POST /api/birds/recordings/admin/review`). Disk guard:
`HONE_RECORDINGS_MAX_MB` (default 500).
