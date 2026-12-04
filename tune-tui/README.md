# Delivery Ring console in Ghostty

On CLX, place `scripts/launch-tune-tui` and `scripts/tune-tui.image` in the
same directory and run `./launch-tune-tui` in Ghostty. The launcher pulls the
pinned image into CLX scratch. The console opens the original Delivery Ring
page and connects directly to the IOC at `10.200.12.21:5075`. It uses the
BPM Hub renderer, including Kitty graphics and pixel mouse support in
Ghostty. The IOC applies its existing permissions to all setting changes.

## Original controls

- Click **TUNE** and **Recent injections** to open the rolling plot. Click
  **Tune/turn** and **2–1000**, or use **2** and **k** inside that view.
  Click **N** or press **n** to edit the history depth. **Live** or **End**
  resumes the newest shot after holding a selection. **Custom** accepts an
  inclusive range or a single turn.
- In **Tune/turn** at **2–1000**, green traces have all 37 fits in both
  planes. **Both 37/37** (**g**) cycles through those shots. **V ≥31/37**
  (**v**) cycles through shots that meet the vertical cutoff, including both-plane
  matches. **V min** (**Shift+V**) sets a personal cutoff from 1 to 37 accepted
  fits. **Ctrl+S** saves it with your display defaults in the IOC-connected
  viewer. The buttons count matches in the displayed history.
- In the same view, select **Archived fits** (**a**) to start at the newest
  **Beam verified** fit meeting your vertical cutoff. Choose **Position only**
  or press **i** to see exploratory fits for the same archive using position
  waveforms, with beam status unverified. **g** and **v** find the next older
  archive matching their respective filters in the active mode. The selected
  archive shows its H and V fit counts and recorded reasons. In **Beam
  verified**, **Refit** (**r**) takes a private beam threshold in raw counts
  when retained numeric intensity is available, and **Indexed** (**o**)
  restores the reference fit. **Live** or **End** returns to your previous
  rolling selection. The IOC history service supplies the archived fits.
- **Overview** retains the orbit source and event selectors, ghosts and
  depth, references, and delta plots. Scroll over a plot to zoom, drag to
  pan, and click the BPM or axis to inspect or edit the display range.
- **TBT**, **3D**, **History**, **Replay**, **Settings**, **Copy**, and
  **Export** use the Delivery Ring page's original workflow. Exports and
  orbit reference files are kept in the launcher's CLX scratch exports
  directory. **?** opens the page help.
- Run `./launch-tune-tui --tune-1000` to open directly on the extended tune
  plot. Add `--read-only` to refuse live setting changes for that session.

## Build and replay locally

Build the standalone package with EPICS Base and PVXS installed. Set
`EPICS_BASE`, `EPICS_PVXS`, and `EPICS_HOST_ARCH` to their build paths.
If PVXS uses a separately installed libevent, set `EPICS_PVXS_LIBEVENT`
to its installation prefix.

```sh
cargo build --locked --manifest-path tune-tui/Cargo.toml
tune-tui/target/debug/tune-tui --ioc 127.0.0.1:5075 --tune-1000
```

The local replay entry point uses `--recent-replay STATE_DIR` and
`--processor PATH` to display a recording with the original recent-injection
plots. Add `--tune-1000` to start on turns 2–1,000.

Read-only diagnostics are available through `--once --screen live|saved|orbit|spec`.
They use `pvxcall` and `pvxget` from `PATH`, with optional
`TUNE_TUI_PVXCALL` and `TUNE_TUI_PVXGET` path overrides. A selected
generation's exact waveform refit requires the IOC to advertise retained
waveforms. The original position archive replay is available from the
TUNE page through the existing IOC.
