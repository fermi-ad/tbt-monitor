//! The fast readout has its own source clock. Pinned selections read only
//! their exact saved product, including private position-only replays.
use super::{line, plane_color, value, Feed, TuneState};
use crate::{injection_receipts, theme};
use bpm_registry::dring::{
    injection::{
        fixed_fit_overlap, Measurement, Publication, EARLY_TURNS, LATE_TURNS, RESULT_LEAF,
    },
    tune_result::pv,
};
use ratatui::{layout::Rect, Frame};

struct Readout<'a> {
    status: &'static str,
    id: &'a str,
    source: u64,
    publication: Option<&'a Publication>,
    product: Option<&'a Measurement>,
    note: &'a str,
    qualified: bool,
}

impl<'a> Readout<'a> {
    fn empty(status: &'static str, note: &'a str) -> Self {
        Self {
            status,
            note,
            id: "",
            source: 0,
            publication: None,
            product: None,
            qualified: false,
        }
    }
}

fn selection<'a>(t: &'a TuneState, feed: &Feed, now: u64) -> Readout<'a> {
    if t.browser.following && t.browser.export_pin.is_none() {
        if feed.text(&pv(RESULT_LEAF)).is_none() {
            return Readout::empty("DISCONNECTED", "Waiting for the fast injection monitor");
        }
        let p = match t.injection.as_ref() {
            Some(Ok(p)) => p,
            Some(Err(message)) => return Readout::empty("INVALID", message),
            None => return Readout::empty("WAITING", ""),
        };
        let status = p.status(now);
        let product = p.measurement();
        return Readout {
            status,
            id: &p.acquisition_id,
            source: p.source_time_ms,
            publication: Some(p),
            product,
            note: if product.is_none() {
                p.warnings.first().map_or("", String::as_str)
            } else {
                ""
            },
            qualified: status == "LIVE",
        };
    }
    let Some(r) = &t.result else {
        return Readout::empty("HELD", "No capture selected");
    };
    let replay = t.browser.origin == super::super::browser::Origin::Replay;
    let product = r
        .injection
        .as_ref()
        .filter(|m| m.matches(&r.acquisition_id, r.source_time_ms));
    let beam = if replay {
        "archive_gate"
    } else {
        "paired_live_intensity"
    };
    let qualified_mode = replay || product.is_some_and(Measurement::qualified_mode);
    let qualified =
        product.is_some_and(|m| m.beam_evidence == beam) && qualified_mode && !r.synthetic;
    let note = match (&r.injection, product) {
        (None, _) => "No injection result in this capture",
        (Some(_), None) => "Injection identity or schema mismatch",
        _ if r.synthetic => "Synthetic capture",
        _ if !qualified_mode => "Missing qualified mode evidence",
        _ if !qualified => "Missing qualified beam evidence",
        _ => "",
    };
    Readout {
        status: if replay { "REPLAY" } else { "SAVED" },
        id: &r.acquisition_id,
        source: r.source_time_ms,
        publication: None,
        product,
        note,
        qualified,
    }
}

pub(super) fn render(
    t: &TuneState,
    feed: &Feed,
    now: f64,
    f: &mut Frame,
    area: Rect,
    mut row: u16,
) -> u16 {
    let now = (now * 1000.0) as u64;
    let s = selection(t, feed, now);
    let mut title = format!("INJECTION {}", s.status);
    if !s.id.is_empty() {
        title.push_str(&format!(" · id {}", s.id));
    }
    if let Some(p) = s.publication {
        title.push_str(&format!(" · pub {}", p.published_at_ms));
        if !s.id.is_empty() && p.published_at_ms > 0 && row < area.height {
            injection_receipts::banner(area.x, area.y + row, &title, s.id, p.published_at_ms);
        }
    }
    line(
        f,
        area,
        row,
        &title,
        if s.qualified { theme::FG } else { theme::WARN },
    );
    row += 1;
    if s.product.is_some() || !s.note.is_empty() || s.source != 0 {
        let mut context = if s.source == 0 {
            String::new()
        } else {
            format!(
                "Age {:.1}s · ",
                now.saturating_sub(s.source) as f64 / 1000.0
            )
        };
        if !s.note.is_empty() {
            context.push_str(s.note);
            if s.product.is_some() {
                context.push_str(" · ");
            }
        }
        if let Some(m) = s.product {
            let [e0, e1] = EARLY_TURNS;
            let [l0, l1] = LATE_TURNS;
            let overlap = fixed_fit_overlap(&m.algorithm).unwrap_or("—");
            let beam = match m.beam_evidence.as_str() {
                "paired_live_intensity" => "paired live",
                "archive_gate" => "archive gate",
                other => other,
            };
            context.push_str(&format!(
                "E {e0}–{e1} / L {l0}–{l1} · overlap ≥{overlap} · {beam} · BPM/digitizers"
            ));
        }
        line(f, area, row, &context, theme::DIM);
        row += 1;
    }
    if let Some(m) = s.product {
        for &key in t.planes.keys() {
            let Some(p) = m.planes.get(key) else {
                line(
                    f,
                    area,
                    row,
                    &format!("{key} ΔQ — · missing plane"),
                    theme::WARN,
                );
                row += 1;
                continue;
            };
            let dq = p.accepted().filter(|_| s.qualified);
            let prefix = format!("{key} ΔQ {}", dq.map_or("—".into(), |v| format!("{v:+.5}")));
            // Each window retains its own contributor counts. Only accepted
            // readouts carry numbers in the compact operator view.
            let mut text = format!(
                "{prefix} · E {} {}/{} · L {} {}/{}",
                value(p.early.q.filter(|_| dq.is_some()), 5),
                p.early.n_channels,
                p.early.n_digitizers,
                value(p.late.q.filter(|_| dq.is_some()), 5),
                p.late.n_channels,
                p.late.n_digitizers
            );
            if let Some(reason) = p.reasons.first() {
                text.push_str(&format!(" · {} · {reason}", p.state));
            } else if dq.is_none() {
                let reason = if s.qualified { &p.state } else { s.status };
                text.push_str(&format!(" · {reason}"));
            }
            line(
                f,
                area,
                row,
                &text,
                if dq.is_some() {
                    plane_color(key)
                } else {
                    theme::WARN
                },
            );
            if s.status == "LIVE" && dq.is_some() && row < area.height {
                injection_receipts::plane(key, area.y + row, &prefix);
            }
            row += 1;
        }
    }
    row
}

pub(super) fn details(t: &TuneState, feed: &Feed, now: f64) -> Vec<String> {
    let s = selection(t, feed, (now * 1000.0) as u64);
    let mut lines = vec![format!(
        "Injection {} · {} · source {} ms · {}",
        s.status, s.id, s.source, s.note
    )];
    if let Some(m) = s.product {
        if let Some(overlap) = fixed_fit_overlap(&m.algorithm) {
            lines.push(format!("{} · lattice overlap ≥{overlap}", m.algorithm));
        }
        for &key in t.planes.keys() {
            let Some(p) = m.planes.get(key) else { continue };
            lines.push(format!(
                "{key} · {} · {} · {}",
                p.state,
                m.beam_evidence,
                p.reasons.join(", ")
            ));
            for (name, w) in [("early", &p.early), ("late", &p.late)] {
                lines.push(format!(
                    "{key} {name} turns {}–{} · candidate {} · {} channels / {} digitizers",
                    w.turn_start_1,
                    w.turn_stop_1,
                    value(w.candidate_q, 5),
                    w.n_channels,
                    w.n_digitizers
                ));
            }
        }
    }
    lines
}
