//! The donut's stats: one line per drawn plane plus the reference line
//! under the slider, and (wide screens) the five worst BPMs per plane beside
//! the plot. Beyond tolerance is amber, never red; no verdict without data
//! or without a reference. The reference line ends in the colour legend.

use super::donut::{DonutInput, DonutState};
use super::donut_paint::bpm_colour;
use super::donut_ref::usable;
use super::donut_rows::{fg, put, width_of};
use crate::theme;
use bpm_registry::orbit3d::{valid, PlaneStats, RefKind};
use ratatui::layout::Rect;
use ratatui::style::{Color, Style};
use ratatui::Frame;

fn ref_words(k: &RefKind) -> &'static str {
    match k {
        RefKind::Closed(_) => " of closed orbit",
        RefKind::Mean(_) => " of mean orbit",
        RefKind::Loaded(_) => " of reference",
        RefKind::None => "",
    }
}

fn name(names: &[String], i: usize) -> String {
    names.get(i).cloned().unwrap_or_else(|| format!("#{i}"))
}

fn worst_text(s: &PlaneStats, names: &[String]) -> String {
    let w: Vec<String> = s
        .worst
        .iter()
        .map(|&(i, m)| format!("{} {m:.2}", name(names, i)))
        .collect();
    w.join(", ")
}

/// `H within 0.50 mm of closed orbit · rms 0.12 · max 0.31 HP214 · 2 gaps`
/// per drawn plane, then `ref: …`. Beyond is amber, never red.
pub(crate) fn stats_lines(
    f: &mut Frame,
    st: &DonutState,
    input: &DonutInput,
    stats: [Option<&PlaneStats>; 2],
    r: Rect,
    worst_inline: bool,
) {
    let right = r.x + r.width;
    let mut y = r.y;
    let end = r.y + r.height;
    let planes = [
        (st.planes.h(), "H", &input.reference, input.h_names),
        (st.planes.v(), "V", &input.reference_v, input.v_names),
    ];
    for (k, (on, label, reference, names)) in planes.into_iter().enumerate() {
        if !on || y >= end {
            continue;
        }
        let mut x = r.x + put(f, r.x, y, r.width, &format!("{label} "), fg(theme::FG));
        match stats[k] {
            None => {
                let why = if !usable(&input.ref_kind) || !reference.iter().any(|v| valid(*v)) {
                    "no reference"
                } else {
                    "no data"
                };
                put(f, x, y, right.saturating_sub(x), why, fg(theme::DIM));
            }
            Some(s) => {
                let (word, c) = if s.within {
                    ("within", theme::OK)
                } else {
                    ("beyond", theme::WARN)
                };
                x += put(f, x, y, right.saturating_sub(x), word, fg(c));
                let at = s
                    .worst
                    .first()
                    .map(|&(i, _)| format!(" {}", name(names, i)))
                    .unwrap_or_default();
                let note = input.ref_note.map(|n| format!(" {n}")).unwrap_or_default();
                let mut t = format!(
                    " {:.2} mm{}{note} \u{b7} rms {:.2} \u{b7} max {:.2}{at}",
                    st.tol,
                    ref_words(&input.ref_kind),
                    s.rms,
                    s.max
                );
                if s.gaps > 0 {
                    t += &format!(
                        " \u{b7} {} gap{}",
                        s.gaps,
                        if s.gaps == 1 { "" } else { "s" }
                    );
                }
                if worst_inline && !s.worst.is_empty() {
                    t += &format!(" \u{b7} worst {}", worst_text(s, names));
                }
                put(f, x, y, right.saturating_sub(x), &t, fg(theme::FG));
            }
        }
        y += 1;
    }
    if y < end {
        let what = match &input.ref_kind {
            RefKind::Closed(n) => format!("ref: closed {n}"),
            RefKind::Mean(n) if *n < 2 => "ref: mean needs 2 orbits".to_string(),
            RefKind::Mean(n) => format!("ref: mean of {n}"),
            RefKind::Loaded(l) => format!("ref: loaded {l}"),
            RefKind::None => "ref: none".to_string(),
        };
        let hi = 0.25 / f64::from(st.k);
        let t = format!("{what} \u{b7} {hi:.2} mm = \u{bc} ring radius");
        let used = put(f, r.x, y, r.width, &t, fg(theme::DIM));
        let lw = legend_width(st.tol);
        if r.x + used + 1 + lw <= right {
            legend(f, right - lw, y, st.tol);
        }
    }
}

/// Swatches in the colour legend.
pub(crate) const SWATCHES: u16 = 8;

fn legend_end(tol: f64) -> String {
    format!(" {tol:.2} mm")
}

fn legend_width(tol: f64) -> u16 {
    3 + SWATCHES + width_of(&legend_end(tol))
}

/// ` 0 ` then [`SWATCHES`] blank cells on the loops' colours for 0 to `tol`
/// (cell i at i/7 of it), then ` 0.50 mm`: background colour only.
fn legend(f: &mut Frame, x: u16, y: u16, tol: f64) {
    let x = x + put(f, x, y, 3, " 0 ", fg(theme::DIM));
    for i in 0..SWATCHES {
        let [r, g, b] = bpm_colour(tol * f64::from(i) / f64::from(SWATCHES - 1), tol);
        put(
            f,
            x + i,
            y,
            1,
            " ",
            Style::default().bg(Color::Rgb(r, g, b)),
        );
    }
    let end = legend_end(tol);
    put(f, x + SWATCHES, y, width_of(&end), &end, fg(theme::DIM));
}

/// The five worst BPMs per drawn plane, in a column beside the plot.
pub(crate) fn worst_column(
    f: &mut Frame,
    st: &DonutState,
    input: &DonutInput,
    stats: [Option<&PlaneStats>; 2],
    r: Rect,
) {
    let end = r.y + r.height;
    let mut y = r.y;
    let planes = [
        (st.planes.h(), "H", input.h_names),
        (st.planes.v(), "V", input.v_names),
    ];
    for (k, (on, label, names)) in planes.into_iter().enumerate() {
        let Some(s) = stats[k].filter(|_| on) else {
            continue;
        };
        if y >= end {
            return;
        }
        put(
            f,
            r.x,
            y,
            r.width,
            &format!("worst {label}"),
            fg(theme::DIM),
        );
        y += 1;
        for &(i, m) in &s.worst {
            if y >= end {
                return;
            }
            let c = if m > st.tol { theme::WARN } else { theme::FG };
            let t = format!("{:<10} {m:>7.2}", name(names, i));
            put(f, r.x, y, r.width, &t, fg(c));
            y += 1;
        }
        y += 1;
    }
}
