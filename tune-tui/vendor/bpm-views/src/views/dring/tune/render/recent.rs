//! Read-only recent injection plots. Both terminal graphics tiers share the
//! same named ring slots, turn coordinates, missing values and held axes.
use super::super::recent::{
    Control, Edit, FitSummary, Plane, Recent, Shot, Snapshot, TuneFlag, TurnRange, View, FIT_STEP,
    FIT_TURNS, FULL_TUNE_FIT_COUNT,
};
use super::{button, line, plane_color, value, Planes, Tone, TuneAction, TuneState, Ui};
use crate::theme;
use crate::views::dring::{
    ui::{width_of, wrap},
    Action,
};
use crate::widgets::{
    dense_plot::{DensePlot, DensePlotState, DenseTrace, XAxis},
    plot::{fade, ghost_keep},
};
use bpm_registry::dring::injection::{
    early_fit_overlap, fixed_fit_overlap, EARLY_TURNS, LATE_TURNS,
};
use bpm_registry::dring::orbit_order;
use ratatui::{layout::Rect, style::Color, Frame};

mod archived;

#[derive(Default)]
pub(in crate::views::dring::tune) struct RecentPlots {
    horizontal: PlanePlots,
    vertical: PlanePlots,
}

struct PlanePlots {
    trend: DensePlotState,
    delta: DensePlotState,
    trajectory: DensePlotState,
    early_trajectory: DensePlotState,
    archived_trajectory: DensePlotState,
    orbit: DensePlotState,
}

impl Default for PlanePlots {
    fn default() -> Self {
        let plot = || DensePlotState::new().with_pixels(true);
        Self {
            trend: plot(),
            delta: plot(),
            trajectory: plot(),
            early_trajectory: plot(),
            archived_trajectory: plot(),
            orbit: plot(),
        }
    }
}

fn plane<'a>(shot: &'a Shot, key: &str) -> &'a Plane {
    if key == "H" {
        &shot.h
    } else {
        &shot.v
    }
}

fn evidence_label(evidence: &str) -> &str {
    match evidence {
        "archive_gate" => "archive beam gate",
        "archive_paired_intensity" => "archived paired intensity",
        "live_paired_intensity" | "paired_live_intensity" => "paired live intensity",
        other => other,
    }
}

fn toolbar_row<'a>(
    ui: &mut Ui,
    frame: &mut Frame,
    area: Rect,
    mut row: u16,
    chips: impl IntoIterator<Item = (&'a str, Tone, TuneAction)>,
) -> u16 {
    let mut at = area.x;
    for (label, tone, action) in chips {
        if at > area.x && at.saturating_add(width_of(label) + 2) > area.right() {
            row += 1;
            at = area.x;
        }
        if row >= area.height {
            break;
        }
        let strip = Rect::new(area.x, area.y + row, area.width, 1);
        at = button(frame, ui, strip, at, label, tone, action);
    }
    row + 1
}

fn toolbar(
    t: &TuneState,
    ui: &mut Ui,
    frame: &mut Frame,
    area: Rect,
    tune_flags: &[Option<TuneFlag>],
) -> u16 {
    let r = &t.recent;
    let control = TuneAction::RecentControl;
    let view = |label, v| (label, active(r.view == v), control(Control::View(v)));
    let plane = |p: Planes| (p.label(), active(t.planes == p), TuneAction::Plane(p));
    let depth = format!("N {}", r.limit);
    let first = [
        view("By shot", View::ByShot),
        view("Tune/turn", View::Trajectory),
        view("Orbit", View::Orbit),
        plane(Planes::X),
        plane(Planes::Y),
        plane(Planes::Both),
        (
            "Pause",
            if r.paused() {
                Tone::Paused
            } else {
                Tone::Plain
            },
            control(Control::Pause),
        ),
        (
            if r.local_replay { "Latest" } else { "Live" },
            Tone::Plain,
            control(Control::Live),
        ),
        (&depth, Tone::Plain, control(Control::EditLimit)),
        ("Close", Tone::Plain, control(Control::Close)),
    ];
    let row = toolbar_row(ui, frame, area, 0, first);
    let preset_label = |range, key| {
        let prefix = if r.range == range { "Turns " } else { "" };
        format!("{prefix}{range} ({key})")
    };
    let standard = preset_label(TurnRange::STANDARD, 's');
    let extended = preset_label(TurnRange::FIRST_1000, 'k');
    let custom = !r.range.is_standard() && r.range != TurnRange::FIRST_1000;
    let custom_label = if !custom {
        "Custom (r)".to_owned()
    } else if area.width >= 28 {
        format!("Turns {} · Custom", r.range)
    } else {
        format!("Custom {}", r.range)
    };
    let ranges = [
        (
            standard.as_str(),
            active(r.range.is_standard()),
            control(Control::Range(TurnRange::STANDARD)),
        ),
        (
            extended.as_str(),
            active(r.range == TurnRange::FIRST_1000),
            control(Control::Range(TurnRange::FIRST_1000)),
        ),
        (
            custom_label.as_str(),
            active(custom),
            control(Control::EditRange),
        ),
        ("Prev", Tone::Plain, control(Control::Step(-1))),
        ("Next", Tone::Plain, control(Control::Step(1))),
    ];
    let toggle = match r.view {
        View::ByShot => Some((
            if r.delta {
                "Show first/last Q"
            } else {
                "Show ΔQ"
            },
            Control::ToggleDelta,
        )),
        View::Trajectory => Some((
            if r.full_spill {
                "Early turns"
            } else {
                "Full spill"
            },
            Control::ToggleFullSpill,
        )),
        View::Orbit => None,
    };
    let toggle = toggle.map(|(label, ctl)| (label, Tone::Plain, control(ctl)));
    let both = tune_flags
        .iter()
        .filter(|&&fit| fit == Some(TuneFlag::Both))
        .count();
    let vertical = tune_flags.iter().flatten().count();
    let both_label = format!("Both {FULL_TUNE_FIT_COUNT}/{FULL_TUNE_FIT_COUNT} · {both} (g)");
    let vertical_label = format!(
        "V ≥{}/{FULL_TUNE_FIT_COUNT} · {vertical} (v)",
        r.vertical_minimum()
    );
    let tone = |count| if count == 0 { Tone::Off } else { Tone::Plain };
    let flags = (!tune_flags.is_empty()).then_some([
        (
            both_label.as_str(),
            tone(both),
            control(Control::PreviousFlagged(TuneFlag::Both)),
        ),
        (
            vertical_label.as_str(),
            tone(vertical),
            control(Control::PreviousFlagged(TuneFlag::Vertical)),
        ),
        (
            "V min (V)",
            Tone::Plain,
            control(Control::EditVerticalMinimum),
        ),
    ]);
    let archives = (r.show_tune_flags() && !r.local_replay).then_some((
        "Archived fits (a)",
        Tone::Plain,
        control(Control::ArchivedFits),
    ));
    toolbar_row(
        ui,
        frame,
        area,
        row,
        ranges
            .into_iter()
            .chain(toggle)
            .chain(flags.into_iter().flatten())
            .chain(archives),
    )
}

struct Comparison {
    first: Option<f64>,
    last: Option<f64>,
    delta: Option<f64>,
}

fn by_shot_comparison(plane: &Plane, range: TurnRange) -> Comparison {
    if range.is_standard() {
        return Comparison {
            first: plane.early,
            last: plane.late,
            delta: plane.delta,
        };
    }
    let (first, last) = range.endpoints();
    let first = first.and_then(|window| plane.fitted_q(window));
    let last = last.and_then(|window| plane.fitted_q(window));
    Comparison {
        first,
        last,
        delta: first.zip(last).map(|(a, b)| b - a),
    }
}

#[derive(Clone, Copy)]
enum FitProduct {
    Fixed,
    Early,
}

impl FitProduct {
    fn overlap(self, shot: &Shot) -> Option<&'static str> {
        match self {
            Self::Fixed => shot
                .fixed_tune_algorithm
                .as_deref()
                .and_then(fixed_fit_overlap),
            Self::Early => shot
                .early_tune_algorithm
                .as_deref()
                .and_then(early_fit_overlap),
        }
    }

    fn labels(self, selected: &Shot, shots: &[Shot]) -> (String, &'static str) {
        let planes = [&selected.h, &selected.v];
        let (evidence, exists, unavailable) = match self {
            Self::Fixed => (
                selected.fixed_tune_evidence.as_deref(),
                selected.fixed_tune_algorithm.is_some()
                    || planes.iter().any(|p| p.early.is_some() || p.late.is_some()),
                "fixed fits unavailable",
            ),
            Self::Early => (
                selected.early_tune_evidence.as_deref(),
                selected.early_tune_algorithm.is_some()
                    || planes.iter().any(|p| !p.early_trajectory.is_empty()),
                "early fits unavailable",
            ),
        };
        let label = match self.overlap(selected) {
            Some(overlap) => format!("overlap ≥{overlap}"),
            None if evidence.is_some() || exists => "overlap gate unknown".into(),
            None => unavailable.into(),
        };
        let label = match evidence {
            Some("archive_gate") => format!("{label} · archive gate"),
            Some("archive_paired_intensity") => format!("{label} · archived paired intensity"),
            Some("archive_gate_and_paired_intensity") => {
                format!("{label} · archive gate + paired intensity")
            }
            Some("paired_live_intensity" | "live_paired_intensity") => {
                format!("{label} · paired live")
            }
            Some(other) => format!("{label} · {other}"),
            None => label,
        };
        let mut visible = shots.iter().filter_map(|shot| self.overlap(shot));
        let mixed = visible
            .next()
            .is_some_and(|first| visible.any(|v| v != first));
        (label, if mixed { " · mixed gates" } else { "" })
    }
}

fn selection_info(
    shot: &Shot,
    shots: &[Shot],
    recent: &Recent,
    planes: Planes,
    fits: &[FitSummary],
    width: u16,
) -> Vec<String> {
    let endpoints = recent.range.endpoints();
    let mut lines = Vec::new();
    match recent.view {
        View::Orbit => {
            let range = recent.range;
            let label = if range.start == range.end {
                format!("Stored turn {range}")
            } else {
                format!("Mean position over stored turns {range}")
            };
            let missing = if recent.held_orbit_missing > 0 {
                format!(" · {} held shots expired", recent.held_orbit_missing)
            } else {
                String::new()
            };
            lines.push(format!(
                "{label} · {}{missing}",
                evidence_label(&shot.orbit_evidence)
            ));
            let support: Vec<_> = planes
                .keys()
                .iter()
                .filter_map(|&key| {
                    let counts = plane(shot, key).orbit_counts.as_ref()?;
                    let max = counts.iter().copied().max().unwrap_or(0);
                    let min = counts.iter().copied().filter(|&n| n > 0).min().unwrap_or(0);
                    let used = if min == max {
                        max.to_string()
                    } else {
                        format!("{min}–{max}")
                    };
                    Some(format!("{key} {used}/{}", range.count()))
                })
                .collect();
            let status = if support.is_empty() {
                shot.id.clone()
            } else {
                format!("Valid turns per BPM · {} · {}", support.join("  "), shot.id)
            };
            lines.push(status);
        }
        View::ByShot => {
            let product = if recent.range.is_standard() {
                FitProduct::Fixed
            } else {
                FitProduct::Early
            };
            let (provenance, mixed) = product.labels(shot, shots);
            let comparison = match endpoints {
                (Some(first), Some(last)) if recent.delta => {
                    format!("ΔQ = last − first · fits {first}, {last}")
                }
                (Some(first), Some(last)) => format!("First {first} · last {last}"),
                (Some(first), None) => format!("Fit {first} · ΔQ needs two fit windows"),
                _ => format!("Select enough turns for two {FIT_TURNS}-turn fits"),
            };
            lines.push(format!("Oldest → newest · {comparison}{mixed}"));
            let values = planes
                .keys()
                .iter()
                .map(|&key| {
                    let fits = by_shot_comparison(plane(shot, key), recent.range);
                    if recent.delta {
                        let dq = fits.delta.map_or("—".into(), |v| format!("{v:+.5}"));
                        format!("{key} ΔQ {dq}")
                    } else {
                        format!("{key} {} → {}", value(fits.first, 5), value(fits.last, 5))
                    }
                })
                .collect::<Vec<_>>();
            lines.push(format!("{} · {provenance}", values.join("  ·  ")));
        }
        View::Trajectory if recent.full_spill => {
            lines.push("Full spill · ensemble trajectory".into());
            let (provenance, mixed) = FitProduct::Fixed.labels(shot, shots);
            lines.push(format!("Injection windows · {provenance}{mixed}"));
        }
        View::Trajectory => {
            let (provenance, mixed) = FitProduct::Early.labels(shot, shots);
            lines.push(format!(
                "{FIT_TURNS}-turn fits every {FIT_STEP} turns · {provenance}{mixed}"
            ));
            if let Some(first) = endpoints.0 {
                lines.extend(fit_lines(planes.keys(), fits, first.center(), width));
            } else {
                lines.push(format!("Select enough turns for a {FIT_TURNS}-turn fit"));
            }
        }
    }
    lines
}

fn trailing_cause(fit: &FitSummary) -> Option<String> {
    if fit.trailing_windows == 0 {
        return None;
    }
    let Some((reason, n)) = &fit.trailing_reason else {
        return Some(format!("reason unrecorded ({0}/{0})", fit.trailing_windows));
    };
    let reason = reason_label(reason);
    let mut label = format!("{reason} ({n}/{})", fit.trailing_windows);
    if fit.tied_reasons {
        label.push_str(" · tied");
    }
    if fit.trailing_unknown > 0 {
        label.push_str(&format!(" · {} unrecorded", fit.trailing_unknown));
    }
    Some(label)
}

fn reason_label(reason: &str) -> String {
    match reason {
        "archive_beam_gate_does_not_cover_window" => "outside archive beam gate".into(),
        "low_bpm_support" => "low BPM support".into(),
        raw => raw.replace('_', " "),
    }
}

fn fit_lines(keys: &[&str], fits: &[FitSummary], first: f64, width: u16) -> Vec<String> {
    let mut lines = Vec::new();
    let compact = width < 58;
    if compact {
        let counts = |f: fn(&FitSummary) -> String| {
            keys.iter()
                .zip(fits)
                .map(|(key, fit)| format!("{key}{}", f(fit)))
                .collect::<Vec<_>>()
                .join(" ")
        };
        lines.push(format!(
            "fits {}",
            counts(|f| format!("{}/{}", f.accepted, f.scheduled))
        ));
        lines.push(format!(
            "archive gaps {}",
            counts(|f| f.archive_gaps.to_string())
        ));
        lines.push(format!(
            "fit rejects {}",
            counts(|f| f.quality_rejects.to_string())
        ));
        if fits.iter().any(|f| f.unknown > 0) {
            lines.push(format!("unknown {}", counts(|f| f.unknown.to_string())));
        }
    }
    let mut peaks = Vec::new();
    for (key, fit) in keys.iter().zip(fits) {
        let last = fit.last_center.map_or_else(
            || "no accepted fit".into(),
            |turn| format!("last @{turn:.1}"),
        );
        let cause = trailing_cause(fit);
        if compact {
            lines.push(format!("{key} {last}"));
            if let Some(cause) = cause {
                lines.push(cause);
            }
        } else {
            let gaps = if fit.archive_gaps == 1 { "gap" } else { "gaps" };
            let rejects = if fit.quality_rejects == 1 {
                "reject"
            } else {
                "rejects"
            };
            let mut counts = format!(
                "{key} {}/{} fits · {} archive beam {gaps} · {} quality {rejects}",
                fit.accepted, fit.scheduled, fit.archive_gaps, fit.quality_rejects
            );
            if fit.unknown > 0 {
                counts.push_str(&format!(" · {} unknown", fit.unknown));
            }
            let ending = match cause {
                Some(cause) => {
                    let scope = if fit.last_center.is_some() {
                        "later windows"
                    } else {
                        "all windows"
                    };
                    format!("{last} · {scope} · {cause}")
                }
                None => last,
            };
            let single = format!("{counts} · {ending}");
            if width_of(&single) <= width {
                lines.push(single);
            } else {
                lines.push(counts);
                lines.push(format!("{key} {ending}"));
            }
        }
        let peak = fit.peak.map_or_else(
            || "—".into(),
            |(delta, turn)| format!("{delta:+.5} @{turn:.1}"),
        );
        peaks.push(format!("{key} {peak}"));
    }
    if compact {
        lines.push(format!("Max |ΔQ| vs @{first:.1}"));
        lines.extend(peaks);
    } else {
        lines.push(format!(
            "Max |ΔQ| vs first @{first:.1} · {}",
            peaks.join(" · ")
        ));
    }
    lines
}

fn active(on: bool) -> Tone {
    if on {
        Tone::On
    } else {
        Tone::Plain
    }
}

fn status_header(
    limit: usize,
    count: usize,
    state: &str,
    selected: Option<(&Shot, usize)>,
    newest_ms: Option<u64>,
    now: f64,
    width: u16,
) -> String {
    let mut lead = format!("Recent injections · {state} · {count}/{limit} beam shots");
    let age = newest_ms
        .map(|ms| (now - ms as f64 / 1000.).max(0.))
        .filter(|age| *age >= 30.)
        .map(|age| {
            if age >= 3600. {
                format!("{:.1}h", age / 3600.)
            } else if age >= 60. {
                format!("{:.0}m", age / 60.)
            } else {
                format!("{age:.0}s")
            }
        });
    let mut tail = age
        .as_ref()
        .map_or(String::new(), |a| format!(" · newest {a} ago"));
    let width = usize::from(width);
    if lead.chars().count() + tail.chars().count() > width {
        lead = format!("{state} · {count}/{limit}");
        if lead.chars().count() + tail.chars().count() > width {
            tail = age.map_or(String::new(), |a| format!(" · {a}"));
        }
    }
    if let Some((shot, i)) = selected {
        let stamp = bpm_registry::files::utc_stamp(shot.source_time_ms as f64 / 1000.);
        let time = stamp
            .split_once('T')
            .map_or(stamp.as_str(), |(_, time)| time);
        let remaining = width.saturating_sub(lead.chars().count() + tail.chars().count());
        let slot = format!(" · #{}", i + 1);
        let minute = &time[..4]; // utc_stamp ends with HHMMSSZ
        for suffix in [
            format!("{slot} {stamp}"),
            format!("{slot} {time}"),
            format!("{slot} {minute}Z"),
            slot,
        ] {
            if suffix.chars().count() <= remaining {
                lead.push_str(&suffix);
                break;
            }
        }
    }
    lead.push_str(&tail);
    lead
}

fn render_edit(frame: &mut Frame, area: Rect, top: u16, edit: &Edit) {
    line(
        frame,
        area,
        top,
        &format!(
            "{} > {}  ·  {}",
            edit.label(),
            edit.text,
            if edit.invalid {
                "Check range or value"
            } else {
                "Enter apply  Esc cancel"
            }
        ),
        if edit.invalid {
            theme::WARN
        } else {
            theme::ACCENT
        },
    );
}

pub(in crate::views::dring::tune) fn render(
    t: &mut TuneState,
    ui: &mut Ui,
    frame: &mut Frame,
    area: Rect,
    now: f64,
) {
    let r = &t.recent;
    if r.archived.is_some() {
        archived::render(t, ui, frame, area);
        return;
    }
    let tune_flags: Vec<_> = r
        .visible()
        .filter(|_| r.show_tune_flags())
        .into_iter()
        .flat_map(|snapshot| {
            snapshot
                .shots
                .iter()
                .map(|shot| shot.tune_flag(r.vertical_minimum()))
        })
        .collect();
    let mut top = toolbar(t, ui, frame, area, &tune_flags);
    let count = r.visible().map_or(0, |s| s.shots.len());
    let state = if r.local_replay {
        if r.paused() {
            "LOCAL REPLAY · PAUSED"
        } else {
            "LOCAL REPLAY"
        }
    } else if r.paused() {
        "PAUSED"
    } else if r.visible().is_none() {
        "LOADING"
    } else if r.message.is_some() {
        "RECORDED"
    } else {
        "LIVE"
    };
    let selection = r.selected_index();
    let selected = r
        .visible()
        .and_then(|s| selection.and_then(|i| s.shots.get(i)));
    let newest = r
        .visible()
        .filter(|_| !r.local_replay)
        .and_then(|s| s.shots.last())
        .map(|shot| shot.source_time_ms);
    let header = status_header(
        r.limit,
        count,
        state,
        selected.zip(selection),
        newest,
        now,
        area.width,
    );
    line(
        frame,
        area,
        top,
        &header,
        if state == "LIVE" {
            theme::OK
        } else {
            theme::WARN
        },
    );
    top += 1;
    if let Some(edit) = &r.edit {
        render_edit(frame, area, top, edit);
        top += 1;
    }
    if let Some(message) = &r.message {
        line(frame, area, top, message, theme::WARN);
        top += 1;
    }
    let Some(snapshot) = r.visible() else {
        if r.message.is_none() {
            line(frame, area, top, "Loading recent injections…", theme::DIM);
        }
        return;
    };
    if snapshot.shots.is_empty() {
        line(
            frame,
            area,
            top,
            "No beam-confirmed injections in history",
            theme::DIM,
        );
        return;
    }
    let Some(shot) = selected else { return };
    let keys = t.planes.keys();
    let fits: Vec<_> = if r.view == View::Trajectory && !r.full_spill {
        keys.iter()
            .map(|key| plane(shot, key).fit_summary(r.range, shot.early_tune_evidence.as_deref()))
            .collect()
    } else {
        Vec::new()
    };
    for item in selection_info(shot, &snapshot.shots, r, t.planes, &fits, area.width) {
        if width_of(&item) <= area.width {
            line(frame, area, top, &item, theme::FG);
            top += 1;
        } else {
            for part in wrap(&item, area.width) {
                line(frame, area, top, &part, theme::FG);
                top += 1;
            }
        }
    }
    let plots = Rect::new(
        area.x,
        area.y + top,
        area.width,
        area.height.saturating_sub(top),
    );
    if plots.height < 4 {
        return;
    }
    for (index, &key) in keys.iter().enumerate() {
        let graph = plane_area(plots, keys.len(), index);
        draw_plane(frame, graph, ui, t, key, fits.get(index), &tune_flags);
    }
}

fn plane_area(area: Rect, count: usize, index: usize) -> Rect {
    if count == 1 {
        return area;
    }
    if area.height < 14 && area.width >= 56 {
        let w = area.width / 2;
        if index == 0 {
            Rect { width: w, ..area }
        } else {
            Rect::new(area.x + w, area.y, area.width - w, area.height)
        }
    } else {
        let h = area.height / 2;
        if index == 0 {
            Rect { height: h, ..area }
        } else {
            Rect::new(area.x, area.y + h, area.width, area.height - h)
        }
    }
}

/// A curve may use actual floating-point turn centers or a regular shot/BPM grid.
struct Curve {
    label: &'static str,
    color: Color,
    xs: Vec<f64>,
    ys: Vec<f64>,
}

impl Curve {
    fn trace(&self, offset: f64) -> DenseTrace<'_> {
        let mut trace = DenseTrace::line(self.label, self.color, &self.ys).offset(offset);
        if !self.xs.is_empty() {
            trace = trace.coordinates(&self.xs);
        }
        if self.label.is_empty() {
            trace = trace.quiet();
        }
        trace
    }
}

fn early_curve(plane: &Plane, range: TurnRange, color: Color) -> Curve {
    let (xs, ys) = range
        .fits()
        .map(|window| (window.center(), plane.fitted_q(window).unwrap_or(f64::NAN)))
        .unzip();
    Curve {
        label: "",
        color,
        xs,
        ys,
    }
}

fn by_shot_curves(shots: &[Shot], key: &str, recent: &Recent) -> Vec<Curve> {
    let values = |read: fn(Comparison) -> Option<f64>| {
        shots
            .iter()
            .map(|s| read(by_shot_comparison(plane(s, key), recent.range)).unwrap_or(f64::NAN))
            .collect()
    };
    let color = plane_color(key);
    if recent.delta {
        vec![Curve {
            label: "",
            color,
            xs: vec![],
            ys: values(|q| q.delta),
        }]
    } else {
        vec![
            Curve {
                label: "First",
                color,
                xs: vec![],
                ys: values(|q| q.first),
            },
            Curve {
                label: "Last",
                color: theme::OK,
                xs: vec![],
                ys: values(|q| q.last),
            },
        ]
    }
}

fn flag_color(flag: Option<TuneFlag>, key: &str) -> Option<Color> {
    match flag {
        Some(TuneFlag::Both) => Some(theme::OK),
        Some(TuneFlag::Vertical) if key == "V" => Some(theme::ORBIT_V),
        _ => None,
    }
}

fn overlay_curves(
    snapshot: &Snapshot,
    key: &str,
    recent: &Recent,
    selected: usize,
    tune_flags: &[Option<TuneFlag>],
) -> Vec<Curve> {
    let shots = &snapshot.shots;
    let newest = shots.len() - 1;
    let base = plane_color(key);
    let mut curves = Vec::new();
    let color_for = |i| flag_color(tune_flags.get(i).copied().flatten(), key);
    let layers = |flagged| {
        (0..shots.len()).filter(move |&i| i != selected && color_for(i).is_some() == flagged)
    };
    // Keep flagged shots above the ghosts, with the selected trace on top.
    for i in layers(false)
        .chain(layers(true))
        .chain(std::iter::once(selected))
    {
        let p = plane(&shots[i], key);
        let color = if i == selected && i != newest {
            theme::WARN
        } else if let Some(color) = color_for(i) {
            color
        } else if i == newest {
            base
        } else {
            fade(base, ghost_keep(newest - i - 1, newest))
        };
        if recent.view == View::Orbit {
            curves.push(Curve {
                label: "",
                color,
                xs: vec![],
                ys: p.orbit.iter().map(|v| v.unwrap_or(f64::NAN)).collect(),
            });
        } else if recent.full_spill {
            if !p.trajectory.is_empty() {
                let (xs, ys) = p
                    .trajectory
                    .iter()
                    .map(|(t, q)| (*t, q.unwrap_or(f64::NAN)))
                    .unzip();
                curves.push(Curve {
                    label: "",
                    color,
                    xs,
                    ys,
                });
            }
            // Short horizontal segments locate each prompt estimate over precisely
            // its measured window. The NaN keeps the unmeasured interval blank.
            if p.early.is_some() || p.late.is_some() {
                let early = p.early.unwrap_or(f64::NAN);
                let late = p.late.unwrap_or(f64::NAN);
                curves.push(Curve {
                    label: "",
                    color,
                    xs: [
                        EARLY_TURNS[0],
                        EARLY_TURNS[1],
                        EARLY_TURNS[1] + 1,
                        LATE_TURNS[0],
                        LATE_TURNS[1],
                    ]
                    .into_iter()
                    .map(f64::from)
                    .collect(),
                    ys: vec![early, early, f64::NAN, late, late],
                });
            }
        } else if !p.early_trajectory.is_empty() {
            curves.push(early_curve(p, recent.range, color));
        }
    }
    curves
}

fn draw_plane(
    frame: &mut Frame,
    area: Rect,
    ui: &mut Ui,
    t: &mut TuneState,
    key: &str,
    fits: Option<&FitSummary>,
    tune_flags: &[Option<TuneFlag>],
) {
    let r = &t.recent;
    let Some(snapshot) = r.visible() else { return };
    let state = if key == "H" {
        &mut t.recent_plots.horizontal
    } else {
        &mut t.recent_plots.vertical
    };
    let selected = r.selected_index().unwrap_or(snapshot.shots.len() - 1);
    let by_shot = r.view == View::ByShot;
    let curves = if by_shot {
        by_shot_curves(&snapshot.shots, key, r)
    } else {
        overlay_curves(snapshot, key, r, selected, tune_flags)
    };
    let names = if key == "H" {
        &snapshot.bpms.h
    } else {
        &snapshot.bpms.v
    };
    let (state, title, x_auto, axis) = match r.view {
        View::ByShot => {
            let (plot, unit) = if r.delta {
                (&mut state.delta, "ΔQ")
            } else {
                (&mut state.trend, "Q")
            };
            (
                plot,
                format!("{key} {unit} by shot"),
                [1., r.limit.max(2) as f64],
                XAxis::Index,
            )
        }
        View::Trajectory if r.full_spill => {
            let right = curves.iter().filter_map(|c| c.xs.last()).copied().fold(
                f64::from(LATE_TURNS[1]).max(state.trajectory.x_now()[1]),
                f64::max,
            );
            (
                &mut state.trajectory,
                format!("{key} Q vs stored turn"),
                [1., right],
                XAxis::Index,
            )
        }
        View::Trajectory => (
            &mut state.early_trajectory,
            format!("{key} Q vs stored turn"),
            [
                f64::from(r.range.start),
                f64::from(r.range.end.max(r.range.start + 1)),
            ],
            XAxis::Index,
        ),
        View::Orbit => (
            &mut state.orbit,
            format!("{key} position (mm) vs BPM"),
            [0., names.len().saturating_sub(1).max(1) as f64],
            XAxis::Names {
                names,
                colors: &[],
                word: "BPM",
            },
        ),
    };
    let x_offset = if by_shot { 1. } else { 0. };
    let data = DensePlot {
        title,
        title_color: plane_color(key),
        badges: badges(
            r,
            snapshot,
            key,
            selected,
            fits,
            tune_flags.get(selected).copied().flatten(),
        ),
        traces: curves.iter().map(|c| c.trace(x_offset)).collect(),
        x_auto,
        x_axis: axis,
        highlight: by_shot.then_some(selected),
        scale_color: None,
    };
    if let Some(fits) = fits {
        state.render_with_highlight_x(frame, area, &data, fits.peak.map(|(_, turn)| turn));
    } else {
        state.render(frame, area, &data);
    }
    if by_shot {
        trend_hits(ui, area, state, snapshot.shots.len());
    }
}

fn badges(
    r: &Recent,
    snapshot: &Snapshot,
    key: &str,
    selected: usize,
    fits: Option<&FitSummary>,
    tune_flag: Option<TuneFlag>,
) -> Vec<(String, Color)> {
    if r.view == View::ByShot {
        return Vec::new();
    }
    let p = plane(&snapshot.shots[selected], key);
    let (label, color) = if selected + 1 == snapshot.shots.len() {
        ("Newest", plane_color(key))
    } else {
        ("Selected", theme::WARN)
    };
    let mut badges = Vec::new();
    if r.view == View::Orbit && key == "H" && p.orbit.get(orbit_order::hp201_slot()) == Some(&None)
    {
        let tone = if p.orbit.iter().any(Option::is_some) {
            theme::WARN
        } else {
            theme::DIM
        };
        badges.push(("HP201 gap".into(), tone));
    }
    badges.push((label.to_owned(), color));
    if let Some(color) = flag_color(tune_flag, key) {
        let label = match tune_flag {
            Some(TuneFlag::Both) => "Complete H+V",
            _ if fits.is_some_and(|fit| fit.accepted == FULL_TUNE_FIT_COUNT) => "Complete V",
            _ => "Good V",
        };
        badges.push((label.into(), color));
    }
    if r.view == View::Trajectory {
        if let Some(fit) = fits {
            if fit.scheduled > 0 {
                badges.push((
                    format!("{}/{} fits", fit.accepted, fit.scheduled),
                    theme::DIM,
                ));
            }
        } else if p.trajectory.is_empty() {
            badges.push(("no long trace".into(), theme::DIM));
        } else if p.original_trajectory_points > p.trajectory.len() {
            badges.push((
                format!(
                    "{}/{} centers",
                    p.trajectory.len(),
                    p.original_trajectory_points
                ),
                theme::DIM,
            ));
        }
    }
    badges
}

/// Use the plot's actual graph, excluding numerical labels and the border.
fn trend_hits(ui: &mut Ui, area: Rect, plot: &DensePlotState, count: usize) {
    if area.height < 4 {
        return;
    }
    let y = area.y + 1;
    let mut columns = (area.x..area.right()).filter(|&x| plot.vp.contains(x, y));
    let Some(first) = columns.next() else { return };
    let last = columns.next_back().unwrap_or(first);
    let [lo, hi] = plot.x_now();
    for col in first..=last {
        let fraction = f64::from(col - first) / f64::from((last - first).max(1));
        let slot = (lo + fraction * (hi - lo)).round() as usize;
        if (1..=count).contains(&slot) {
            ui.hits.push((
                Rect::new(col, y, 1, area.height - 3),
                Action::Tune(TuneAction::RecentControl(Control::Select(slot - 1))),
            ));
        }
    }
}

#[cfg(test)]
#[path = "recent_tests.rs"]
mod tests;
