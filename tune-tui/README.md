# Delivery Ring tune and orbit in Ghostty

On CLX, place `scripts/launch-tune-tui` and `scripts/tune-tui.image` in the
same directory and run `./launch-tune-tui` from Ghostty. The launcher pulls
the pinned image into your CLX scratch directory. The viewer opens on the
recent injection tune plot and reads the Delivery Ring IOC directly at
`10.200.12.21:5075`. It displays the accepted measurement spec. Shared
measurement settings are applied in BPM Hub.

## Controls

| Key | Action |
| --- | --- |
| F1 / F2 / F3 / F4 | Live injections, saved shots, current orbit, shared spec |
| 1 / 2 / 3 | Compare injections, plot tune by turn, plot orbit for the selected shot |
| s / k / r | Turns 2–465, turns 2–1,000, or enter a custom range |
| x / y / b | Horizontal, vertical, or both planes |
| ← / → | Select an injection, holding the recent history |
| p / n | Toggle hold or set recent history depth |
| [ / ] | Inspect a BPM by its physical slot |
| d | Switch from ΔQ to first and last Q on the live comparison plot |
| f | Switch early/full spill on the live plot, or refit/compare a saved shot |
| PgUp / PgDn | Page through saved shots |
| F5 | Refresh from the IOC |
| S | Save personal display defaults |
| q | Quit |

Turn ranges are inclusive. Tune plots use the complete 128-turn windows in
the requested range. Peak ΔQ keeps its sign relative to the first scheduled
fit. A missing fit leaves a gap in the curve. The summaries distinguish
missing coverage from quality rejections. Orbit uses the named beam order
and reports the number of valid turns when the IOC provides counts. HP201
and VP204 remain at their physical slots when either reading is missing.

The current Delivery Ring IOC serves recorded tune results in **Saved
shots** and range-specific orbit in the rolling **Live** view. A saved shot
shows **Recorded only** when the IOC has no retained waveforms for that
generation. Saved-shot orbit and private refits become available as the IOC
serves those data. Press **f** to refit a saved result with retained waveforms.
Launch with `--refit-threshold COUNTS` to use a different beam threshold for
that refit. Press **f** again after it completes to compare against the
recorded result. A refit never changes shared settings.

**S** writes the current screen, plot, planes, range, and depth to
`$XDG_CONFIG_HOME/tune-tui/preferences.json` or
`~/.config/tune-tui/preferences.json`. The CLX launcher mounts the preferences
directory and sets `TUNE_TUI_PREFS_FILE`.

## Local development

Build this package independently. The runtime needs EPICS PVXS's
`pvxcall` and `pvxget` in `PATH`. Their paths can also be supplied via
`TUNE_TUI_PVXCALL` and `TUNE_TUI_PVXGET`.

```sh
cargo build --locked --manifest-path tune-tui/Cargo.toml
tune-tui/target/debug/tune-tui --ioc 127.0.0.1:5075 --range 2-1000
```

Supply the isolated IOC host and port when using fixture data. Add
`--once` to print a JSON read, or `--snapshot 120x40` to print a terminal
frame. Use `--once --capture ID --generation N --refit` to verify a saved
waveform refit, optionally with `--refit-threshold COUNTS`.
