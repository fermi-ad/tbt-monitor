//! The tables Copy and Export take: the BPM table (the rows the filter
//! shows), the node grid, and the turns on screen of every pick. Re-exported
//! by `copy.rs`.

use super::super::state::{DringState, View};
use crate::export::Table;
use bpm_registry::dring::orbit::PosKind;
use bpm_registry::dring::status::{since_seen_change, NodeStack, ACQ_OK_WITHIN};
use bpm_registry::dring::{bpm_at, bpm_pv, house_of, house_of_node, node_index_of, node_pv};
use bpm_registry::dring::{plane_of, NODES};
use bpm_registry::Plane;

fn num(v: f64, places: usize) -> String {
    if v.is_finite() {
        format!("{v:.places$}")
    } else {
        String::new()
    }
}

fn headers(h: &[&str]) -> Vec<String> {
    h.iter().map(|s| s.to_string()).collect()
}

/// The BPM table as it stands: the rows the filter shows, positions before
/// any Δ, the reference and orbit − reference beside them.
pub fn bpm_table(s: &DringState) -> Table {
    let o = &s.orbit;
    let reference = o.reference();
    let rows = s
        .rows()
        .into_iter()
        .map(|i| {
            let b = bpm_at(i);
            let real = o.kind(i) == PosKind::Real;
            let pos = if real { o.position(i) } else { f64::NAN };
            let r = reference.and_then(|r| r.position.get(i).copied());
            let r = r.unwrap_or(f64::NAN);
            let data = match o.kind(i) {
                PosKind::Real => "ok",
                PosKind::NoData => "no data",
                PosKind::Missing => "missing",
            };
            let node = node_index_of(b).map_or("", |n| NODES[n]);
            let plane = if plane_of(b) == Plane::Horizontal {
                "H"
            } else {
                "V"
            };
            let thr = s.feed.int(&bpm_pv(b, "THRESHOLD"));
            vec![
                b.to_string(),
                plane.to_string(),
                house_of(b).map_or(String::new(), |h| h.to_string()),
                node.to_string(),
                num(pos, 4),
                num(r, 4),
                num(pos - r, 4),
                num(o.intensity(i), 1),
                thr.map_or(String::new(), |t| t.to_string()),
                data.to_string(),
            ]
        })
        .collect();
    let orbit = format!("{} mm", o.name());
    Table {
        headers: headers(&[
            "BPM",
            "plane",
            "house",
            "node",
            &orbit,
            "ref mm",
            "\u{394} mm",
            "intensity",
            "threshold",
            "data",
        ]),
        rows,
    }
}

/// The node grid in numbers, one row per node.
pub fn grid_table(s: &DringState) -> Table {
    let age = |v: Option<f64>| v.map_or(String::new(), |a| format!("{a:.1}"));
    let ms = |us: Option<i64>| us.map_or(String::new(), |u| format!("{:.3}", u as f64 / 1e3));
    let rows = NODES
        .iter()
        .enumerate()
        .map(|(n, name)| {
            let acq = since_seen_change(
                s.feed.seen(&node_pv(name, "LAST_TRIGGER_TIME")),
                s.now,
                ACQ_OK_WITHIN,
            );
            let stack = match s.node_stack(n) {
                NodeStack::Ours => "new",
                NodeStack::Legacy => "legacy",
                NodeStack::Unknown => "unknown",
            };
            vec![
                name.to_string(),
                house_of_node(n).to_string(),
                age(s.node_since_beat(n)),
                age(acq),
                stack.to_string(),
                ms(s.feed.int(&node_pv(name, "READOUT_TIME"))),
                ms(s.feed.int(&node_pv(name, "PROCESSING_TIME"))),
                s.orbit
                    .node_beam(n)
                    .map_or(String::new(), |k| k.to_string()),
            ]
        })
        .collect();
    Table {
        headers: headers(&[
            "node",
            "house",
            "HB age s",
            "ACQ age s",
            "stack",
            "readout ms",
            "processing ms",
            "beam BPMs",
        ]),
        rows,
    }
}

/// The whole turns the TBT plots show, first and last; `None` without data.
pub fn turn_range(s: &DringState) -> Option<(usize, usize)> {
    let n = s.longest_turns();
    if n == 0 || s.tbt.traces().is_empty() {
        return None;
    }
    let x = s.turns_shown();
    let x = if x[1] > x[0] { x } else { s.turn_axis() };
    let lo = x[0].max(0.0).ceil() as usize;
    let hi = (x[1].floor().max(0.0) as usize).min(n - 1);
    (lo <= hi).then_some((lo, hi))
}

/// The turns on screen: the turn, then each pick's position and intensity.
pub fn turns_table(s: &DringState) -> Table {
    let picks: Vec<usize> = s.tbt.traces().iter().map(|t| t.0).collect();
    let mut h = vec!["turn".to_string()];
    for &i in &picks {
        h.push(format!("{} position mm", bpm_at(i)));
        h.push(format!("{} intensity", bpm_at(i)));
    }
    let rows = turn_range(s).map_or(Vec::new(), |(lo, hi)| {
        let at = |v: &[f64], t: usize| v.get(t).copied().unwrap_or(f64::NAN);
        (lo..=hi)
            .map(|t| {
                let mut r = vec![t.to_string()];
                for &i in &picks {
                    let d = s.turns(i);
                    r.push(num(d.map_or(f64::NAN, |d| at(&d.position, t)), 4));
                    r.push(num(d.map_or(f64::NAN, |d| at(&d.intensity, t)), 1));
                }
                r
            })
            .collect()
    });
    Table { headers: h, rows }
}

/// The visible view's BPMs, turns, 3D statistics or selected tune planes.
pub fn main_table(s: &DringState) -> Table {
    match s.view {
        View::Overview => bpm_table(s),
        View::Tbt => s.arm.label(turns_table(s)),
        View::Donut => super::super::donut_ui::stats_table(s),
        View::Tune => {
            let mut table =
                super::fall_tables::server_table(s.tune.result.as_ref(), s.tune.planes().keys());
            table.headers.extend(
                [
                    "acquisition_id",
                    "source_time_ms",
                    "generation",
                    "configuration_revision",
                    "readout",
                ]
                .map(String::from),
            );
            if let Some(r) = &s.tune.result {
                for row in &mut table.rows {
                    if s.tune.browser.origin == super::super::tune::browser::Origin::Replay {
                        row[7].clear();
                    }
                    row.extend([
                        r.acquisition_id.clone(),
                        r.source_time_ms.to_string(),
                        r.generation.to_string(),
                        r.configuration_revision.to_string(),
                        s.tune.readout_name(&s.feed, s.now).into(),
                    ]);
                }
            }
            table
        }
    }
}

/// How many rows `main_table` would have, without building it.
pub fn main_len(s: &DringState) -> usize {
    match s.view {
        View::Overview => s.rows().len(),
        View::Tbt => turn_range(s).map_or(0, |(lo, hi)| hi - lo + 1),
        View::Donut => super::super::donut_ui::stats_table(s).rows.len(),
        View::Tune => s.tune.result.as_ref().map_or(0, |r| {
            s.tune
                .planes()
                .keys()
                .iter()
                .filter_map(|k| r.planes.get(*k))
                .map(|p| p.windows.len())
                .sum()
        }),
    }
}

/// The main table in words, for the status row.
pub fn main_what(s: &DringState) -> String {
    match s.view {
        View::Overview => {
            let n = s.rows().len();
            if n < bpm_registry::dring::BPM_COUNT {
                format!("BPM table, the {n} of 120 the filter shows")
            } else {
                "BPM table".to_string()
            }
        }
        View::Donut => super::super::donut_ui::stats_what(s),
        View::Tune => "server tune windows".to_string(),
        View::Tbt => match turn_range(s) {
            Some((lo, hi)) => format!("turns {lo}\u{2013}{hi} of {} BPMs", s.tbt.traces().len()),
            None => "no turns".to_string(),
        },
    }
}
