# Delivery Ring TUNE history and replay

The processor records completed schema-1 results in its persistent state
volume. The newest 96 accepted beam captures share 192 MiB and the newest
32 other completions share 64 MiB. A single record can use up to 30 MiB.
Reanalysis updates a spill's entry in the saved list. An operator can keep
an already-selected publication open after it expires from the list.

Newly processed captures also carry the fixed-window injection measurement
for that acquisition when available. A saved record retains the result and
optics identity used for its calculation. Older saved records can lack this
field. Replaying an archive uses its verified beam-gate evidence and the
configured, checksummed optics table. The replay retains the stored acquisition
time. The beam gate and the per-member intensity checks on live data provide
different evidence, identified in the result.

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
The default range is **Turns 2–465**. Use **Custom** to choose inclusive
stored turns from 2 through 1,000. Enter one turn for a single-turn orbit.

- **By shot** places the oldest shot on the left and the newest on the right.
  Signed ΔQ is the last fit minus the first fit among the 128-turn windows
  that fall entirely within the selected range. The labels give the actual
  windows. Each shot uses the same two windows. A rejected endpoint leaves
  the corresponding ΔQ blank.
- **Tune/turn** overlays the accepted fits at their window centres over
  the selected range. A new window starts every 24 stored turns, beginning
  at turn 2. Rejected fits leave gaps. **Full spill** shows the separately
  calculated longer trajectory.
- **Orbit** plots the mean of beam-qualified centroid positions in
  millimetres at each BPM over the selected range. Live positions use paired
  intensity and acquisition-time mode evidence. An archive can qualify only
  its recorded beam interval. The display identifies the evidence and shows
  when fewer turns contribute to a mean than requested.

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
as `fixed_tune_evidence` and `early_tune_evidence`. Saved publications retain
the method used when they were measured. Once an archive has been reprocessed,
the recent query prefers the current method for that shot. Live evidence
takes precedence within a method. Stores created before the range view remain
readable while the archive seed service verifies recent receipts again.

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
