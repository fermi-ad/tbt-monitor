# Injection transient study

Run the two-plane injection analysis on verified Delivery Ring captures. Each capture has a unique `target_ms`. Settings are joined to that identity before computing trusted BPMs, ensemble medians or phase-model parameters. The historical panel name is optional acquisition metadata. Every capture supplies both horizontal and vertical measurements.

## Run a study

From the repository root, use Python 3.10 or newer with NumPy, pandas, SciPy and the `zstd` executable on PATH.

```sh
python3 -m venv .venv
.venv/bin/python -m pip install -r scripts/injection_study/requirements.txt
.venv/bin/python scripts/injection_study/analyze.py \
  --inventory /data/study/inventory.json \
  --optics /data/study/FunctionsAtBPMs.dat \
  --settings /data/study/shot-settings.csv \
  --source /data/captures \
  --output /data/results/injection-run-01 \
  --workers 4
```

Use a new or empty output directory. The command publishes `study.json` and the result directory together after all requested settings finish. For archive bundles, repeat `--source` for each uncompressed outer TAR containing the individual packages and receipts. Use `--synthetic` to include the four seeded synthetic recovery scenarios for each setting. The synthetic validation uses twenty generated shots per scenario and reports each judged check in `synthetic_recovery.csv`.

## Inputs

* **Inventory** is a JSON array with one record per archive. Required fields are integer `target_ms`, `file` equal to `spill_<target_ms>.tar.zst`, `sha256` and `manifest_sha256`. Optional `in_window: false` excludes a record. Optional `panel` (or the older `plane` field) labels an acquisition period. The loader verifies the compressed package and manifest against the inventory and verified receipt, and every float32 position payload against the manifest. It requires passed beam evidence on nonsynthetic captures.
* **Sources** are local archive directories, including date subdirectories, or uncompressed tar bundles. Each selected archive needs its sibling `.receipt.json`. The replay only reads the sources.
* **Optics** is the whitespace-delimited FunctionsAtBPMs table. Each row contains the index, element name, s, horizontal beta and alpha, vertical beta and alpha, horizontal dispersion and derivative, vertical dispersion and derivative, and horizontal/vertical phase in turns. Lengths are cm. Include the `iBPH...` and `iBPV...` entries for the capture layout and the ring `END` row.
* **Settings** is a CSV with one row per selected capture. Include the actual setting/readbacks in additional columns as needed. Values are carried through in each result directory's `settings.csv`. Use different setting labels for baseline and baseline return if they should have separate fits.

```csv
target_ms,setting,readback,units
1800000000000,baseline,0,us
1800000015000,timing-offset,50,us
```

## Numerical products

| File | Contents |
| --- | --- |
| `study.json` | Input and code hashes, software versions, settings, capture counts, support policy and relative result directories |
| `alignment.csv`, `noise.csv`, `trusted_bpms.csv`, `trusted.json` | Lattice phase and lag tests per BPM, late-block noise and drift, per-shot house slips and excluded channels |
| `offsets.csv`, `offset_matrix.npz` | 32-turn block constants, horizontal dispersion fit, orbit residuals, late references and masks |
| `spectral_dense.csv`, `phase_tune.csv`, `phasor.npz`, `shots.csv` | Dense 64/128-turn spectra, 32/64-turn phase-window estimates, complex per-turn signal, channel counts and flags |
| `ensemble_curves.csv`, `plane_ratio.csv`, `shot_steps.csv` | Quartiles, center-turn support, paired same-shot plane ratios and per-shot tune/offset/orbit changes |
| `orbit_modes.csv`, `regressions.csv`, `stage1_summary.json` | Spatial modes, single-kick fits, bootstrap and shuffled regressions, tune steps, rise times and reference drift |
| `phase_model_shots.csv`, `phase_model_curves.csv`, `phase_model_summary.json` | Weighted spline and delayed-settling phase fits, ensemble models, bootstrap uncertainty and periodic-term test |
| `synthetic_recovery.csv`, `synthetic_curves.csv`, `synthetic_summary.json` | Optional seeded truth/recovery tests, acceptance and failed checks |

For a single setting, numerical files are next to `study.json`. With several settings, look up the directory of each label in `study.json`. The numerical CSVs can be read directly by plotting tools. In `ensemble_curves.csv`, `center_turn_1` is one-based, `n` counts accepted values, `n_shots` is the setting size and `supported` identifies centers that meet the ensemble cutoff. Independent horizontal and vertical fits are labeled `H` and `V`. Same-capture quantities use `HV`.

The first stored sample is turn 1. Dense spectral windows use turns 2–2,049. Phase fits use turns 2–1,025. The late orbit and noise reference uses turns 10,001–12,048 and the reference drift check uses turns 20,001–22,048. Absent channels and unavailable windows are masked. The nominal raw position scale is 70.9 mm per unit. Fit and spectral quality criteria apply before ensemble aggregation.

The default Stage 1 ensemble threshold is one quarter of the shots, rounded up, bounded between 3 and 30. This requires eight accepted shots for a 30-shot setting and preserves the original threshold of 30 for the 266-shot reference. Specify `--min-support N` to set a different threshold. The phase-model fit uses the same minimum for spectral centers and requires at least three eighths of the shots (rounded up) for phase centers, with the spectral threshold as its lower bound. Blank CSV numbers and JSON `null` denote unavailable estimates. `status_by_plane` reports whether there is support for each plane's tune step. `--bootstrap` sets the number of phase-model bootstrap samples, with a default of 200.

Run the fixture tests from the repository root with `python3 -m unittest discover -s scripts/injection_study`.

## Reference replay

The November 21, 2026 replay includes 266 selected shots, 135 from the horizontal acquisition period and 131 from the vertical. Comparing both planes of every verified package with the reference tables reproduced 55 trusted BPMs per plane, three House 6 slips, 34,048 offset blocks, 130,872 dense spectral windows and 65,968 phase windows. The ensemble tune steps were +0.008876335 horizontally and −0.007319416 vertically. The shot-step, orbit-mode and two phase-model CSVs matched the historical outputs byte for byte, including the delayed-settling time constants of 372.05 and 414.22 turns.

Using only the first 30 selected shots as one setting gave +0.008859832 and −0.007189532. The delayed-settling fits used 30 shots per plane, with time constants of 367.48 and 417.21 turns. The standard-layout synthetic recovery passed 138 of 138 judged checks.
