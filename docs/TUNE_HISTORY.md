# Delivery Ring TUNE history and replay

The processor records completed schema-1 results in its persistent state
volume. The newest 96 accepted beam captures share 192 MiB and the newest
32 other completions share 64 MiB. A single record can use up to 30 MiB.
Reanalysis updates a spill's entry in the saved list. An operator can keep
an already-selected publication open after it expires from the list.

Newly processed captures also carry the fixed-window injection measurement
for that acquisition when available. A saved record retains the result and
optics identity used for its calculation. Older saved records can lack this
field. Replay uses the verified archive, its acquisition-time beam and mode
evidence, and the configured, checksummed optics table. The result identifies
whether the measurement had paired intensity for each BPM or a common beam
interval for the shot.

The independent injection publication carries the first available result
from turns 2–129 and 338–465. It can arrive while the long trajectory is still
running. Clients pair the two by acquisition identity. A held capture uses
its own saved injection measurement. See the [physics-question log](PHYSICS_QUESTIONS.md)
for window, quality and timing conventions.
The query sidecar reads the TUNE state volume and the archive catalog. Both
mounts are read-only. Its archived input is one verified position bundle per
job. The replay process runs in its own CPU and memory limits, and the live
processor keeps publishing through query or replay outages.

## Recent injections

In BPM Hub, open **Delivery Ring → TUNE → Recent injections**. Choose
1–200 beam-confirmed injections for this display. The default is 20.
Press **s** for the opening range, **2–465**, or **k** for **2–1,000**.
Use **Custom** (**r**) to choose an inclusive range. Enter one turn for a
single-turn orbit.

- **By shot** places the oldest shot on the left and the newest on the right.
  Signed ΔQ is the last fit minus the first fit among the 128-turn windows
  that fall entirely within the selected range. The labels give the actual
  windows. Each shot uses the same two windows. A rejected endpoint leaves
  the corresponding ΔQ blank.
- **Tune/turn** overlays the accepted fits at their window centres over
  the selected range. A new window starts every 24 stored turns, beginning
  at turn 2. The last complete fit in 2–1,000 spans turns 866–993 and
  appears at turn 929.5. For each selected plane the marker identifies the
  largest measured absolute change from the first scheduled fit in the
  range. The readout gives the signed change and its center turn. It needs
  a valid baseline and at least one later accepted fit. The counts identify
  archive coverage gaps, fit-quality rejections and unavailable rejection
  details. **Full spill** (**f**) shows the separately calculated longer
  trajectory.
- **Orbit** plots the mean of beam-qualified centroid positions in
  millimetres over the selected range, in beam order from injection. The
  horizontal axis starts HP301, HP201, HP203. The vertical axis starts
  VP302, VP202, VP204. Missing readings leave gaps. HP201 appears when its
  own intensity qualifies a finite position. Archive rows with only a common
  beam interval show its slot empty. The displayed turn counts measure the
  actual support for each mean. [Beam order and HP201 measurements](PHYSICS_QUESTIONS.md#2026-12-02--in-what-order-does-the-beam-pass-the-bpms-after-injection)

The default range uses turns 2–129 and 338–465 as its ΔQ endpoints, the
same windows as the fixed injection readout on the main TUNE page.
The current fixed and overlapping fits require lattice overlap of at
least 0.60. A fit also needs a lead of at least 0.10 over the conjugate
pattern and must pass the spectral and acquisition-quality checks.
Earlier measurements used an overlap cutoff of 0.80.

Pause holds the displayed shots for inspection. Live restores the newest
selected count. On entry and reconnect the client requests the selected
orbit slice from the server. An injection contributes one slot even if
both tune fits fail. A later trajectory updates that same slot. A machine
cycle without confirmed beam contributes none.

## PVA interface

The Delivery Ring IOC reflects `tune.history.v1.Query` over
`127.0.0.1:50073`. Calls take one string field, `request_json`, with
`"version":1`. The response has `meta_json` and `result_json` string
fields. Exact capture and replay calls return an original schema-1 result.
The recent-injection query returns a compact projection in `result_json`.

| PVA endpoint | Request fields |
| --- | --- |
| `DR:TUNE_CAPTURE_LIST_RPC` | `kind` (`saved` or `archive`), optional `limit` (1–50), `before` cursor or `before_ms` |
| `DR:TUNE_CAPTURE_LIST_RPC` | `kind: "recent_injections"`, `limit` (1–200), `orbit` (inclusive `{"start":2,"end":465}`, a legacy turn number 2–465, or `"early"` or `"late"`), optional `known_revision` |
| `DR:TUNE_CAPTURE_GET_RPC` | Saved capture `id` and `generation` |
| `DR:TUNE_REPLAY_REQUEST_RPC` | `kind` (`archive` or `saved`), `id`, saved `generation`, optional private `spec` |
| `DR:TUNE_REPLAY_GET_RPC` | `token` from the replay request |

Lists include metadata rows and a next cursor with `source_time_ms` and
`id`. A saved capture indexed at a different generation returns
`expired`. Replays return `pending` while running and `ok` with the result
when complete. Recalculation uses a copy of the specified settings. Replay
exports carry the archive identity and provenance, and report per-turn beam
fraction as unavailable.

The projection includes each early tune fit's stored window bounds, accepted
Q or null, and rejection reasons when available. For orbit at a single turn,
use a range with equal endpoints to select any turn through 1,000. Orbit
range replies report the number of valid samples contributing to each BPM
mean.

The shot fields `fixed_tune_algorithm` and `early_tune_algorithm` identify
the two fit products when available. Their current method IDs are
`injection-tune-delta-v2` and `injection-tune-trajectory-v2`. The `v1` IDs
identify the previous overlap cutoff. Tune evidence is available separately
as `fixed_tune_evidence` and `early_tune_evidence`. `archive_paired_intensity`
identifies fits with per-BPM threshold evidence from the original acquisition.
Legacy `archive_gate` identifies the recorded common beam interval. A
partially recovered trajectory can use `archive_gate_and_paired_intensity`.
Each extended window then carries its own evidence and contributing BPM
count. Saved publications retain the method used when measured. Once an
archive has been reprocessed, the recent query prefers the current method
for that shot. Live evidence takes precedence within a method. Stores created
before the range view remain readable while the archive seed service verifies
recent receipts again.

## Archived fits in Ghostty

In **Tune/turn** at **2–1,000**, open **Archived fits**. Press **g** to find
shots with 37 accepted fits in each plane, or **v** for shots meeting the
personal vertical minimum. The default is 31. **Shift+V** edits it and
**Ctrl+S** saves it. The controls step toward older matching shots. **Live**
or **End** restores the rolling view.

Use **i** or click **Beam verified** or **Position only** to switch the fit
mode for the selected capture. Each mode uses its own accepted counts and
quality rejections for **g** and **v**. Beam verified is the default. Position
only applies the position-fit quality cuts across all 37 windows, including
those outside the saved beam gate. Those fits are exploratory. **Refit** in
Beam verified uses a private intensity threshold when the archive retains
usable numeric prefixes. **Indexed** restores the reference.

Archived fits use the same IOC endpoints and version-1 JSON envelope. The
following request variants use `kind: "archived_tune"`.

| IOC endpoint | Additional request fields | Reply |
| --- | --- | --- |
| `DR:TUNE_CAPTURE_LIST_RPC` | `filter` (`both` or `vertical`), `vertical_minimum` (1–37), `limit` (1–50), optional `before` cursor or `before_ms`, optional `fit_mode` | Metadata rows, progress, and exclusive `next` cursor |
| `DR:TUNE_CAPTURE_GET_RPC` | Archive `id` and opaque reference `revision` from the list, optional `fit_mode`. To switch modes for one shot, send its `id` and explicit `fit_mode`. | Indexed trajectory and analysis provenance |
| `DR:TUNE_REPLAY_REQUEST_RPC` | Archive `id`, `revision`, and finite nonnegative `threshold` in raw counts | Private replay token |
| `DR:TUNE_REPLAY_GET_RPC` | Replay `token` | Pending status or private trajectory |

List entries include the archive timestamp, accepted H/V counts, evidence,
and whether numeric data can support a refit. Results carry each scheduled
window's accepted tune and rejection reasons. Unknown coverage remains a gap.
An omitted `fit_mode` selects `beam_verified`. The IOC echoes the selected
mode on archived list and result replies. A `position_only` result carries
its position-fit rejection totals separately from the saved beam gate.
The saved-capture RPCs and Recent injections share these endpoints with the
archive variants and keep their current request and reply shapes.

### Backfill and incremental archive indexing

Use a separate server-owned SQLite file for the derived index. Run the
producer against the verified archive tree on Spark and a receipt-verified
copy of the relevant archive and receipt pairs on Iskra. Preserve the
UTC date directories in the copy. The shard is the first byte of the
SHA-256 of the archive ID modulo two.

```sh
# shard 0 on Spark and shard 1 on Iskra
tbt-processor archived-fit-batch --archive-root "$VERIFIED_ARCHIVE_ROOT" \
  --shard "$SHARD" --from-ms "$FIRST_MS" --through-ms "$LAST_MS" \
  --output "$BATCH"

# one importer for both completed batches
tbt-processor archived-import --index "$INDEX" "$SPARK_BATCH" "$ISKRA_BATCH"

# Attach verified position-only batches to the same capture IDs
tbt-processor archived-import --position-only --index "$INDEX" \
  --expected "$VERIFIED_COUNT" "$SPARK_POSITION_BATCH" "$ISKRA_POSITION_BATCH"
```

Use `archived-fit-batch --position-only` to produce position-only batches.
The importer matches each row to the indexed archive by ID, time, and both
receipt digests. The incremental writer derives both results from one verified
archive read. When adding the position-only index to an existing deployment,
catch up any receipts newer than the seed while preserving the standing sync
checkpoint.

Pass `--recent-state-dir` with a consistent copy of the Recent database
when exact recorded trajectories are available. An authorized source-network
run can add `--recover-exact-intensity --sources` with the matching source
inventory. Only original stream IDs and payloads that match the archived
provenance qualify. The default reads the archive and receipts alone.

Run bounded date ranges and repeat the recent ranges to pick up late
receipts. A matching index snapshot passed as `--skip-index` skips references
which need no further recovery. Set the importer’s optional `--expected`
to the total verified receipts in the selected scan. The batch command
prints derived, skipped, unavailable and failed counts. Retry failed ranges
using a fresh output filename. Importing the same successful records is
idempotent. Reports distinguish completely unavailable results from the
index count of captures with any missing coverage.

Supply `--archived-index "$INDEX"` to `history-serve`, with the file on a
read-only mount from its own directory. Use the importer for completed
backfill batches. Pause the incremental index writer around large imports.
The existing reflected IOC mapping carries these variants. The existing
restricted Spark archive reader supplies waveforms to the deadline-bound
private replay worker. The index contains the trajectories and provenance.

The optional `deploy/archived-tune-index.yml` service runs `archived-sync`.
Set the inclusive `TUNE_ARCHIVED_FROM_TRANSFERRED_MS` to a verified offload
time. Start it at the oldest receipt still needed for the recent recorded
fit join, or at the end of a complete baseline. The worker reads the live
archive catalog and recent fits on the history host, uses its restricted
Spark reader, and commits discoveries and failed receipt retries to
`sync.json` beside the SQLite file. Keep this checkpoint across service
restarts and when the index is extended by the full backfill. The process
binds no additional listener.

### December 3 validation

| Case | Result |
| --- | --- |
| Spark shard 0, December 2 07:36:25 UTC | Receipt verified. H 14/37 and V 16/37 with 21 uncovered windows per plane. |
| Iskra shard 1, December 2 20:05:13 UTC | Receipt verified. All position identities matched the recorded fits. H 36/37 and V 17/37 with the recorded quality rejections. |
| Single-writer import | Both shards produced two distinct rows. Re-importing either batch preserved the row count. |
| Paired numerical fixture | The original thresholds gave identical accepted H and V fits at all 37 centers using a live waveform and its 1,000-turn prefix. Raising the threshold at sample equality produced a beam-quality rejection. |
| CLX29 fixture IOC and Ghostty | The 207-row index included the two real captures and 205 synthetic rows for navigation. V cutoffs of 31 and 30 returned three and four matches. The 37/37 shortcut reached older rows and an in-flight navigation request recovered after restarting the fixture IOC. |

An optimized localhost archive test with 120 sources and 30,000 samples
per source added a median 425,982 compressed bytes per capture. Median
collector startup through commit was 0.443 s for both formats and receiver
launch through receipt was 0.211 s for schema 1 and 0.237 s for schema 2.
With 50,000 samples per source and 12 events spaced five seconds apart,
the longest commit took 1.523 s and RSS sampled after commits reached
100,335,616 bytes. These measurements use synthetic waveforms and local
transfer. Production peak RSS, sustained offload, and spool headroom
belong to the rollout checks.

### December 3 production rollout

Spark and Iskra calculated disjoint batches of 6,683 and 6,722 verified
archives. The production import matched all 13,405 archive IDs and both
receipt digests. The resulting index held 200 exact recorded trajectories
and 13,205 gate-backed trajectories with evidence gaps. All 70 archives
overlapping the surviving live intensity streams had an exact recorded
trajectory.

From CLX29, the production IOC returned all 200 rolling shots, paged
through archived shots older than the rolling view, and returned the
expected trajectories for the two December 2 validation captures. At the
end of this backfill, the index had zero dual-perfect shots, zero V ≥31/37,
and two V 25/37. These counts describe the evidence for that snapshot.

The production collector enabled 1,000-turn numeric prefixes at 14:59 UTC
after the receiver, offloader, and replay reader passed compatibility
checks. The first receipt and private refit from new production beam were
pending at the end of the rollout checks. Both were qualified against an
isolated schema-2 archive on Spark and CLX29.

### December 3 position-only rollout

CLX29 verified the frozen census through both modes. Position only returned
1,092 dual 37/37 shots and 3,508 shots at V ≥31/37. In the Ghostty pilot, `i`
kept `spill_1796257539920` selected while switching between H37/V37 in
Position only and H16/V16 in Beam verified.

The production history services switched at 1:22 p.m. Central. The import
matched all 13,405 frozen rows to their receipts, and the catch-up pass
processed 48 new verified receipts. The production IOC returned 13,457
position results at the CLX29 check, and a private beam refit succeeded on
retained numeric intensity from `spill_1796325747820`.

## Local replay and analysis

The native reader accepts a local state directory containing
`recent-injections/history.sqlite`. Use a saved state or a consistent
SQLite backup of that database. To read the latest 20 beam-confirmed shots
at stored turn 900, run the processor locally.

```sh
cargo build --locked --bin tbt-processor
target/debug/tbt-processor recent-query --state-dir "$STATE_DIR" \
  --start-turn 900 --end-turn 900 --limit 20
```

Standard output contains the recent page JSON with a `query` field recording
the requested depth and inclusive turns. Missing measurements remain null.
To inspect the same data in Ghostty, pass the state directory and this
processor executable to `bpm-hub-tui --recent-replay STATE_DIR --processor PATH`.
Add `--tune-1000` to open Tune/turn directly at turns 2–1,000.

To test changes to the tune estimator, rebuild the processor and calculate
fresh fits in a new local state directory. Reseeding uses a verified
archive, its adjacent receipt, and the matching inventory, calibration and optics.

```sh
TBT_INJECTION_OPTICS_FILE="$OPTICS_CSV" target/debug/tbt-processor recent-seed \
  --state-dir "$NEW_STATE_DIR" --sources "$SOURCES_JSON" \
  --orbit-calibration "$CALIBRATION_JSON" --archive-file "$ARCHIVE_TAR_ZST"
```

Repeat `--archive-file` for additional shots. Open the new state with the
native Hub or inspect it with `recent-query`. The stored history holds
derived fits and qualified orbits. Recomputing an estimator requires its
archived inputs.

When the original intensity partners might still be in the acquisition
streams, add `--recover-exact-intensity` to `recent-seed` and supply the
original source configuration. This opt-in pass reads the exact Redis IDs
and checks the full payload lengths and SHA-256 digests against the verified
manifest. Its report counts recovered, absent, and mismatched partners.
Partial recovery can extend one plane when enough qualified BPMs and
digitizers support a later fit. Inside the original gate the partial
trajectory keeps the recorded interval's measurement. For a bounded first
catalog check, use `--limit 1 --poll-seconds 0`.

## Deployment

Build the processor image with the history RPC feature. The existing
processor service uses its normal `serve` command. Use
`deploy/tune-history-compose.yml` for the separate read-only sidecar.
Mount the fleet's generated orbit calibration and the collector's active
archive policy read-only in the processor. Its recent history uses the
collector's joint beam gate. Missing calibration leaves the orbit unavailable.
If an explicitly configured gate policy cannot be loaded, live recent-shot
ingestion stops and the processor reports the error.

Use the `deploy/recent-injections-seed.yml` overlay to fill the rolling
history from verified archives and retained trajectories. Before starting
the writers, create the `recent-injections` directory in the existing tune
state volume with owner/group `10001:10001` and mode `2770`. The seed
service uses the existing restricted archive reader and can write only the
rolling history subdirectory. The public query service reads that subdirectory
through its read-only state mount. Inspect `tbt-processor recent-seed --help`
for one-pass and periodic reconciliation options.

Set its image to the exact tested digest and identify the state volume and
archive catalog from the running services. The archive owner UID 1000 also
owns the replay SSH credential. Mount the dedicated key and a verified
`known_hosts` file in `/replay-ssh`.

Install `scripts/archive_replay_read.py` on the archive host with the
existing archive-transfer module. Authorize a separate pinned public key
for that fixed command and archive root, with forwarding and PTY disabled.
Preserve the collector's write-only offload identity.

Append the service from `deploy/tune-history-ioc.yaml` to the existing IOC
configuration. If the IOC uses access control, assign only this service to
its query access group. In the PVA gateway grant RPC privilege to the four
names in the table through a dedicated rule. Verify the new list and get
from an observer client through the gateway before updating the client
images.

Record the prior processor digest and IOC and gateway configuration. To
roll back, restore those configurations and the previous image, and stop
the query sidecar. Keep its saved results with the persistent state volume.
