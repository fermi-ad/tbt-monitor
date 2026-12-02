//! The TBT view's FFT pane (the spectra of the turns on screen, with its
//! Copy, source and gaps chips in the top border) and a spectrum's line in
//! words for the legend.

use super::state::{DringState, FftSource};
use super::ui::{chip, Tone};
use super::{Action, Ui};
use crate::theme;
use crate::widgets::dense_plot::{DensePlot, DenseTrace, XAxis};
use bpm_registry::dring::bpm_at;
use bpm_registry::dring::spectrum::{Gaps, SpectrumError};
use bpm_registry::dring::tbt_tune;
use ratatui::layout::Rect;
use ratatui::Frame;

pub(super) fn fft_plot(s: &mut DringState, ui: &mut Ui, frame: &mut Frame, area: Rect) {
    if area.height < 4 {
        return;
    }
    let mut state = std::mem::take(&mut s.fft_plot);
    {
        let st = &*s;
        let source = match st.fft.source {
            FftSource::Position => "position",
            FftSource::Intensity => "intensity",
        };
        let gaps = match st.fft.gaps {
            Gaps::LongestRun => "longest run",
            Gaps::FillMean => "gaps filled",
        };
        let unit = if st.fft.source == FftSource::Position {
            " mm"
        } else {
            ""
        };
        let traces: Vec<DenseTrace> = st
            .fft
            .spectra
            .iter()
            .map(|t| {
                DenseTrace::line(bpm_at(t.bpm), theme::wave_color(t.slot), &t.mags)
                    .scale(t.x_scale)
                    .unit(unit)
            })
            .collect();
        let x = st.turns_shown();
        state.render(
            frame,
            area,
            &DensePlot {
                title: format!(
                    "FFT {source} \u{b7} {gaps} \u{b7} turns {:.0}-{:.0}",
                    x[0].max(0.0),
                    x[1].max(0.0)
                ),
                title_color: theme::FG,
                badges: vec![],
                traces,
                x_auto: [0.0, 0.5],
                x_axis: XAxis::Tune,
                highlight: None,
                scale_color: None,
            },
        );
    }
    s.fft_plot = state;
    // The two switches, in the plot's top border at the right.
    let right = area.x + area.width.saturating_sub(1);
    let (src, gap) = (
        if s.fft.source == FftSource::Position {
            "source: pos"
        } else {
            "source: int"
        },
        if s.fft.gaps == Gaps::LongestRun {
            "gaps: run"
        } else {
            "gaps: fill"
        },
    );
    let start = right.saturating_sub((src.len() + gap.len() + 12) as u16);
    let n = chip(
        frame,
        &mut ui.hits,
        start,
        area.y,
        right,
        "Copy",
        Tone::Plain,
        Action::Ops(super::ops::OpsAction::CopyFft),
    );
    let n = chip(
        frame,
        &mut ui.hits,
        n,
        area.y,
        right,
        src,
        Tone::Plain,
        Action::FftSource,
    );
    chip(
        frame,
        &mut ui.hits,
        n,
        area.y,
        right,
        gap,
        Tone::Plain,
        Action::FftGaps,
    );
}

/// A spectrum's line in words. Position: the clear tune line in the DR band
/// with its alias, else `no clear tune line` and the strongest peak.
/// Intensity: the strongest peak (an intensity spectrum is not the tune).
pub(super) fn fft_cell(s: &DringState, i: usize) -> String {
    let Some(t) = s.fft.spectra.iter().find(|t| t.bpm == i) else {
        return String::new();
    };
    match &t.result {
        Ok(sp) => {
            let filled = if sp.gaps_filled > 0 {
                format!(", {} filled", sp.gaps_filled)
            } else {
                String::new()
            };
            let turns = format!("{} turns from {}{filled}", sp.used, sp.first_turn);
            let line = (s.fft.source == FftSource::Position)
                .then(|| tbt_tune::line(&sp.points))
                .flatten();
            match (line, sp.peaks.first()) {
                (Some(p), _) => format!(
                    "{} amp {:.3} \u{b7} {turns}",
                    tbt_tune::q_text(p.tune),
                    p.magnitude
                ),
                (None, Some(p)) if s.fft.source == FftSource::Intensity => {
                    format!("Q {:.4} amp {:.3} \u{b7} {turns}", p.tune, p.magnitude)
                }
                (None, Some(p)) => format!(
                    "no clear tune line \u{b7} strongest Q {:.4} \u{b7} {turns}",
                    p.tune
                ),
                (None, None) => format!("flat \u{b7} {turns}"),
            }
        }
        Err(SpectrumError::TooFew { found }) => format!("too few turns ({found})"),
    }
}
