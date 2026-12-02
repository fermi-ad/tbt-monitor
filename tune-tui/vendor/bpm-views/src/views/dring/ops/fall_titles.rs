//! The waterfall panels' titles: what each shows, in words. A title is a
//! list of coloured runs, so a warning word can be amber.

use super::super::state::DringState;
use super::fall::PLANES;
use crate::theme;
use bpm_registry::dring::bpm_at;
use bpm_registry::dring::tbt_tune::{q_text, BAND};
use bpm_registry::dring::tune_result::pv;
use ratatui::style::Color;

pub type Runs = Vec<(String, Color)>;

/// `Tune H HP101 · Q 0.334→0.336 (or 0.666→0.664) · window 1024 · band
/// 0.05–0.50`, or `· no clear tune line`: the Q first, so a narrow panel
/// keeps it (the window is on the control row too).
pub fn local(s: &DringState, k: usize) -> Runs {
    let f = &s.ops.fall;
    let p = &f.panels[k];
    let mut t = format!("Tune {}", PLANES[k]);
    if let Some(i) = p.bpm {
        t.push_str(&format!(" {}", bpm_at(i)));
    }
    if let Ok(rows) = &p.rows {
        let q: Vec<f64> = rows.iter().filter_map(|r| r.q).collect();
        match (q.first(), q.last()) {
            (Some(a), Some(b)) => t.push_str(&format!(
                " \u{b7} Q {a:.3}\u{2192}{b:.3} (or {:.3}\u{2192}{:.3})",
                1.0 - a,
                1.0 - b
            )),
            _ => t.push_str(" \u{b7} no clear tune line"),
        }
    }
    if p.bpm.is_some() {
        t.push_str(&format!(" \u{b7} window {}", f.window));
    }
    if p.rows.is_ok() {
        t.push_str(&format!(
            " \u{b7} band {:.2}\u{2013}{:.2}",
            BAND.q[0], BAND.q[1]
        ));
    }
    vec![(t, theme::FG)]
}

/// Words for a server that is not answering as it should, or a result that
/// is not current (PR #10's freshness rules): live while paused, since
/// health is never held.
pub fn health(s: &DringState) -> Option<&'static str> {
    let feed = &s.feed;
    let srv = &s.ops.fall.server;
    if !srv.connected(feed) {
        return Some("RESULT disconnected");
    }
    if srv.invalid(feed) {
        return Some("RESULT invalid");
    }
    match feed.int(&pv("STATE")) {
        Some(4) => return Some("server error"),
        Some(5) => return Some("no source"),
        Some(3) => return Some("stale"),
        Some(1 | 2) => {}
        _ => return Some("server state unknown"),
    }
    if let Some(r) = srv.ok_result() {
        if r.source_time_ms == 0 {
            return Some("no source");
        }
        if r.source_time_ms as f64 > s.now * 1000.0 + 25.0 {
            return Some("future source");
        }
        if source_age_ms(s).is_some_and(|a| a > r.stale_after_ms()) {
            return Some("stale");
        }
    }
    let beat = feed.sample(&pv("HEARTBEAT"));
    let beating =
        beat.is_some_and(|b| b.connected() && b.seen.is_some_and(|x| s.now - x.changed <= 5.0));
    (!beating).then_some("server silent")
}

/// How old the measured acquisition is, in ms: the larger of the result's
/// own stamp and the server's `SOURCE_AGE_MS` carried forward.
pub fn source_age_ms(s: &DringState) -> Option<f64> {
    let now = s.now;
    let from_result = match &s.ops.fall.server.result {
        Some(Ok(r)) if r.source_time_ms > 0 => {
            Some((now * 1000.0 - r.source_time_ms as f64).max(0.0))
        }
        _ => None,
    };
    let from_server = s
        .feed
        .sample(&pv("SOURCE_AGE_MS"))
        .and_then(|x| x.scalar().map(|a| a + (now - x.arrived).max(0.0) * 1000.0));
    match (from_result, from_server) {
        (Some(a), Some(b)) => Some(a.max(b)),
        (a, b) => a.or(b),
    }
}

/// `Tune H server · <health> · age <s> · <synthetic> · <state> · Q <q> (or
/// <1-q>) · <used> turns · <fit> windows · gen <generation>`: the health word
/// and age first, so a narrow panel keeps them (narrower than [`WIDE`]:
/// `H server · stale · 40s old · …`). Health and `synthetic` are amber.
pub fn server(s: &DringState, k: usize, width: u16) -> Runs {
    let fg = theme::FG;
    let narrow = width < WIDE;
    let lead = if narrow {
        format!("{} server", PLANES[k])
    } else {
        format!("Tune {} server", PLANES[k])
    };
    let mut runs: Runs = vec![(lead, fg)];
    let sep = || (" \u{b7} ".to_string(), theme::FG);
    if let Some(h) = health(s) {
        runs.push(sep());
        runs.push((h.into(), theme::WARN));
    }
    if let Some(a) = source_age_ms(s) {
        let a = a / 1000.0;
        let age = if narrow {
            format!("{a:.0}s old")
        } else {
            format!("age {a:.1} s")
        };
        runs.push(sep());
        runs.push((age, fg));
    }
    let Some(r) = s.ops.fall.server.ok_result() else {
        return runs;
    };
    if r.synthetic {
        runs.push(sep());
        runs.push(("synthetic".into(), theme::WARN));
    }
    let Some(p) = s.ops.fall.server.plane(k) else {
        return runs;
    };
    let q =
        p.q.filter(|q| q.is_finite())
            .map_or("no Q".to_string(), q_text);
    runs.push((
        format!(
            " \u{b7} {} \u{b7} {q} \u{b7} {} turns \u{b7} {} windows \u{b7} gen {}",
            p.state, p.used_turns, p.fit_windows, r.generation
        ),
        fg,
    ));
    runs
}

/// A Server panel at least this wide gets the long title.
pub const WIDE: u16 = 50;

/// What a Server panel says instead of a picture, if anything.
pub fn server_note(s: &DringState, k: usize) -> Option<String> {
    let srv = &s.ops.fall.server;
    let plane = PLANES[k];
    match &srv.result {
        None if srv.connected(&s.feed) => Some("waiting for DR:BPM:TUNE:RESULT".into()),
        None => Some(super::server_tune::UNAVAILABLE.into()),
        // The last good picture stays, dim; the title says it is invalid.
        Some(Err(_)) if !srv.panels[k].rows.is_empty() => None,
        Some(Err(e)) => Some(format!("server RESULT invalid: {e}")),
        Some(Ok(_)) => match srv.plane(k) {
            None => Some(format!("no {plane} plane in the server's RESULT")),
            Some(p) if p.windows.is_empty() => {
                Some(format!("the server sent no {plane} windows ({})", p.state))
            }
            Some(_) => None,
        },
    }
}
