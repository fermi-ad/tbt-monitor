# Injection pulse ledger

The observer records multicast TCLK $90 event times and full Redis entry IDs, the exact-ID counter from the same event, collector decisions and injection result publications. Its SQLite transactions commit each input batch together with that stream's cursor. Redis inputs use read commands. The collector's catalog and spool are mounted read-only. On an accepted capture the observer copies the leading archive manifest's position and intensity identities while the file is still in the local spool. A missing manifest leaves the source association provisional. The ledger stores no waveform arrays.

## Start and inspect

Use the digest of the tested processor image with the ledger executable. Provide the collector's existing state and spool paths. The new named volume mounts at the image's UID 1000 home, which lets the unprivileged ledger process initialize a fresh database. Keep the named volume across deployments.

```sh
docker compose -f deploy/injection-ledger/compose.yml run --rm ledger check-storage --spool /spool
docker compose -f deploy/injection-ledger/compose.yml up -d ledger
docker exec deliveryring-injection-ledger tbt-injection-ledger status
```

Check `health` for each source's last contact and error. A missing adapter watchdog, counter jump, Redis restart, stream truncation, collector outage or observer restart creates a coverage gap. The ledger never inserts simulated pulses into a gap. Raw IDs may repeat after a reset. Source endpoint, stream key, epoch and full ID identify each recorded row. Counters count occurrences since the producer started and can reset.

## Qualify a study interval

An observed $90 is a clock landmark. Qualify the denominator for a bounded, elapsed interval only after checking independently which machine mode was active and measuring its $90-to-BPM timing. Record the evidence location and calibrated center and half-width.

```sh
docker exec deliveryring-injection-ledger tbt-injection-ledger attest-mode \
  --mode dr_injection --start-ms "$START" --end-ms "$END" \
  --offset-ms "$OFFSET" --tolerance-ms "$TOLERANCE" --evidence "$STUDY_RECORD"
```

The interval includes the start and excludes the end. A second pulse with the same event timestamp across Redis epochs retains both clock observations and makes the physical denominator unknown. A calibration applies only within that interval. An unqualified clock has no assigned capture or physical-miss verdict. Exact source IDs link a result to an archived capture when available. A timing match remains a candidate, and each matched position must have a compatible source timestamp. Both fit windows' contributing BPMs must carry exact paired live intensities and match positions archived from the same endpoint, key and entry ID before the report counts a valid plane.

The collector's complete-evidence no-beam gate rejection, unknown mode, missing source evidence, weak fitted tune, missing result and ambiguous association retain separate evidence. A captured shot with no attributable result has a missing-result status after the grace interval. An absent result alone cannot identify work that the producer superseded. Read the preserved envelopes for fit reasons and acquisition IDs.

## Measure client delivery

Enable the BPM Hub's commissioning receipt output on the participating client. Set `BPM_HUB_INJECTION_RECEIPTS` to an appendable local JSONL path and `BPM_HUB_INJECTION_CLIENT` to `w5-bpm-hub` or `web-bpm-hub`. Receipts record the first successful terminal-frame flush showing that publication. The list `visible_planes` identifies finite H or V readbacks actually drawn. Terminal delivery and browser pixel presentation are distinct observations. A generic frame receipt leaves per-plane visibility unknown.

An optional commissioning workstation with p4p can independently log PVA receipt times.

```sh
python3 deploy/injection-ledger/pva_receipts.py --client commissioning-pva --output pva.jsonl
```

Import a local client file into the observer through stdin. Re-imports keep the earliest receipt per client, stage, publication and visible plane. The machine clocks on the clock producer, BPM, processor and observing clients must share a verified UTC time base for cross-host latency qualification.

```sh
docker exec -i deliveryring-injection-ledger tbt-injection-ledger import-receipts /dev/stdin < client.jsonl
docker exec deliveryring-injection-ledger tbt-injection-ledger report --start-ms "$START" --count 100
```

The optional `--as-of-ms` cuts the event, publication and display timelines at the supplied UTC timestamp. The report uses the evidence currently stored, including later imports and retrospective machine-mode attestations.

The cohort starts at the first observed event on or after the requested timestamp. A fully measurable 100-pulse before-next test needs the following event as well. The report supplies counts, source-health gaps, per-shot candidates, per-plane first usable publication and visible times, nearest-rank p50/p95 and before-next fractions. `published` includes prompt status publications. `H_usable_rendered` and `V_usable_rendered` require a receipt for that exact usable revision and plane. Unknown intervals and missing observations remain explicit. The fixed 15-second comparison is supplemental to the actual next eligible event. Missing terminal receipts give an unknown render latency. A separate clock or a measured machine-mode record is needed to bound unobserved pulses in a clock-source outage.

## Reproduce and test

The historical replay accepts the original Muon6 logger CSV and an independently exported archive inventory. It applies the November 21 calibration of 254 ms with 25 ms tolerance and checks uniqueness in both directions. The historical control is 268 observed events, 266 unique archive candidates and two missing candidates. It contains no end-to-end display timing.

```sh
cargo run --locked --bin tbt-injection-ledger -- replay-nov21 --logger-csv "$LOGGER_CSV" --inventory-json "$ARCHIVE_INVENTORY"
cargo test --locked --bin tbt-injection-ledger
cargo build --locked --bin tbt-injection-ledger
python3 deploy/injection-ledger/test_observer.py --binary target/debug/tbt-injection-ledger
```

The last test uses the local redis-server and redis-cli binaries with a disposable Unix socket. It covers retained-data boundaries, missing and malformed entries, counter jumps and resets, process restarts, trimming and Redis restart with reused IDs.
