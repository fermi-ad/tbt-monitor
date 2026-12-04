# Continuous Delivery Ring position archive

The continuous collector preserves qualified beam acquisitions independently of
TUNE analysis. It runs without a count or calendar limit, resumes durable
source cursors after a restart, and saves both complete events and explicitly
labeled partial events. It never writes to the acquisition Redis services or
changes digitizer settings.

Each accepted event keeps the original position buffers. The collector reads
raw intensity to qualify beam presence. The manifest retains the gate version,
supporting channels and turn window, thresholds, matched intensity stream IDs
and hashes, test-mode provenance, and missing-source reasons.

The `intensity_prefix_turns` policy defaults to `0`. Set it to `1000` to write
schema 2 with separate `intensity_prefixes/*.bin` members. For a verified
pair the member contains the original little-endian float32 bytes for up
to 1,000 samples. The descriptor binds it to its position and intensity Redis
IDs, capture-time threshold, original intensity SHA-256 and retained member
SHA-256. Zero-based, end-exclusive bounds in the manifest correspond to
one-based stored turns in the viewer. The inventory labels short, missing, and
invalid evidence. Both archive formats can carry the compact threshold mask.

## Beam and quality decisions

The initial gate requires a fixed H/V pair on each of three digitizers in three
different houses. Their raw intensity must jointly exceed each source's
threshold on at least 487 turns in a common 512-turn window. The producer's
strict `>` comparison is used. The admission search covers the qualified
prefix, initially the first `min(actual_length, 50000)` turns.

The optional manifest field `early_intensity_evidence` has its own version,
`raw-intensity-threshold-mask-v1`. Each source record identifies the exact
position and intensity Redis ID, the capture-time threshold and the number of
measured turns. Its `above_threshold_hex` encodes one bit per sample in
lowercase hexadecimal. Bit 0 of byte 0 is stored turn 1. Unused high bits of
the last byte are zero. An optional `nonfinite_hex` mask marks unavailable
samples when the admission search ends before the early-turn range.

The verified manifest binds each mask to the original intensity SHA256.
Replay checks the captured position, intensity key, endpoint, exact Redis ID,
length, threshold and recorded mode histories. Orbit requires a finite
position and an above-threshold bit for the selected BPM and turn.
A tune window requires a fully measured finite
intensity interval with at least 95% of its samples strictly above the BPM's
threshold, in addition to the usual position, optics and fit-quality checks.
The fixed 512-turn admission decision and the early-turn masks can describe
different parts of the same acquisition. For archives predating the masks,
the original admission record supplies only its one 512-turn interval.
To reconstruct per-BPM masks for an older archive, replay requires original
intensity samples matching the archived source, Redis ID, sample count and
digest.

The checked-in `config/archive-policy.json` starts with
`retention_enabled: false`: it makes durable decisions without retaining raw
waveforms. The deployed policy uses `retention_enabled: true` after the signal
gate, mode checks, recovery tests, and receiver verification pass. Policy and
source-inventory hashes are recorded in every accepted event.

The gate also requires acquisition-time global test mode off and known zero
DSP test-mode readbacks bracketing the recording. The global switch is a
state-on-change stream: an old unchanged zero is valid retained state rather
than a failed heartbeat. Missing mode history, stale board readbacks,
mismatched intensity IDs, invalid payloads, and insufficient support cannot
qualify an event. Unknown channels are excluded and listed; a partial event is
accepted only when its remaining evidence meets the complete beam rule.
Position collection settles initially for 250 ms and retries missing arrivals
for up to two seconds. Channels arriving after an event has been committed do
not rewrite its immutable partial archive.

This conservative gate rejects isolated noise peaks and can reject weak or
very brief beam. Tune measurability is not an archive requirement. Accepted
events keep their full original position buffers, including samples outside
the beam-supported window. Analysis must respect the recorded usable horizon
and quality metadata, particularly for older long-buffer datasets with invalid
tails.

## Services and files

The deployment has two separate non-root services:

- `deliveryring-capture` reads source streams and commits immutable archives.
- `deliveryring-archive-offload` transfers committed archives and removes a
  local staging copy only after durable remote verification.

Both use a digest-pinned `Dockerfile.collector` image and `restart:
unless-stopped`. Docker must be enabled at boot. The services use the existing
host network and add no listening ports. Container logs rotate at 10 MiB with
three retained files.

The deployed collection root on `drbpm1` is
`/home/derekste/out/delivery-ring-captures`:

| Relative path | Purpose |
| --- | --- |
| `deploy/tune_sources.json` | Snapshotted authoritative native source inventory |
| `deploy/archive-policy.json` | Versioned beam and collection policy |
| `deploy/archive-compose.yml` | Service definitions |
| `deploy/archive.env` | Image digest, collection root, UID/GID, and destination account |
| `state/catalog.sqlite` | Durable event identities, cursors, and transfer receipts |
| `state/status.json` | Collector progress and diagnostic state |
| `state/offload_status.json` | Independent offloader heartbeat and transfer state |
| `spool/YYYY/MM/DD/spill_<target_ms>.tar.zst` | Locally committed archives awaiting verified offload |
| `ssh/id_ed25519` | Dedicated transfer private key; keep private and outside repositories |
| `ssh/known_hosts` | Pinned Spark host keys |

The archive destination is
`spark:/home/derekste/data/delivery-ring-captures`, sharded by UTC acquisition
date. Each `.tar.zst` contains `manifest.json` followed by the original position
payload files. The receiver writes a neighboring `.receipt.json` containing
the archive SHA256, manifest SHA256, byte length, completeness status, and
verification time.

## Unattended SSH setup

Use a dedicated key for this collection. Its public key on Spark must be
restricted to the receiver, with forwarding, PTY, and arbitrary commands
disabled. Keep other authorized keys intact. A typical entry is:

```text
restrict,from="<observed-drbpm1-address>",command="/home/derekste/.local/libexec/deliveryring-archive-receiver" ssh-ed25519 <archive-public-key> deliveryring-archive
```

The fixed receiver wrapper invokes the installed `archive_transfer.py` with:

```bash
python3 /home/derekste/.local/libexec/archive_transfer.py receive \
  --root /home/derekste/data/delivery-ring-captures
```

The receiver ignores `SSH_ORIGINAL_COMMAND`; the archive root comes only from
that fixed wrapper. It requires Python 3 and the `zstd` executable, so no
architecture-specific binary is needed on Spark.

The sender forces public-key authentication, disables Kerberos authentication
and Kerberos key exchange, disables use of an SSH agent or shared connection,
ignores user SSH configuration, uses the direct IPv4 route, and requires pinned
host keys. Check this exact configuration before enabling
offload: a successful existing multiplexed session or a login using
`gssapi-keyex` does not establish unattended key-only access.

## Deployment and status

The environment file contains project paths and a concrete image digest:

```dotenv
ARCHIVE_ROOT=/home/derekste/out/delivery-ring-captures
ARCHIVE_UID=1000
ARCHIVE_GID=1000
ARCHIVE_HOST=derekste@spark.fnal.gov
COLLECTOR_IMAGE=adregistry.fnal.gov/instrumentation/tbt-collector:<version>@sha256:<digest>
```

Create and verify the owned directories and configuration files before running
Compose. Validate and start only the two archive services:

```bash
docker compose --env-file "$ARCHIVE_ROOT/deploy/archive.env" \
  -f "$ARCHIVE_ROOT/deploy/archive-compose.yml" config
docker compose --env-file "$ARCHIVE_ROOT/deploy/archive.env" \
  -f "$ARCHIVE_ROOT/deploy/archive-compose.yml" up -d
```

Inspect collection and offload independently:

```bash
docker exec deliveryring-capture tbt-collector status --state-dir /state
docker exec deliveryring-capture tbt-collector list --state-dir /state --limit 20
cat "$ARCHIVE_ROOT/state/offload_status.json"
docker logs --tail 30 deliveryring-capture
docker logs --tail 30 deliveryring-archive-offload
```

Collector status distinguishes healthy waiting, rejected beam evidence, source
failures, backlog, history loss, and local storage pressure. Offload status
reports its own heartbeat, pending count and bytes, last verified event,
remote capacity, and transfer failures. A fresh offloader heartbeat establishes
that its worker is alive; inspect its state and error fields to distinguish a
working transfer from a receiver or storage problem.

Health commands are:

```bash
docker exec deliveryring-capture tbt-collector healthcheck --state-dir /state
docker exec deliveryring-archive-offload python3 /app/archive_transfer.py \
  ship-healthcheck --state-dir /state
```

Stopping or restarting either archive service preserves its state and existing
data. Preserve the source inventory, policy, SQLite state, dedicated key, and
host-key pins with the deployment record. A rollback stops these two services
and retains the state, spool, and permanent archive.

## Verification and retrieval

The offloader uploads to a temporary file, checks the compressed SHA256,
streams and verifies the tar members and payload SHA256 values, synchronizes
the remote archive, and writes its verification receipt. A local receipt is
committed in SQLite before the corresponding spool file is removed. Retries
after a lost SSH reply reconcile the same immutable event. An existing event
with different content is a conflict and is never overwritten.

The receiver validates the supporting channel set, source locations, thresholds,
512-turn bounds and minimum joint support in addition to the beam decision.
It has a 120-second overall request deadline covering the header, upload,
decompression, verification and commit. Its writer lock is nonblocking, so a
stalled request cannot queue other callers indefinitely. Interrupted uploads
are reclaimed under that lock before the receiver checks its space reserve.

On a host with `tbt-collector`, verify or export a selected archive:

```bash
tbt-collector verify --archive /path/to/spill_<target_ms>.tar.zst
tbt-collector export --archive /path/to/spill_<target_ms>.tar.zst \
  --out-dir /path/to/study-input
```

The exported bundle uses the captured-spill manifest and raw `.bin`
payload format. Its `streams` inventory describes position. Schema 2 keeps
numeric intensity in its separate prefix inventory and directory. If an archive has already moved to
Spark, use its catalog `remote_path` or verification receipt to select and
transfer that single packaged archive to the analysis host. Preserve its
recorded checksum and source acquisition time.

## Capacity and interruptions

At 30,000 samples on all 120 streams, position payloads are approximately
14.4 MB per event: 83 GB/day at 15-second cadence or 249 GB/day at five-second
cadence before compression, when every event qualifies. Actual storage grows
only for accepted beam events. Noise-like float32 traces compress only modestly.
The numeric prefixes add at most 480,000 raw bytes per accepted event.
At maximum coverage their 120 members take 552,960 bytes with tar headers
and padding, plus the manifest change, before compression.

## Enabling numeric intensity

Qualify both formats in an isolated root. At the observed acquisition cadence,
compare collector peak RSS and commit times, compressed size, pending spool
bytes and age, and receiver verify time. Confirm that catch-up and offload
keep pace, with no new cursor gaps or reserve alarms.

After rollout approval, install schema-2 readers on Spark and in the local
offload/replay paths first. Bring up the compatible collector with
`intensity_prefix_turns: 0`, then enable `1000` on the collector only. Check
the first verified receipt from Spark, including actual position byte counts
and the prefix inventory, before widening the pilot.

Use a collector-only copy of the policy when other services still mount the
shared beam policy. Add the intensity retention setting to that copy and point
only the collector at it. Match the remaining values to the shared policy.

To roll back numeric writes, return the collector's setting to `0` on the
compatible version. Keep the compatible readers for existing schema-2
spool files and archives. Carry forward the catalog, durable cursors,
and receipts.

The collector reserves the greater of 20 GiB or 10% of its filesystem; the
Spark receiver reserves the greater of 100 GiB or 10%. Local spool files are
freed after verified offload. Permanent Spark archives are never automatically
pruned. Receiver pressure leaves local archives pending; local pressure pauses
new commits visibly until capacity is available. Additional long-term storage
will be needed if beam data outgrows the current capacity.

Catch-up is limited by the shortest retained position, intensity, and mode
history. A 100-entry position stream holds only about eight minutes at
five-second cadence. Prolonged outages can therefore lose unarchived source
history even though already archived data remains intact. The collector
reports the affected ranges; it must not invent an exact lost count from
noncontiguous Redis IDs.

## Focused validation

```bash
python3 scripts/test_archive_transfer.py
cargo test --locked --lib archive -- --nocapture
cargo build --locked --bin tbt-collector
python3 scripts/test_archive_collector.py
```

The transfer tests use real zstd/tar streams in isolated temporary directories.
They cover complete and partial events, corrupt and truncated data, unknown or
synthetic beam decisions, path traversal and links, storage reserves,
non-overwrite conflicts, interrupted commits, receipt recovery, cleanup after
a crash, bounded streaming transport, and transfer deadlines. Live rollout
also qualifies the beam rule against the verified prefix of retained beam
studies and no-beam/test-mode cases, measures five-second capture throughput,
and verifies the first accepted live event on Spark.
