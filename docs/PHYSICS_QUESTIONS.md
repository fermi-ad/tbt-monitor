# Delivery Ring physics questions

Record each logical change under a dated question. Include the observable,
the reason it requires the change, a reproducible comparison or failure case,
the result when available, and the limit on its interpretation. A follow-up
entry should identify what new evidence changed the answer. Link the entry in
the pull request. The [design decisions](DESIGN_DECISIONS.md) document the
implementation tradeoffs.

## 2026-12-01 — How much does the coherent tune move on one injection?

Measure the signed fractional tune change separately in H and V between two
128-turn windows, turns 2–129 and 338–465 inclusive. Turn 1 denotes the first
stored sample. Report late minus early in both planes. The second window
captures the rise while both planes still have appreciable coherent motion.
The older D44 vertical drift uses the opposite sign and different windows.

On November 21 the short-window spectral checks alone accepted 266 H and
264 V pairs out of 266 recorded shots. Their median changes were +0.00748
and −0.00650. Truncating each reference acquisition at each measurement
endpoint checks that an early result uses only samples already received.
The two identified D44 reference shots supply eight separate legacy scalar
checks. The independent-day comparison must preserve the frozen windows
and count all rejected shots. Neither turn number is a calibrated injection
timestamp.

## 2026-12-01 — Is the observed line consistent with betatron motion?

A common electronic tone can pass a frequency-agreement check across many
digitizers. Compare the fitted complex BPM amplitudes with the lattice
phase and beta functions in each window. Require at least 20 participating
BPMs, normalized overlap of at least 0.80, and an advantage of at least
0.10 over the conjugate pattern. Record the optics identity, raw candidate,
participation, and rejection reason. Live beam evidence and the position-only
archive evidence must be identifiable independently.

In the frozen November 21 replay the spectral and spatial checks together
accepted 250 H and 205 V pairs. With 50 generated windows per plane, the
initial spatial check rejected every common-phase pickup and accepted
every generated lattice-pattern signal. It also rejected independent noise.
The independent replay on the first 128 archived captures by time on
November 30 accepted 61 H and 65 V pairs. Their median changes were
+0.00909 and −0.00722. Spectral checks alone would have accepted 122 H and
117 V pairs. Two hosts processed disjoint halves of that sample. The Rust
and independent numerical implementations agreed on all 512 window
decisions. These fractions use archived captures as the denominator.
The vertical acceptance loss and coherent pickup in real equipment are
commissioning questions. A fitted phase trajectory using later turns is an
offline cross-check. A mechanism assignment requires synchronized machine
readbacks, study-day optics and a controlled response.

## 2026-12-01 — Which injections produce a usable reading before the next one?

Count injection opportunities from an independent qualified clock source.
Associate waveform identities, measurement revisions, and display observations
with each pulse. Preserve distinct outcomes for an absent capture, a measured
absence of beam, a rejected spectral candidate, a clock gap, and missing
display evidence. A late reference observation belongs to the original pulse.
The motivation for a fast result separate from the longer FFT is the interval
available for a decision before the next injection.

The November 21 clock and capture records provide 268 reference events,
266 captured pulses and two missing captures. Their observed association
offset was 253–255 ms on that date. A new operating mode needs its own
association check. Record acquisition time, publication time and the first
observed client render with their clock sources. Report coverage by plane,
median and 95th-percentile latency, misses and unknowns over 100 consecutive
expected injections. Historical replay establishes algorithm and matching
behavior. Fresh beam and a visible client establish operational performance.

The December 1 shadow run covered 100 consecutive expected first-injection
cycles. Independent timing, machine-mode and kicker records qualified all 100
opportunities. The collector accepted 30 beam captures and found no beam on
70 cycles. The processor published a status before the next cycle on all 100.
H supplied 17 usable tune changes and V supplied four. Clock-to-gateway
latency was 2.383 s at the median and 2.388 s at the 95th percentile. For the
48 W5 status frames with receipts, clock-to-frame latency was 2.447 s at the
median and 2.493 s at the 95th percentile. Numerical display receipts
confirmed six H and one V before the next cycle. Visibility of the other
usable results remains unmeasured. These figures describe this operating
interval and the clients that were actually observing it.

## 2026-12-01 — Does the transient repeat under another machine setting?

Run the same alignment, spectral, phase, orbit, and momentum analyses using
an explicit capture inventory, optics version, and per-shot settings. Keep
original pulse identities when grouping results. A 30-shot setting should
return either a measured quantity with its support or an explicit reason the
sample is insufficient. Compare the original November 21 run and a smaller
setting before using the runner for a beam study. The fitted mechanism needs
study-day chromaticities, sextupole strengths, full lattice functions and
time-referenced injection waveforms. Record their units, timestamps and source
with the associated setting.

## 2026-12-01 — How repeatable are the tune and orbit from one injection to the next?

Use the same recent beam-confirmed injections for each observable. Keep a
shot in chronological order if either tune fit fails. Its measured orbit
can still show what changed around the ring. A later trajectory or repeated
analysis belongs with its original shot.

Compare the orbit at one stored turn with the mean over turns 2–129 and
338–465. Each BPM measures a signed beam-centroid position in millimetres.
The spread of those positions across shots measures centroid repeatability.
In the first 128 archived beam captures from November 30, calculate the
sample standard deviation across shots at each BPM with finite early data,
then take the median across BPMs in each plane. At turn 2 this gives 1.40 mm
horizontally and 1.42 mm vertically. Averaging over turns 2–129 gives
0.31 mm and 0.29 mm. These figures use archive-level beam qualification
and the calibration of 70.9 mm per raw unit recorded for this fleet.

For this cohort the signed tune-change trend should have 128 slots, with
61 accepted horizontal pairs and 65 accepted vertical pairs. VP204 has no
finite early orbit in the cohort. Keep its position in the ring order and
show a gap. Full-spill trajectories require a longer waveform than these
465-turn validation prefixes contain.

## 2026-12-01 — Where within injection does tune move?

The fixed change measurement compares a baseline with a later window through
the rise. Turn 2 skips the contaminated first stored sample. A contiguous
second 128-turn window would be turns 130–257, centered at 193.5, while
the November 21 median was still moving. The study placed 90% of the change
at approximately turn 433 horizontally and turn 375 vertically. The
original late fit is centred at 401.5, when both planes still have
appreciable coherent motion.

Use 128-turn fits with the same lattice and data-quality checks every 24
turns across the first 1,000 stored turns. Plot them at their centres.
The shared display range initially spans turns 2–512. For the shot-by-shot
comparison, choose the first and last complete windows in that range before
looking at each shot's quality. The endpoints are 2–129 and 362–489 at the
default setting. Shortening the range to 2–465 restores the original
comparison. Overlapping fits share samples, so the 24-turn step gives
display spacing and each estimate still has 128 turns of support.

Verify that the original two windows give the same accepted tune and gaps
as the fixed measurement. In a position-only archive, retain a gap for any
fit outside its recorded beam gate. The orbit calculation reports how many
qualified turns contributed because that evidence can also end inside the
requested range.
