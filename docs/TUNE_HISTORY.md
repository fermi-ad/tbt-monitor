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
The trend places the oldest shot on the left and the newest on the right.
It shows early and late fractional tune or signed ΔQ (late minus early).
Switch to the trajectory view to compare tune at the measured stored
turns. Each plane keeps gaps where a measurement was unavailable.

The orbit view plots the signed centroid in millimetres at each named BPM.
Choose the mean over turns 2–129, the mean over turns 338–465, or a single
stored turn from 2 to 465 inclusive. Early mean is the initial selection.
Live positions use paired intensity and acquisition-time mode evidence.
The position-only archive carries its recorded beam gate. The display labels
that source because its per-turn intensity samples are unavailable.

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
| `DR:TUNE_CAPTURE_LIST_RPC` | `kind: "recent_injections"`, `limit` (1–200), `orbit` (`"early"`, `"late"`, or a stored turn 2–465), optional `known_revision` |
| `DR:TUNE_CAPTURE_GET_RPC` | Saved capture `id` and `generation` |
| `DR:TUNE_REPLAY_REQUEST_RPC` | `kind` (`archive` or `saved`), `id`, saved `generation`, optional private `spec` |
| `DR:TUNE_REPLAY_GET_RPC` | `token` from the replay request |

Lists include metadata rows and a next cursor with `source_time_ms` and
`id`. A saved capture indexed at a different generation returns
`expired`. Replays return `pending` while running and `ok` with the result
when complete. Recalculation uses a copy of the specified settings. Replay
exports carry the archive identity and provenance, and report per-turn beam
fraction as unavailable.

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
