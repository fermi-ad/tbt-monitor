use super::Plane;
use super::{
    active, early_curve, evidence_label, flag_color, line, plane, plane_area, plane_color,
    reason_label, render_edit, toolbar_row, wrap, Control, DensePlot, FitProduct, FitSummary,
    Frame, Planes, Rect, Tone, TuneAction, TuneFlag, TuneState, TurnRange, Ui, XAxis,
    FULL_TUNE_FIT_COUNT,
};
use crate::theme;
use crate::views::dring::tune::recent::FitMode;
use std::cmp::Reverse;

const RANGE: TurnRange = TurnRange::FIRST_1000;

fn archive_evidence(evidence: &str) -> &str {
    match evidence {
        "recorded" => "recorded fit evidence",
        "retained_numeric_prefix" => "retained numeric intensity prefix",
        "retained_threshold_mask" => "retained beam threshold mask",
        "recovered_exact_intensity" => "recovered exact paired intensity",
        "unavailable" => "beam evidence unavailable",
        other => evidence_label(other),
    }
}

fn plane_details(key: &str, fit: &FitSummary, plane: &Plane, mode: FitMode) -> [String; 2] {
    let mut counts = format!("{key} {}/{} fits", fit.accepted, fit.scheduled);
    if fit.archive_gaps > 0 {
        counts.push_str(&format!(" · {} beam gaps", fit.archive_gaps));
    }
    if fit.quality_rejects > 0 {
        let reject_label = if mode == FitMode::PositionOnly {
            "position quality rejects"
        } else {
            "quality rejects"
        };
        counts.push_str(&format!(" · {} {reject_label}", fit.quality_rejects));
    }
    if fit.unknown > 0 {
        counts.push_str(&format!(" · {} unrecorded", fit.unknown));
    }
    let mut reason_counts: Vec<_> = match mode {
        FitMode::BeamVerified => fit
            .archive_reasons
            .iter()
            .map(|(reason, count)| (reason, *count))
            .collect(),
        FitMode::PositionOnly => plane
            .position_quality_reasons
            .iter()
            .filter(|(_, count)| **count > 0)
            .map(|(reason, &count)| (reason, count))
            .collect(),
    };
    reason_counts.sort_by_key(|(_, count)| Reverse(*count));
    let limit = match mode {
        FitMode::BeamVerified => 2,
        FitMode::PositionOnly => reason_counts.len(),
    };
    let mut reasons: Vec<_> = reason_counts
        .iter()
        .take(limit)
        .map(|(reason, count)| {
            let label = match reason.as_str() {
                "missing_paired_intensity" => "paired intensity unavailable".into(),
                _ => reason_label(reason),
            };
            format!("{label} ({count})")
        })
        .collect();
    if reason_counts.len() > limit {
        reasons.push(format!("+{} more", reason_counts.len() - limit));
    }
    let reasons = if reasons.is_empty() {
        String::new()
    } else {
        format!("{key} {}", reasons.join(" · "))
    };
    [counts, reasons]
}

pub(super) fn render(t: &mut TuneState, ui: &mut Ui, frame: &mut Frame, area: Rect) {
    let archived = t.recent.archived.as_ref().unwrap();
    let mode = archived.mode;
    let control = TuneAction::RecentControl;
    let flag_action = |label, flag| {
        (
            label,
            active(archived.filter == flag),
            control(Control::PreviousFlagged(flag)),
        )
    };
    let both = format!("Both {FULL_TUNE_FIT_COUNT}/{FULL_TUNE_FIT_COUNT} (g)");
    let vertical = format!(
        "V ≥{}/{FULL_TUNE_FIT_COUNT} (v)",
        t.recent.vertical_minimum()
    );
    let modes = [FitMode::BeamVerified, FitMode::PositionOnly].map(|choice| {
        (
            choice.label(),
            active(mode == choice),
            control(Control::ArchiveMode(choice)),
        )
    });
    let navigation = [
        flag_action(both.as_str(), TuneFlag::Both),
        flag_action(vertical.as_str(), TuneFlag::Vertical),
        (
            "V min (V)",
            Tone::Plain,
            control(Control::EditVerticalMinimum),
        ),
    ];
    let planes = [Planes::X, Planes::Y, Planes::Both]
        .map(|p| (p.label(), active(t.planes == p), TuneAction::Plane(p)));
    let refit =
        archived
            .can_refit()
            .then_some(("Refit (r)", Tone::Plain, control(Control::ArchiveRefit)));
    let restore = archived.can_restore().then_some((
        "Indexed (o)",
        Tone::Plain,
        control(Control::ArchiveRestore),
    ));
    let mut top = toolbar_row(
        ui,
        frame,
        area,
        0,
        [("Live (End)", Tone::Plain, control(Control::Live))]
            .into_iter()
            .chain(modes)
            .chain(navigation)
            .chain(planes)
            .chain(refit)
            .chain(restore),
    );
    line(
        frame,
        area,
        top,
        "Archived fits · Turns 2–1000",
        theme::ACCENT,
    );
    top += 1;
    if mode == FitMode::PositionOnly {
        line(
            frame,
            area,
            top,
            "Exploratory position fits · beam unverified",
            theme::WARN,
        );
        top += 1;
    }
    if let Some(progress) = &archived.progress {
        let indexed = progress.expected.map_or_else(
            || progress.indexed.to_string(),
            |expected| format!("{}/{expected}", progress.indexed),
        );
        let label = if mode == FitMode::PositionOnly {
            "position fits unavailable"
        } else {
            "with evidence gaps"
        };
        line(
            frame,
            area,
            top,
            &format!("{indexed} indexed · {} {label}", progress.unavailable),
            theme::DIM,
        );
        top += 1;
    }
    if let Some(edit) = &t.recent.edit {
        render_edit(frame, area, top, edit);
        top += 1;
    }
    if let Some(message) = &archived.message {
        for detail in wrap(message, area.width).into_iter().take(2) {
            line(frame, area, top, &detail, theme::WARN);
            top += 1;
        }
    }
    let Some(selected) = &archived.selection else {
        if let Some(anchor) = archived.anchor() {
            let stamp = bpm_registry::files::utc_stamp(anchor.source_time_ms as f64 / 1000.0);
            line(
                frame,
                area,
                top,
                &format!("Selected archive · {stamp} · {}", anchor.id),
                theme::FG,
            );
        }
        return;
    };
    let shot = selected.shot();
    let stamp = bpm_registry::files::utc_stamp(shot.source_time_ms as f64 / 1000.0);
    let product = match selected.private_threshold() {
        Some(threshold) => format!("Private refit · {threshold} counts"),
        None if mode == FitMode::BeamVerified => "Indexed".to_owned(),
        None => mode.label().to_owned(),
    };
    line(
        frame,
        area,
        top,
        &format!("{product} · {stamp} · {}", selected.entry.id),
        theme::FG,
    );
    top += 1;
    let evidence = if selected.private_threshold().is_some() {
        shot.early_tune_evidence
            .as_deref()
            .unwrap_or(&selected.entry.evidence)
    } else {
        &selected.entry.evidence
    };
    if mode == FitMode::BeamVerified {
        let mut provenance = format!("Evidence · {}", archive_evidence(evidence));
        if let Some(overlap) = FitProduct::Early.overlap(shot) {
            provenance.push_str(&format!(" · overlap ≥{overlap}"));
        }
        line(frame, area, top, &provenance, theme::DIM);
        top += 1;
        if !selected.entry.refit_available {
            line(
                frame,
                area,
                top,
                "Private refit requires retained numeric intensity",
                theme::DIM,
            );
            top += 1;
        }
    }

    let fits = [shot.h.archived_fit_summary(), shot.v.archived_fit_summary()];
    for (key, fit) in ["H", "V"].into_iter().zip(&fits) {
        for detail in plane_details(key, fit, plane(shot, key), mode)
            .into_iter()
            .filter(|text| !text.is_empty())
        {
            let lines = match mode {
                FitMode::BeamVerified => vec![detail],
                FitMode::PositionOnly => wrap(&detail, area.width),
            };
            for line_text in lines {
                line(frame, area, top, &line_text, theme::FG);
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
    let keys = t.planes.keys();
    let flag = (mode == FitMode::BeamVerified)
        .then(|| shot.tune_flag(t.recent.vertical_minimum()))
        .flatten();
    for (index, &key) in keys.iter().enumerate() {
        let (fit, state) = if key == "H" {
            (&fits[0], &mut t.recent_plots.horizontal.archived_trajectory)
        } else {
            (&fits[1], &mut t.recent_plots.vertical.archived_trajectory)
        };
        let base = plane_color(key);
        let curve = early_curve(
            plane(shot, key),
            RANGE,
            flag_color(flag, key).unwrap_or(base),
        );
        let data = DensePlot {
            title: format!("{key} Q vs stored turn"),
            title_color: base,
            badges: Vec::new(),
            traces: vec![curve.trace(0.0)],
            x_auto: [f64::from(RANGE.start), f64::from(RANGE.end)],
            x_axis: XAxis::Index,
            highlight: None,
            scale_color: None,
        };
        let graph = plane_area(plots, keys.len(), index);
        state.render_with_highlight_x(frame, graph, &data, fit.peak.map(|(_, center)| center));
    }
}
