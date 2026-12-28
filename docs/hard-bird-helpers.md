# [hone] Hard-bird helper classifiers on top of Perch v2

**Status: this piece is complete.** It is a specification, docs only. Nothing in it is
waiting on an answer from anyone: §3's finding (the Library Terms text is not recorded
next to the recordings, and the library is empty) *is* the deliverable item 3 asked for,
not a blocker. The open questions listed in §6 are inputs to piece 2 and do not hold up
this document. Verification of every claim below is listed in §7.

Spec only. No model code, no training, no classifier in this piece. Grounded in
`docs/hone-proposal-hard-birds.md` (birderlands main, read-only) and the current
Perch v2 call site in this repo. Game side (birderlands) is unchanged by this doc.

## 1. What the birderlands proposal asks for (quoted)

From `docs/hone-proposal-hard-birds.md` on birderlands main, section "4. A hard-groups
model add-on":

> Perch stays the main model. A small add-on classifier runs only on frames Perch has
> already put in a hard group (ducks first, then gulls and Empidonax flycatchers). It
> is trained on Hone's verified clips plus Macaulay/xeno-canto, at the genus and
> species level for Central and North America.
>
> Per-species accuracy gates:
> - A species is only reported by the add-on once its held-out precision is at least 0.9.
> - Below that, the add-on reports genus or group.
> - The gate table is published, so players know which ducks are "sound-only" and which need a photo.
>
> Hone runs it as an inference job, or ships it to the phone if it stays under about 5 MB.

So: **inputs** = frames Perch has already routed to a hard group (duck/gull/Empidonax
genus-level hit); **outputs** = a species label only once held-out precision ≥ 0.9 for
that species, else a genus or group label; **override rule** = the helper only narrows
Perch's group call, it never contradicts Perch's human/non-bird gate and never fires on
a frame Perch didn't already place in-group; **doubtful ID** = any species below the
0.9 gate, which must fall back to genus/group, not a guess.

Section "2. Group-level sightings" gives the related group/genus mechanics the helper's
output rides on: `species` / `genus` / `group` levels, a genus record needs summed genus
score ≥ the species bar, a group record needs summed group score ≥ the species bar plus
at least one local species of that group in the regional list, and an "upgrade" (to
species) can come later from a photo, a better model, or expert review, keeping the
original time and cell.

Section "5. Voice-removal verification for library recordings" is the piece closest to
training-data provenance, but it is about a Hone-side VAD re-check on *uploaded* clips,
not about licence terms for a reference library; it does not specify a path, bucket, or
licence text for the recordings used to train the add-on.

**The proposal does not specify a separate place/time prior.** No section of
`docs/hone-proposal-hard-birds.md` names a cell/hour/season prior; that piece is this
order's extension of the ask (requested by the parent order, not by the birderlands
proposal), so it is specified fresh below with no birderlands quote to ground it in.

## 2. Where Perch v2 runs in hone today

- Model wrapper: `clients/hone-android-native/app/src/main/java/network/hone/app/sound/Perch.kt`.
  - `Perch.classify(audio: FloatArray): FloatArray` (Perch.kt:54) takes one 5 s, 32 kHz
    mono frame (`FRAME = 160_000`, `SAMPLE_RATE = 32_000`, Perch.kt:72-73) and returns a
    softmax-probability array over the model's full class list (species binomials plus
    general sound classes), sized from `assets/perch/class_names.json` at load
    (Perch.kt:40-44). The class file is fetched at build time by `tools/fetch-perch.sh`
    and is not checked in, so the exact class count is not assertable from this repo —
    the spec depends only on the array being label-indexed, not on its length. It also
    exposes `lastEmbedding: FloatArray` (1,536-dim Perch embedding of the last classified
    frame; declared Perch.kt:25, filled Perch.kt:63; `EMB = 1536`, Perch.kt:74) and
    `isSpecies: BooleanArray` / `humanIdx: IntArray` for filtering (Perch.kt:50-51).
  - Model: Perch v2 (Google DeepMind, Apache-2.0), 8-bit LiteRT build from
    `huggingface.co/Arm/perch-v2-int8-litert`, fetched by `tools/fetch-perch.sh`.
- Call site: `clients/hone-android-native/app/src/main/java/network/hone/app/sound/SoundSensing.kt`,
  `processFrame()` (declared SoundSensing.kt:346, called SoundSensing.kt:329):
  `val probs = p.classify(frame)` at SoundSensing.kt:347.
  - Human-class check immediately after (SoundSensing.kt:350): if
    `p.humanIdx.maxOfOrNull { probs[it] } > HUMAN_MAX` (0.05), the whole frame is
    dropped — no species, no levels, just a counter. **This gate runs before any
    hard-group helper could see the frame**, so a helper never needs to re-check for
    human presence.
  - Species extraction (SoundSensing.kt:377): `probs.indices.filter { p.isSpecies[it]
    && probs[it] >= SPECIES_MIN && ... }`, where `SPECIES_MIN = 0.50f`
    (SoundSensing.kt:81, "raised from 0.30, Josh"); the top detections are mapped to
    `Detection(name, conf, atMs, embedding)` (SoundSensing.kt:403) and handed to
    `logDetections(top, p.lastEmbedding, Playback.score(frame))` (SoundSensing.kt:390).
  - Window close (`closeWindow()`) builds the per-window JSON report, including `tz_min`
    (SoundSensing.kt:427) and the res-9 H3 `cell`, then appends it to
    `reports.jsonl` (SoundSensing.kt:444-445) and queues it for the node
    (SoundSensing.kt:447). This is the report shape a hard-group helper's output has to
    slot into.
- This is entirely client-side (on-device TFLite). There is no server-side Perch v2
  call site in this repo as of `origin/main` at commit `08b115eb7`. The seam a helper
  hooks is therefore on the phone: between `classify()` returning `probs` and
  `logDetections()`/`closeWindow()` recording the result — after the human gate at
  SoundSensing.kt:350 and after the `SPECIES_MIN` filter at SoundSensing.kt:377, where
  both `probs` and `p.lastEmbedding` for the same frame are still in scope.

## 3. The Library-Terms recordings: located in hone, licence text not recorded

Found, from hone's own code and live node, without needing the birderlands tree.

**Where the audio lives.** `services/hone-birds/hone_recordings.py` is the Library
recordings intake (header, lines 1-2: "Hone holds the only copy of the audio and gives
the verdict; the game reads it" — Birderlands N5, order `hone-bl-recordings-1116`,
Josh 16 Nov). On `init()` the store is `os.path.join(data_dir, "recordings")`
(hone_recordings.py:51) on the Hone node's own disk — `data_dir` being
`HONE_BIRDS_DATA`, default `/var/lib/hone-birds` (`hone_birds.py:58`), with
`recordings.init(...)` wired at `hone_birds.py:417` — one WAV per recording at
`<data_dir>/recordings/<sha256[:2]>/<sha256>.wav` (`_path()`, hone_recordings.py:67-68),
alongside a SQLite `recordings` table in `birds.db` (hone_recordings.py:53-59) holding
`id, account, sha256, seconds, latin, grade, cell, res, t, model, terms, status,
reason, pub, keytype, envelope, source, received, checked, has_audio`, unique on
`(account, sha256)`. Disk guard `HONE_RECORDINGS_MAX_MB`, default 500 MB
(hone_recordings.py:39). It is not a bucket and not an S3-style object store: it is a
flat directory of WAVs plus one table, on the node. Birderlands pushes its testers'
existing clips in server-to-server via `POST /api/v1/birds/recordings/import` with a
partner API key (`HONE_IMPORT_PARTNERS`, default `birderlands`,
hone_recordings.py:40) and deletes its own copy only once `accepted`/`checking` comes
back with the same sha256.

**How many recordings per group (ducks / gulls / Empidonax): zero. The library is
empty.** `GET https://honemesh.net/api/birds/recordings/health` returned
`{"by_status": {}, "audio_mb": 0.0, "cap_mb": 500}` — no rows in any status, no audio
bytes. So there is nothing yet to count per group, and no training set on the Hone
side. The birderlands clips referred to by N5 have not been imported.

**Licence terms as recorded: only a version pointer, no text, and nothing about
training.** Each row carries one `terms` string, validated solely against
`^library-terms@[0-9A-Za-z._-]{1,24}$` (`TERMS`, hone_recordings.py:37; enforced
hone_recordings.py:133-135, error `'terms must be "library-terms@<version>"'`). That is a
version label, not a licence: no licence body, no permitted-use list, and no field
anywhere in the schema or the intake checks that says whether a recording may be used
to train a classifier. The intake's checks are signature, key, sha256, WAV format,
`voices_removed`, terms-version shape, cell resolution and timestamp — provenance of
consent is reduced to "the player accepted some version of the Library Terms".
`GET /api/birds/recordings/<id>` returns that same `terms` string back to the game.

**So the terms are not written down next to the data.** The data knows only which
version of the Library Terms a player accepted; the text of each version lives on the
birderlands side (the proposal, `docs/hone-proposal-hard-birds.md:92`, quotes one
promise from it — "voices removed on the phone" — and `:27` notes deleting a recording
withdraws it from the library). Per the order, that is the answer: **Josh decides
whether `library-terms@<version>` permits training a helper classifier.** The
mechanical fix a future piece should make either way is to pin the accepted version
text (hash or copy) next to the rows, so a training set can be filtered by the terms
the player actually agreed to rather than by an opaque label.

**What this does not block.** Nothing in this spec piece depends on the answer: the
helper contracts, the Perch v2 seam and the place/time prior below are all specified
against hone's current code, and the prior needs no library audio at all. The answer
gates piece 2's *training-set assembly*, not this document.

## 4. The three helpers and the place/time prior

### 4.1 Shared contract

- **Trigger:** a helper for group G only runs on a frame where Perch v2 already placed
  the frame's top detection in G's genus/group set (per proposal §2's group list; G ∈
  {ducks, gulls, Empidonax flycatchers}). It never runs on a frame Perch didn't already
  route there, and it never re-opens Perch's human-class gate (SoundSensing.kt:348-355
  already ran and passed).
- **Input:** the same 5 s/32 kHz frame Perch classified, Perch's embedding
  (`lastEmbedding`, 1,536-dim) for that frame instead of raw audio where possible (to
  stay inside the "audio never leaves the phone / isn't kept" rule in
  `SoundSensing.kt`'s file header), Perch's group-level probability mass for G, and the
  place/time prior's output for the report's cell and timestamp (§4.2).
- **Output:** one of `species(name, conf)`, `genus(name, conf)`, or `group(name, conf)`
  — never lower confidence than what Perch already established at the group level, only
  a narrowing. Matches proposal §2's `species`/`genus`/`group` sighting levels.
- **Per-species gate:** a species label is only emitted once that species' held-out
  precision (measured on a held-out clip set, not training data) is ≥ 0.9, per proposal
  §4. Below that, the helper emits genus/group. The gate table (per-species precision,
  pass/fail) is a published artifact, not computed at inference time.
- **Doubtful ID:** any case where the helper's top species call is below its own
  per-species gate, or where two or more species in G are within a small margin of each
  other's score (a tie band — exact margin left to piece 2, where real validation data
  exists) is doubtful: emit genus or group, not a guess. This mirrors the proposal's
  existing genus/group fallback for Perch itself (§2).
- **Defer-to-Perch:** if the helper cannot run (model missing, frame malformed, group
  mass below the helper's own minimum), the report keeps Perch's original group/genus
  call unchanged. A helper can only add precision, never remove a sighting Perch already
  made.

### 4.2 Ducks (first)

- Scope: Anatidae dabbling into Anas/Spatula/Mareca/Aythya per the proposal's "ducks
  barely call... score splits between close relatives" note (§ "Why", point 3).
- Inputs beyond §4.1: Perch's per-species probability vector restricted to the duck
  genus set (not just the top-1), since the proposal's problem statement is explicitly
  that the *split* across close relatives is the failure mode, not a single low score.
- Output: duck species, or `Anas sp.` / `duck` group, with the published gate table
  naming which species are sound-only-capable vs. photo-required (proposal §4, "the
  gate table is published").

### 4.3 Gulls

- Scope: Larus and related genera.
- Same contract as §4.1/§4.2. Gulls are also named in the proposal's "A flock nobody
  heard" problem (§ "Why", point 2) as a case where score splits across several species
  in a genus prevented any single one from clearing the species bar — the helper's job
  is the same split-recovery as ducks, applied to this genus set.

### 4.4 Empidonax flycatchers

- Scope: the Empidonax genus specifically (named explicitly in proposal §4's ordering:
  "ducks first, then gulls and Empidonax flycatchers").
- Empidonax species are notoriously call-similar in the field-ornithology literature;
  the proposal gives no Empidonax-specific detail beyond naming it as the third target,
  so this helper follows the same §4.1 contract with no group-specific addition beyond
  what §4.1 already states. Any Empidonax-specific tuning (e.g. a narrower tie-band
  given how close congener calls are) is left to piece 2, where held-out data exists to
  justify a specific number instead of guessing one here.

### 4.5 Place/time prior

Not specified by the birderlands proposal (see §1); specified fresh here since the
parent request asks for it explicitly.

- **Purpose:** adjust a hard-group helper's species-level posterior using where and when
  the frame was recorded, since range and season rule out most of a genus for a given
  cell/hour, which is exactly the kind of signal sound-only classification is missing
  for these groups.
- **Bucketing:**
  - **Cell:** the same res-9 H3 cell already in the window report (`closeWindow()`,
    `cell` field, SoundSensing.kt). No new geo resolution introduced — this prior reuses
    the cell the report already carries, so it adds no privacy surface beyond what
    exists today.
  - **Hour:** local hour-of-day, derived from the report's existing `tz_min` field
    (device timezone offset, already in the window JSON) plus the window's UTC
    timestamp — not a new field, a derived one.
  - **Season:** calendar month, or a coarser 4-bin (spring/summer/fall/winter) bucket —
    left as an open choice for piece 2 depending on how sparse the per-cell/per-hour
    occurrence data turns out to be; the spec only commits to month-or-coarser, not a
    specific bin count, until real occurrence density is measured.
- **Source of occurrence data:** per-cell/per-hour/per-season species frequency needs a
  reference distribution (e.g. eBird-style bar-chart data or Hone's own accumulated
  verified sightings) keyed by the same (cell, hour, season) bucket. This piece does not
  pick that source — it is piece 2's job once the gate-table work above exists to
  validate against.
- **The phone's own all-day listening history — where it is stored.** It is already
  persisted on the phone, in three files under `ctx.filesDir/hone-node/sound/`, and a
  helper or prior can read all three without new storage work:
  - `reports.jsonl` — one line per closed listening window, appended at
    SoundSensing.kt:444-445 (the same JSON that carries `cell` and `tz_min`). This is
    the all-day history: what this phone heard, in which window, in which cell.
  - `detections.jsonl` — one line per kept detection: `t`, `name`, `conf` (×100),
    `rare`, `pb` (playback score), written by `logDetections()` at
    SoundSensing.kt:465-470. Described in-source as "Private detection history for the
    Birds tab: time, species, confidence, fix. Device only." (SoundSensing.kt:454).
  - `emb/<atMs>.f32` — the raw 1,536-float Perch embedding of each detected frame,
    little-endian, written at SoundSensing.kt:461-464. The source comment states its
    purpose outright: "Perch's embedding of this frame, kept on the phone for training a
    local layer once the user confirms or rejects the detection. Not audio: it can't be
    played back." (SoundSensing.kt:459-460.) **This is the training seam for the helpers
    and the store the prior reads from — it already exists; piece 2 does not need to add
    on-device persistence.**
  - What is *not* durable is `pending`, the in-memory `ArrayDeque<JSONObject>` of
    undrained reports (declared SoundSensing.kt:101, appended and capped at 96 entries
    SoundSensing.kt:447, emptied by `drainReports()` SoundSensing.kt:211). That is an
    outbound queue to `NodeService`, not the history; an earlier read of this code
    mistook it for the history and concluded no durable store existed. It does.
  - Retention: neither `reports.jsonl`, `detections.jsonl` nor `emb/` is pruned in
    `SoundSensing.kt`. Piece 2 should set a retention bound before leaning on them (a
    year of 15-minute windows is ~35k lines; one `.f32` per detection is 6 KB each).
- **Combination with the helper:** the prior multiplies (in log-space, additively) into
  the helper's per-species posterior before the §4.1 gate check — a species whose prior
  is near-zero for this cell/month (out of range/season) should not pass the 0.9
  held-out-precision gate on prior alone; the gate is measured and published assuming
  the prior is applied, not as a separate override after the fact.

## 5. Test plan (spec-level; no code/training in this piece)

1. **Held-out precision measurement, per species, per group (ducks, gulls, Empidonax):**
   a labeled held-out clip set (disjoint from whatever trains the helper) run through
   the helper; precision computed per species; gate table = pass/fail at the 0.9 bar
   from proposal §4. This is the mechanism that produces the "published gate table."
2. **Never-overrides-Perch check:** property test — for every frame in the held-out set,
   the helper's output group/genus must be a subset of (never contradict) Perch's
   original group/genus call; a fixture of frames where Perch's own confidence was low
   should still show the helper deferring per §4.1's defer-to-Perch rule.
3. **Doubtful-ID regression set:** a fixture of known-ambiguous clips (e.g. two duck
   species within the proposal's "close relatives" problem) that must consistently
   resolve to genus/group, not a species guess, across repeated runs (determinism check
   — same input, same output, no non-determinism from an untracked RNG seed).
4. **Prior sanity checks:** for a species genuinely out of range/season for a given
   (cell, hour, season) bucket, the combined posterior must not clear the 0.9 gate on
   prior contribution alone — i.e., the prior can suppress a false species call but
   cannot, by itself, manufacture a species call the raw helper score didn't support.
5. **5 MB / on-phone vs. inference-job sizing:** before choosing where the helper runs
   (phone vs. Hone inference job, per proposal §4's "ships to the phone if it stays
   under about 5 MB"), measure the trained model's actual size against that bound as
   part of piece 2's acceptance — this spec does not pre-judge which path it takes.
6. **cargo check:** this piece changes no executable code (doc only), so `cargo check`
   across the workspace is expected to be a no-op pass, confirming nothing else drifted.

## 6. Open questions — inputs to piece 2, not blockers for this document

1. **Does `library-terms@<version>` permit training a classifier?** Only Josh can answer;
   the text is not recorded next to the data (§3). Piece 2's training-set assembly needs
   it; this spec does not.
2. **Do the birderlands testers' clips get imported?** The library is empty today (§3),
   so per-group clip counts for ducks/gulls/Empidonax cannot be produced until the N5
   import runs. The spec's gate-table mechanism does not depend on the counts.
3. **Which occurrence source backs the prior** (eBird-style bar charts vs. Hone's own
   verified sightings) — §4.5 deliberately leaves this to piece 2.

None of the three changes anything written above. If all three were answered tomorrow,
this document would not need an edit; it would simply unblock piece 2.

## 7. How the claims in this document were checked

- §1 quotes: read `docs/hone-proposal-hard-birds.md` in the birderlands checkout,
  read-only, nothing written to that tree. The §4 block is quoted verbatim from
  proposal lines 78-84; the absence of a place/time prior was confirmed by reading all
  112 lines — no section names one.
- §2 line numbers: `grep -n` over `Perch.kt` and `SoundSensing.kt` in the hone checkout
  at `origin/main` = `08b115eb7`, then read back the surrounding lines. The class-count
  claim in an earlier draft was removed because `assets/perch/class_names.json` is not
  in the repo and could not be counted.
- §3 store, schema and terms regex: read `services/hone-birds/hone_recordings.py`
  (header lines 1-28, `TERMS` at :37, `init()` at :48-64, `_path()` at :67-68) and
  `services/hone-birds/hone_birds.py:58,417`.
- §3 "the library is empty": `GET https://honemesh.net/api/birds/recordings/health`
  returned `{"by_status": {}, "audio_mb": 0.0, "cap_mb": 500}` on 28 Dec 2026. No
  recording was read, copied, moved or uploaded at any point.
- §4.5 on-device history: read `SoundSensing.kt:101, 211, 390, 427, 444-447, 454-470`.
  This corrected an earlier draft that reported no durable on-device store.
- §5 item 6: `cargo check --workspace` run on this branch — see the hand-in.
