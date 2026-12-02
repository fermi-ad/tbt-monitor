//! Turn-by-turn masks (the Flutter suite's vectors) and the TBT spectrum.

use bpm_registry::dring::spectrum::{turn_spectrum, Gaps, SpectrumError, MIN_TURNS};
use bpm_registry::dring::tbt::{beam_mask, turn_data, turn_stats, unrotate};

const NO_BEAM: f64 = 999.989990234375;

#[test]
fn legacy_placeholder_is_no_beam() {
    assert_eq!(
        beam_mask(
            "HP301",
            Some(&[3.01, 1.5, 1.5, 3.01]),
            Some(&[1301.0, 1500.0, 1301.5, 1301.0])
        ),
        Some(vec![false, true, true, false])
    );
    assert_eq!(
        beam_mask("VP119", Some(&[1.19, 2.0]), Some(&[1119.0, 1120.0])),
        Some(vec![false, true])
    );
    assert_eq!(
        beam_mask("HP301", Some(&[1.0, 1.0]), Some(&[f64::NAN, f64::INFINITY])),
        Some(vec![false, false])
    );
}

#[test]
fn ours_marks_no_beam_with_position_999() {
    assert_eq!(
        beam_mask(
            "HP301",
            Some(&[NO_BEAM, 1.5, NO_BEAM]),
            Some(&[87.0, 1500.0, 143.0])
        ),
        Some(vec![false, true, false])
    );
    assert_eq!(
        beam_mask("HP301", Some(&[-999.99, 999.0]), Some(&[500.0, 500.0])),
        Some(vec![false, false])
    );
    assert_eq!(
        beam_mask("HP301", Some(&[f64::NAN]), Some(&[500.0])),
        Some(vec![false])
    );
}

#[test]
fn no_mask_without_both_arrays_of_one_length() {
    assert_eq!(beam_mask("HP301", None, Some(&[1500.0])), None);
    assert_eq!(beam_mask("HP301", Some(&[1.5]), None), None);
    assert_eq!(beam_mask("HP301", Some(&[1.5, 1.5]), Some(&[1500.0])), None);
}

#[test]
fn no_beam_turns_are_position_gaps_that_keep_their_intensity() {
    let d = turn_data(
        "HP301",
        Some(&[NO_BEAM, 1.5, NO_BEAM]),
        Some(&[87.0, 1500.0, 143.0]),
    );
    assert!(d.masked);
    assert_eq!(d.beam_turns, Some(1));
    assert!(d.position[0].is_nan());
    assert_eq!(d.position[1], 1.5);
    assert_eq!(d.intensity, vec![87.0, 1500.0, 143.0]);
    let s = turn_stats(&d).unwrap();
    assert_eq!(s.n, 1);
    assert_eq!(s.mean, 1.5);
}

#[test]
fn legacy_placeholder_is_a_gap_in_both_arrays() {
    let d = turn_data(
        "HP301",
        Some(&[3.01, 1.5, 3.01]),
        Some(&[1301.0, 1800.0, 1301.0]),
    );
    assert!(d.masked);
    assert_eq!(d.beam_turns, Some(1));
    assert!(d.position[0].is_nan());
    assert_eq!(d.intensity[1], 1800.0);
    assert!(d.intensity[2].is_nan());
}

#[test]
fn all_no_beam_has_nothing_to_average() {
    let d = turn_data("HP101", Some(&[1.01, 1.01]), Some(&[1101.0, 1101.0]));
    assert_eq!(d.beam_turns, Some(0));
    assert!(turn_stats(&d).is_none());
}

#[test]
fn different_lengths_or_no_intensity_mask_nothing() {
    let a = turn_data("HP101", Some(&[1.01, 2.0, 3.0]), Some(&[1101.0, 1101.0]));
    assert!(!a.masked);
    assert_eq!(a.beam_turns, None);
    assert_eq!(a.position, vec![1.01, 2.0, 3.0]);
    let b = turn_data("HP101", Some(&[1.01, 2.0]), None);
    assert!(!b.masked);
    assert!(b.intensity.is_empty());
    let c = turn_data("HP101", None, None);
    assert!(c.position.is_empty());
    assert_eq!(c.beam_turns, None);
}

#[test]
fn a_sentinel_is_never_plotted_even_unmasked() {
    let d = turn_data("HP301", Some(&[NO_BEAM, 1.5, -999.99]), None);
    assert!(!d.masked);
    assert!(d.position[0].is_nan() && d.position[2].is_nan());
    assert_eq!(turn_stats(&d).unwrap().max, 1.5);
}

#[test]
fn rotated_bpms_are_unrotated() {
    assert_eq!(unrotate(&[1.0, 2.0, 3.0, 0.0]), vec![0.0, 1.0, 2.0, 3.0]);
    assert!(unrotate(&[]).is_empty());
    let d = turn_data(
        "HP303",
        Some(&[10.0, 20.0, 0.0]),
        Some(&[1500.0, 1500.0, 1500.0]),
    );
    assert!(d.unrotated);
    assert_eq!(d.position, vec![0.0, 10.0, 20.0]);
    assert!(!turn_data("HP301", Some(&[1.0]), Some(&[1500.0])).unrotated);
}

fn tone(n: usize, tune: f64, amp: f64, offset: f64) -> Vec<f64> {
    (0..n)
        .map(|t| offset + amp * (2.0 * std::f64::consts::PI * tune * t as f64).sin())
        .collect()
}

#[test]
fn spectrum_finds_the_tune_and_its_amplitude() {
    let x = tone(4096, 0.3125, 0.7, 5.0);
    let s = turn_spectrum(&x, 0..x.len(), Gaps::LongestRun).unwrap();
    assert_eq!(s.used, 4096);
    assert_eq!(s.first_turn, 0);
    let p = &s.peaks[0];
    assert!((p.tune - 0.3125).abs() < 1.0 / 4096.0, "tune {}", p.tune);
    // Hann-corrected: the amplitude reads in mm, the mean does not show.
    assert!(
        (p.magnitude - 0.7).abs() < 0.01,
        "amplitude {}",
        p.magnitude
    );
    assert!(s.points[0].1 < 0.01, "the mean is removed");
    assert!((s.points.last().unwrap().0 - 0.5).abs() < 1e-9);
}

#[test]
fn spectrum_takes_the_longest_beam_run_between_gaps() {
    let mut x = tone(2048, 0.2, 1.0, 0.0);
    for v in x.iter_mut().take(100) {
        *v = f64::NAN;
    }
    x[900] = f64::NAN;
    let s = turn_spectrum(&x, 0..x.len(), Gaps::LongestRun).unwrap();
    assert_eq!(s.first_turn, 901);
    assert_eq!(s.used, 1147);
    assert_eq!(s.gaps_filled, 0);
    assert!((s.peaks[0].tune - 0.2).abs() < 2.0 / 1147.0);
}

#[test]
fn spectrum_can_fill_gaps_with_the_mean_instead() {
    let mut x = tone(2048, 0.2, 1.0, 3.0);
    x[900] = f64::NAN;
    x[901] = f64::NAN;
    let s = turn_spectrum(&x, 0..x.len(), Gaps::FillMean).unwrap();
    assert_eq!(s.used, 2048);
    assert_eq!(s.gaps_filled, 2);
    assert!((s.peaks[0].tune - 0.2).abs() < 2.0 / 2048.0);
}

#[test]
fn spectrum_covers_only_the_turns_asked_for() {
    let mut x = tone(1000, 0.1, 1.0, 0.0);
    x.extend(tone(1000, 0.4, 1.0, 0.0));
    let s = turn_spectrum(&x, 1000..2000, Gaps::LongestRun).unwrap();
    assert_eq!(s.first_turn, 1000);
    assert_eq!(s.used, 1000);
    assert!((s.peaks[0].tune - 0.4).abs() < 0.002);
    // A range past the end is clipped, not a panic.
    assert_eq!(
        turn_spectrum(&x, 1500..9000, Gaps::LongestRun)
            .unwrap()
            .used,
        500
    );
}

#[test]
fn spectrum_refuses_too_few_turns_and_says_how_many() {
    let x = vec![f64::NAN; 100];
    assert_eq!(
        turn_spectrum(&x, 0..100, Gaps::LongestRun).unwrap_err(),
        SpectrumError::TooFew { found: 0 }
    );
    let mut y = vec![f64::NAN; 100];
    for v in y.iter_mut().take(MIN_TURNS - 1) {
        *v = 1.0;
    }
    assert_eq!(
        turn_spectrum(&y, 0..100, Gaps::LongestRun).unwrap_err(),
        SpectrumError::TooFew {
            found: MIN_TURNS - 1
        }
    );
    assert!(turn_spectrum(&[], 0..0, Gaps::FillMean).is_err());
}

#[test]
fn a_flat_signal_has_no_peak_to_report() {
    let x = vec![2.0; 512];
    let s = turn_spectrum(&x, 0..512, Gaps::LongestRun).unwrap();
    assert!(s.peaks.is_empty());
}
