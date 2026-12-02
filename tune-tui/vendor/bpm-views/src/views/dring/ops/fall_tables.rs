//! The FFT pane's and the waterfall's tables, for their Copy chips and for
//! Export, which writes them beside the view's main table under one stem.

use super::super::state::{DringState, FftSource, View};
use super::fall::{server_shown, PLANES};
use crate::export::Table;
use bpm_registry::dring::bpm_at;
use bpm_registry::dring::tune_result::TuneResult;
use std::collections::BTreeMap;

fn num(v: f64, places: usize) -> String {
    if v.is_finite() {
        format!("{v:.places$}")
    } else {
        String::new()
    }
}

/// The spectra on screen: per BPM its tune and amplitude columns, one row
/// per bin.
pub fn fft_table(s: &DringState) -> Table {
    let unit = match s.fft.source {
        FftSource::Position => "amp mm",
        FftSource::Intensity => "amp",
    };
    let shown: Vec<_> = s
        .fft
        .spectra
        .iter()
        .filter_map(|t| t.result.as_ref().ok().map(|sp| (t.bpm, &sp.points)))
        .collect();
    let mut headers = vec!["bin".to_string()];
    for (i, _) in &shown {
        headers.push(format!("{} Q", bpm_at(*i)));
        headers.push(format!("{} {unit}", bpm_at(*i)));
    }
    let n = shown.iter().map(|(_, p)| p.len()).max().unwrap_or(0);
    let rows = (0..n)
        .map(|b| {
            let mut r = vec![b.to_string()];
            for (_, p) in &shown {
                let (q, a) = p.get(b).copied().unwrap_or((f64::NAN, f64::NAN));
                r.push(num(q, 6));
                r.push(num(a, 6));
            }
            r
        })
        .collect();
    Table { headers, rows }
}

/// The waterfall shown: centre turn, then each plane's tune line. The
/// headers say which: `H Q server` is the real tune the server reported,
/// `H Q local HP101 (or 1-q)` the folded one a single BPM sees.
pub fn fall_table(s: &DringState) -> Table {
    let mut by_turn: BTreeMap<usize, [String; 2]> = BTreeMap::new();
    let mut headers = vec!["center turn".to_string()];
    let server = server_shown(s);
    let f = &s.ops.fall;
    for (k, plane) in PLANES.iter().enumerate() {
        let mut put = |t: usize, q: Option<f64>| {
            by_turn.entry(t).or_default()[k] = q.map_or(String::new(), |q| num(q, 6));
        };
        if server {
            headers.push(format!("{plane} Q server"));
            for w in f.server.plane(k).map_or(&[][..], |p| &p.windows[..]) {
                put(w.center_turn, w.q.filter(|_| w.ok()));
            }
        } else {
            let p = &f.panels[k];
            let who = p.bpm.map_or("none".to_string(), |i| bpm_at(i).to_string());
            headers.push(format!("{plane} Q local {who} (or 1-q)"));
            for r in p.rows.as_ref().map_or(&[][..], |r| &r[..]) {
                put(r.center_turn, r.q);
            }
        }
    }
    let rows = by_turn
        .into_iter()
        .map(|(t, [h, v])| vec![t.to_string(), h, v])
        .collect();
    Table { headers, rows }
}

/// Whether the waterfall shown has any row to copy (cheap: the Copy chip
/// asks every frame).
pub fn has_rows(s: &DringState, server: bool) -> bool {
    let f = &s.ops.fall;
    (0..2).any(|k| {
        if server {
            f.server.plane(k).is_some_and(|p| !p.windows.is_empty())
        } else {
            f.panels[k].rows.as_ref().is_ok_and(|r| !r.is_empty())
        }
    })
}

/// One local panel's spectra: a row per window, a column per Q bin.
pub fn fall_bpm_table(s: &DringState, k: usize) -> Option<(String, Table)> {
    let f = &s.ops.fall;
    let p = &f.panels[k];
    let (i, rows) = (p.bpm?, p.rows.as_ref().ok()?);
    let bins = rows.first().map_or(0, |r| r.mags.len());
    let mut headers = vec!["center turn".to_string()];
    headers.extend((0..bins).map(|b| format!("{:.6}", b as f64 / f.window as f64)));
    let rows = rows
        .iter()
        .map(|r| {
            let mut v = vec![r.center_turn.to_string()];
            v.extend(r.mags.iter().map(|m| num(*m, 6)));
            v
        })
        .collect();
    Some((bpm_at(i).to_string(), Table { headers, rows }))
}

/// One row per window of the requested planes in a server measurement.
pub fn server_table(result: Option<&TuneResult>, planes: &[&str]) -> Table {
    let h = [
        "plane",
        "center_turn",
        "state",
        "q",
        "tracked_q",
        "raw_q",
        "confidence",
        "beam_fraction",
    ];
    let f = |v: Option<f64>| {
        v.filter(|x| x.is_finite())
            .map_or(String::new(), |x| format!("{x:.6}"))
    };
    let mut rows = Vec::new();
    for &name in planes {
        let plane = result.and_then(|r| r.planes.get(name));
        for w in plane.map_or(&[][..], |p| &p.windows[..]) {
            rows.push(vec![
                name.to_string(),
                w.center_turn.to_string(),
                w.state.clone(),
                f(w.q),
                f(w.tracked_q),
                f(w.raw_q),
                f(w.confidence),
                f(w.beam_fraction),
            ]);
        }
    }
    Table {
        headers: h.iter().map(|s| s.to_string()).collect(),
        rows,
    }
}

/// What Export writes beside the main table: `(stem suffix, table)`.
pub fn extras(s: &DringState) -> Vec<(String, Table)> {
    let mut v = Vec::new();
    if s.view != View::Tbt {
        return v;
    }
    if s.fft.on {
        v.push(("fft".to_string(), fft_table(s)));
    }
    if s.ops.fall.on {
        v.push(("fall".to_string(), fall_table(s)));
        for k in 0..2 {
            if let Some((bpm, t)) = fall_bpm_table(s, k) {
                v.push((format!("fall-{bpm}"), t));
            }
        }
        if server_shown(s) {
            v.push((
                "fall-server".to_string(),
                server_table(s.ops.fall.server.ok_result(), &PLANES),
            ));
        }
    }
    v
}
