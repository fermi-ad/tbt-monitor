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
phase and beta functions in each window. The original method required at
least 20 participating BPMs, normalized overlap of at least 0.80, and an
advantage of at least 0.10 over the conjugate pattern. Record the optics
identity, raw candidate, participation, and rejection reason. Live beam
evidence and the position-only archive evidence must be identifiable
independently.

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

For this cohort the signed tune-change trend should have 128 slots. The
original method accepted 61 horizontal pairs and 65 vertical pairs. VP204
has no finite early orbit in the cohort. Keep its position in the ring order
and show a gap. Full-spill trajectories require a longer waveform than
these 465-turn validation prefixes contain.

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
The shared display defaults to turns 2–465, with endpoints 2–129 and
338–465. **Custom** selects another inclusive interval. For the shot-by-shot
comparison, choose the first and last complete windows in that range before
looking at each shot's quality. Extending the range to turn 512, for example,
moves the last fit to turns 362–489. Overlapping fits share samples, so the
24-turn step gives display spacing and each estimate still has 128 turns of
support.

Verify that the original two windows give the same accepted tune and gaps
as the fixed measurement. In a position-only archive, retain a gap for any
fit outside its recorded beam gate. The orbit calculation reports how many
qualified turns contributed because that evidence can also end inside the
requested range.

## 2026-12-01 — Does the lattice overlap cutoff preferentially drop weaker motion?

In the 128 archived November 30 captures, 122 H and 117 V late-window fits
passed the spectral checks. With a lattice overlap cutoff of 0.80, 61 H and
65 V late fits passed. At 0.60 the counts were 119 H and 115 V, with the 0.10
margin over the conjugate pattern still required. The 0.60 cutoff also gave
128 accepted baseline fits in each plane, so the accepted signed ΔQ counts
were 119 H and 115 V.

At turns 338–465, the rank correlation between fitted amplitude and overlap
was 0.66 H and 0.88 V. Among the late fits that passed the spectral checks,
the 0.80 cutoff accepted 17 of 61 H and 10 of 58 V in the lower-amplitude
half. It accepted 44 of 61 H and 55 of 59 V in the upper half. The existing
synthetic controls gave overlaps of 0.05 H and 0.02 V for common-phase
pickup, 0.07–0.08 for the conjugate pattern, and at most 0.31 for independent
noise. These controls characterize those generated signals and the
acceptance counts describe the archive cohort.

A separate replay of 40 full-length archived captures increased accepted
fixed ΔQ pairs from 14 to 28 H and 14 to 30 V. The overlapping fits increased
from 553 to 605 H and 541 to 611 V. The conjugate and shuffled BPM controls
all failed at both cutoffs in that replay.

Use the 0.60 cutoff for both the published endpoint comparison
(`injection-tune-delta-v2`) and the overlapping fits
(`injection-tune-trajectory-v2`). Retain the earlier method ID on previously
recorded measurements so the 0.80 and 0.60 selection criteria remain
identifiable. Compare operating periods using the recorded method.

## 2026-12-02 — In what order does the beam pass the BPMs after injection?

George Deinlein supplied the beam order from injection for each plane. His
horizontal list starts at HP301 and ends at HP303 (59 BPMs). His vertical list
starts at VP302 and ends at VP304 (60 BPMs). [Horizontal list](bpm-order/dr-bpm-ordered-horz.txt) · [Vertical list](bpm-order/dr-bpm-ordered-vert.txt)

Derek requested a visible slot for HP201 so operators can see the missing
measurement and recognize recovery after repair. The lattice table
`FunctionsAtBPMs_newOptics_BPH301.dat` puts HP301 at 15.24 cm, HP201 at
97.16 cm, and HP203 at 983.62 cm. Insert HP201 between those two names and
preserve George’s order for every other BPM. VP204 occupies vertical slot 3.
Both 2-D orbit views match labels, values, references, historical traces,
valid-turn counts and cursor positions by BPM identity. HP201 requires
channel-specific beam evidence for its point to appear. A missing point
retains its slot. Verify the Overview and Recent injections views in Ghostty.

### Does HP201 report a usable beam position?

George suspected the pickup was disconnected. At 9:13 a.m. Central on
December 2, digit24 was publishing fresh, paired 30,000-turn position and
intensity waveforms for HP201 with test mode off. The collector classified
both cycles sampled at that time as having no beam.

The latest 200 beam-confirmed injections ran from 12:25 to 1:36 a.m. Central
that morning. All 200 had live paired-intensity evidence for the orbit.
Over turns 2–465, HP201 supplied **0 of 92,800** usable positions. HP203 and
VP202, both on digit24, each supplied **92,800 of 92,800**. A usable sample
requires a finite calibrated position and paired raw intensity above 200 counts.

Five original beam-shot publications, sampled across the 50 most recent saved
results in that interval, explain the difference. In both 128-turn windows of
every shot, all 60 horizontal BPMs supplied usable position waveforms before
the intensity check. HP201 alone failed the beam-intensity check in all ten
windows. Each HP201 position and intensity pair had matching stream IDs and
30,000 samples. The data support treating HP201 as unusable for beam position.
The hardware follow-up is to trace the pickup cables to digit24 ADC inputs
6 and 7. After repair, compare its paired intensity and finite calibrated
position with HP203 on the same beam injections. A qualified HP201 reading
fills the existing plot slot automatically.

## 2026-12-02 — How much of the tune shift can we measure in the first 1,000 turns?

George requested a longer tune plot to see the maximum shift after injection.
In Recent injections, selecting turns 2–1,000 for the December 2 shot at
07:36:25 UTC (`1796196985404-864360e79f3c83d1`) reproduced the cutoff.
All 120 BPM stream IDs matched archive `spill_1796196985403`. Each position
waveform contained 30,000 samples. The archived intensity evidence covered
turns 1–512. Of 37 scheduled 128-turn windows per plane, 16 fit inside that
interval. The last eligible window spanned turns 362–489, centered at 425.5.
All 21 later windows lacked beam evidence. Two eligible H fits also failed
quality checks. On December 2, none of the 120 matching intensity records
remained in the source streams.

| Plane | Accepted fits | Last accepted center | Largest observed signed ΔQ from turns 2–129 | Center at that ΔQ |
| --- | ---: | ---: | ---: | ---: |
| H | 14/37 | 377.5 | +0.00752 | 377.5 |
| V | 16/37 | 425.5 | −0.00850 | 401.5 |

The maximum through turn 1,000 is unknown for this shot. The shared range
selector opens at 2–465 and has a one-action 2–1,000 preset. It reports
missing beam evidence and failed fit quality separately. Each plane uses
the first scheduled complete fit in the range as its baseline. When that
fit and a later fit are valid, the marker gives the largest measured absolute
departure with its signed ΔQ and center turn.

For the 20:05:13 UTC shot, all 120 original intensity records were recovered
by exact stream ID, length, and SHA-256. Replay of those records and of an
isolated archive reconstructed with the new collector's intensity masks both
matched the live orbit and tune results. H accepted 36 of 37 windows, through
turns 866–993 centered at 929.5. V accepted 17, through turns 386–513
centered at 449.5. An independent calculation reproduced every accepted
tune to within 1.2 × 10⁻¹⁶ and every rejection reason.

## 2026-12-02 — Why does the vertical tune trace sometimes end earlier?

On that 20:05:13 UTC injection, all 59 usable vertical BPMs had beam
intensity through turn 1,000. Of the 20 rejected vertical windows after
center 449.5, 19 had a weak spectral peak, 17 had insufficient agreement
across BPMs, and 16 failed the lattice overlap test. A window can fail
several checks. The neighboring 20:10:48 UTC shot also measured V through
449.5, with a weak peak and insufficient BPM agreement on all 20 later fits.

Increasing the window length did not restore the standard estimator on the
20:05:13 shot. Among windows lying wholly after turn 500, V passed 0/16
at 128 turns, 0/10 at 256 turns, and 0/5 at 384 turns. H passed all 31.
A separate experimental fit combined BPMs with their expected lattice
phase. Frequencies selected on 15 digitizers were tested on 15 other
digitizers. The held-out vertical amplitudes were 0.113 mm over turns
501–750 and 0.224 mm over 751–1,000. The later frequency varied across
digitizer resamples. This supports a weak residual oscillation near
Q = 0.725. The two intervals do not resolve a late tune trajectory.

The standard estimator did recover late V on other injections. Of 200
consecutive paired shots examined that afternoon, 54 had an accepted
vertical center after turn 500, 30 had at least two consecutive such
centers, and 16 reached 929.5. The 19:52:34 UTC shot was selected to
demonstrate the longest consecutive late segment in that sample. Its 14
rejected centers from 473.5 through 785.5 form a gap. Its six accepted
centers from 809.5 through 929.5 form a second magenta segment in Ghostty.

## 2026-12-03 — Which archived injections have measurable tune throughout the first 1,000 turns?

Count accepted fits in the 37 scheduled, 128-turn windows in each plane.
The starts are 2, 26, and so on through 866. The last window spans 866–993
and has center 929.5. A dual-plane match needs 37 in H and 37 in V.
The default vertical search needs 31 in V. The vertical cutoff is an
operator preference for finding useful records. These counts measure
coverage under the applicable estimator and evidence.

Preserve the first 1,000 stored raw intensity samples per verified
position–intensity pair. Together with the original position and mode
evidence, this permits repeating the same fit grid and varying the
per-window intensity threshold for one shot. The original mask can
reproduce decisions at the recorded threshold. The common 512-turn
admission gate establishes evidence only for windows wholly within it.

Compare archive replay against the December 2 07:36:25 UTC shot. Its
reference has H 14/37, V 16/37, and 21 uncovered windows per plane.
The 20:05:13 UTC paired-intensity reference has H 36/37 and V 17/37
despite late vertical beam evidence. A vertical quality rejection
has a different interpretation from unknown coverage. Always report
the reference method and evidence with a historical match.

The production beam-verified backfill on December 3 contained zero dual-perfect
or V ≥31/37 matches.

### Position-only fit of the December 2 22:46:07 UTC shot

The receipt-verified position waveforms for `spill_1796251567108` passed all
37 windows in each plane using the production tune-quality cuts and optics.
This includes all 21 windows per plane outside the recorded beam gate on
turns 1–512. The gate-backed archive result has H 16/37 and V 16/37. The
live intensity streams available at backfill began at 01:28 UTC on December
3, after this shot.

A saved live export contains the original H 37/37 and V 37/37 with paired
intensity. The archive's 120 BPM stream IDs reproduce the export's acquisition
ID. The position-only vertical tune agrees with the live fit to floating-point
precision. The largest horizontal tune difference is `0.0003835` at turn
761.5.

Position waveforms supply the oscillation used to estimate tune. Intensity
qualifies the beam signal at individual BPMs and turns, and its recorded
numeric values allow the threshold to be changed during replay. Report
position-only fit coverage separately from beam-verified fit coverage. The
late position-only passes in this comparison are exploratory and the result
establishes recoverability for this one beam-confirmed shot.

### Historical position-only census

The December 3 census scored all 13,405 verified archives in the frozen
inventory with the same 37-window grid, production optics, and position-fit
quality cuts. The earliest and latest captures in that inventory were on
November 14 and December 2 Central. A total of 1,092 shots (8.15%) passed
37/37 in both planes. A total of 3,508 (26.17%) passed at least 31/37 in V,
including the dual-perfect shots. The two-host merge matched every capture
to its receipt. These are exploratory position-only counts, reported
separately from beam-verified coverage.

See [DD-028](DESIGN_DECISIONS.md#dd-028--index-early-tune-from-receipt-verified-delivery-ring-archives)
for the archive retention and private refit choices.
