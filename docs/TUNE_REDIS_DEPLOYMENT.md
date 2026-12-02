# Deploy Delivery Ring tune state in Redis

The durable tune store runs on `drbpm1` at `127.0.0.1:6392`. The existing
publication Redis on `6391` still serves the IOC PVs. The existing history
process keeps its `127.0.0.1:50073` listener and the IOC keeps its PVA names and
configuration. Writer and reader credentials are used only on `drbpm1`.

The permanent position archive has separate capture and offload services. Read
the [archive runbook](CONTINUOUS_ARCHIVE.md) and its deployed handoff before
making live changes. Record the archive containers' image IDs, restart counts,
health, last accepted event, durable cursors, source errors and history-gap
flags, and pending transfers. Compare the same fields after the tune cutover.
The position archive retains original position buffers and compact intensity
evidence. Numeric intensity in the tune store comes from verified original
paired samples.

## Prepare an isolated instance

Confirm the actual Compose project names, files, working directories, image
digests, state volume, and bind mounts from the live tune processor, query
sidecar and seeder. Inspect the loopback ports and memory, storage and I/O
headroom. Retain the original Compose instructions and tested image references
for rollback. Use digest-qualified release images.

Provision a separate Redis data directory owned by the numeric service account
on the server's existing `/home` filesystem. Keep it separate from
`/home/derekste/out/delivery-ring-captures` and the existing tune state volume.
Check the mount with `findmnt -T` and verify ownership and permissions before
starting. Set these variables in a release environment file. Choose a different
data directory, credential directory and port such as `16392` for the pilot.

```dotenv
TUNE_STATE_REDIS_DATA_DIR=/home/service-owned/tune-redis/data
TUNE_STATE_REDIS_CREDENTIALS=/home/service-owned/tune-redis/credentials
TUNE_STATE_REDIS_UID=1000
TUNE_STATE_REDIS_GID=1000
TUNE_STATE_REDIS_PORT=6392
TUNE_STATE_REDIS_MAXMEMORY=6gb
TUNE_STATE_REDIS_MEM_LIMIT=14g
```

Use the actual provisioned directory and IDs. Generate one fresh credential set
from the release checkout. The command requires a new directory and does not
print passwords. Keep its `0700` parent private, and bind only the one required
credential file into each client. The `0444` files let containers with their own
service UIDs read the mounted file. Store the contents outside version control.

```sh
python3 deploy/tune-state-credentials.py "$TUNE_STATE_REDIS_CREDENTIALS" \
  --port "$TUNE_STATE_REDIS_PORT"
docker compose -p deliveryring-tune-state-pilot --env-file "$RELEASE_ENV" \
  -f deploy/tune-state-compose.yml config -q
docker compose -p deliveryring-tune-state-pilot --env-file "$RELEASE_ENV" \
  -f deploy/tune-state-compose.yml up -d state-redis
```

Redis 8 uses append-only persistence with `appendfsync always` and `noeviction`.
A 120-BPM, 30,000-turn shot with complete position and intensity uses about
28.8 MB before compression. The 128 complete saved shots use about 3.43 GiB
before results, indexes, recent orbit, retention overlap and allocator overhead.
The processor caps committed waveform storage at 4 GiB independently of the
saved result-size limits.
Check that the candidate stays within the memory cap during writes and that
the cgroup and host can absorb the peak copy-on-write pages during an AOF
rewrite. Keep enough disk space for both AOF generations and the existing
archive reserve. Treat the 6 GiB and 14 GiB limits as starting values to verify
against the actual fleet sample lengths and ingress rate.

With the isolated instance, replay an ingest workload long enough to reach the
96 accepted and 32 other capture limits, including both result-size limits.
Use different acquisitions so waveform reuse within a shot does not understate
storage. Verify that a repeated generation can share the waveform storage, that
additional captures evict only the oldest records of their class, and that an
oversize or failed save is visible. Track Redis `INFO memory` and `INFO
persistence`, host free space, container RSS and processor latency during an
automatic AOF rewrite. Restart only the pilot Redis after acknowledged writes
and verify the accepted revision, recent queries, saved records and successful
refit again. Use the `tune-health` credential to read Redis health and statistics.

## Import and compare

Use a consistent copy of the existing tune `/state`, including its legacy
specification, receipts, recent SQLite database and saved results. A read-only
copy of a live SQLite file can omit committed WAL content, so use a coordinated
snapshot or SQLite backup, or copy it with the two history writers paused.
Leave the original state volume attached to its existing services. For a
fixture-only pilot, use a separately verified snapshot. Run the candidate image
as an account with read access to the snapshot and credential file.

```sh
docker run --rm --network host --read-only --cap-drop ALL \
  --security-opt no-new-privileges --user "$(id -u):$(id -g)" \
  --mount type=bind,src="$TUNE_SNAPSHOT",dst=/legacy,readonly \
  --mount type=bind,src="$TUNE_STATE_REDIS_CREDENTIALS/writer.url",dst=/run/secrets/tune-state.redis-url,readonly \
  --env TBT_TUNE_STATE_REDIS_URL_FILE=/run/secrets/tune-state.redis-url \
  "$TUNE_PROCESSOR_IMAGE" redis-import --state-dir /legacy
```

Run the candidate `tbt-processor history-serve --listen 127.0.0.1:50074`
with the pilot `reader.url` mounted and selected through
`TBT_TUNE_STATE_REDIS_URL_FILE`, with the existing archive settings if testing
archive parity. Query both readers with the same inputs and compare stable
reply fields by shot identity. Compare the saved result bytes and accepted
revision, recent turn-range projections at 2–465 and 2–1,000, a custom slice,
orbit BPM names and sample counts, fit-coverage and quality flags, and
legacy replay status. Datastore generation or revision tokens may differ.
Display imported results as recorded-only where exact raw waveform identity
cannot be verified. Exercise the Redis refit on a capture with original
waveforms. Change its private intensity threshold and verify the resulting
quality classification and unchanged shared revision.

Send these objects as `request_json` through the same RPC names. Existing
requests continue to return the [version 1 formats](TUNE_HISTORY.md#pva-interface).

| RPC | Additional request | Check |
| --- | --- | --- |
| `DR:TUNE_CAPTURE_GET_RPC` | `{"version":1,"id":"…","generation":1,"orbit":{"start":2,"end":1000}}` | Range response includes the original capture and orbit projection. The waveform status distinguishes complete pairs, partial coverage and recorded-only results. |
| `DR:TUNE_REPLAY_REQUEST_RPC` | `{"version":1,"kind":"saved","source":"redis","id":"…","generation":1,"orbit":{"start":2,"end":1000}}` | Copies the recorded spec and starts a refit of the selected generation. |
| `DR:TUNE_REPLAY_GET_RPC` | `{"version":1,"token":"…"}` | Returns the job state and, when done, `retained_waveform_replay` with the fit and orbit. |

For the threshold qualification, put a copy of the selected capture's
`effective_spec` in the replay request's `spec` field and change only
`quality.beam_threshold_override`. Compare with the recorded-spec refit and
read the shared `DR:BPM:TUNE:SPEC` revision again.

## Cut over the tune services

Once the isolated store passes sizing, persistence and response parity, start
the production `state-redis` service in its dedicated Compose project. Verify
`6392` listens on loopback only, the correctly owned data directory is mounted,
and the Redis health check passes. Use fresh production credentials.

Pause the `tune-processor` and `recent-seed` services by their existing Compose
projects and take the final consistent snapshot. The IOC continues to publish
its last values during the brief writer interruption. Import the final state
into production Redis before enabling its first writer. Keep the snapshot and
original volume available. Check the imported revision and a representative
recent and saved reply on the isolated listener against that final snapshot.

Use `deploy/tune-state-processor.yml` as the final overlay on the authoritative
fleet tune Compose file, retaining the original project directory and name.
Use `deploy/tune-state-history.yml` after `deploy/tune-history-compose.yml`
and `deploy/recent-injections-seed.yml` with the existing history project name.
Pass the release environment and digest-qualified candidate processor image to
each project. Run `docker compose config -q` on each resulting stack before
applying. Recreate only `tune-processor`, then only `history` and `recent-seed`
with `up -d --no-deps` and explicit service names. Keep the private pilot outside
the production ports. The existing IOC process and `6391` publication service
stay in place.

Check that the live processor heartbeat advances and that the accepted spec
revision, four historical RPC endpoints, current orbit and capture provenance
read through the IOC. Confirm archive health and cursors against the earlier
snapshot, and account for any acquisition gaps. Use direct PVA from CLX29 with
`EPICS_PVA_NAME_SERVERS=10.200.12.21:5075`, `EPICS_PVA_AUTO_ADDR_LIST=NO` and
an empty `EPICS_PVA_ADDR_LIST`.

Run the pinned `tune-tui` launcher in the user's Ghostty session. Check live
reconnect, saved replay and refit, range presets and a custom range, all named
BPM slots, and the home usage difference before and after a cold image pull.
On the known fixtures verify the early archive gaps, the six late vertical
fits at 1:52 p.m. Central, and the late vertical rejects at 2:05 p.m. Central.
Distribute the launcher only after these checks pass.

## Roll back

Pause the candidate processor and seeder. Export the durable accepted spec,
receipts, generation, and available current input and result to the legacy
processor state with the candidate `redis-export --state-dir` command. Use the
reader credential, a writable mount of the existing tune state volume, and the
processor UID. Keep a copy of the original files and verify the exported
revision matches Redis and the last accepted publication. Use the original
digest pins and Compose files
without the Redis overlays. Recreate only the old tune processor, history and
seeder. Verify the accepted revision, heartbeat, saved queries and independent
archive baseline again. Keep the durable Redis data and failed-candidate logs
available for diagnosis. Roll back the Ghostty launcher independently by
restoring its previous image pin.
