//! The status row, plain text only: the last action's message (or the idle
//! ring), the page's status line. Paused is said by the Pause chip alone.
//! The chips moved to row 1 (`head.rs`).
//! An idle ring (no node triggered lately) says so in plain dim text where a
//! message would go.

use super::super::ui::{fg, put, width_of};
use super::super::DringDashboard;
use super::idle_since;
use crate::theme;
use bpm_registry::dring::status::{
    fmt_age, fmt_clock_utc, seen_change_text, since_seen_change, HB_OK_WITHIN, HB_WARN_WITHIN,
};
use bpm_registry::dring::{orbit_builder_pv, orbit_pv};
use pv_registry::PvStatus;
use ratatui::layout::Rect;
use ratatui::Frame;

/// A status row narrower than this gets the short words.
pub const NARROW: u16 = 60;

impl DringDashboard {
    /// Row 3: message and status, the whole row (the chips are on row 1).
    pub(crate) fn status_row(&mut self, f: &mut Frame, r: Rect) {
        let end = r.x + r.width;
        let narrow = r.width < NARROW;
        let mut x = r.x;
        if let Some(m) = self.state.ops.fresh_message(self.state.now) {
            let used = put(f, x, r.y, end - x, m, fg(theme::ACCENT));
            x = (x + used + 3).min(end);
        } else if let Some(t) = idle_since(&self.state) {
            let m = if narrow {
                format!("idle since {}", fmt_clock_utc(t))
            } else {
                format!(
                    "ring idle \u{b7} no acquisitions since {} UTC",
                    fmt_clock_utc(t)
                )
            };
            let used = put(f, x, r.y, end - x, &m, fg(theme::DIM));
            x = (x + used + 3).min(end);
        }
        super::flush_log(&mut self.state);
        let rest = Rect {
            x,
            width: end - x,
            ..r
        };
        self.status_line(f, rest);
    }

    /// The orbit's state, the builder's heartbeat and any orbit notice. When
    /// the first two do not fit, a cycle that arrived reads `event HH:MM:SS`
    /// (live, if that fits) or nothing (paused, or no room), so the heartbeat
    /// always shows.
    fn status_line(&self, frame: &mut Frame, area: Rect) {
        let s = &self.state;
        let hb = s.feed.seen(&orbit_builder_pv("HEARTBEAT"));
        let (beat, beat_c) = match since_seen_change(hb, s.now, HB_OK_WITHIN) {
            None => ("builder \u{2014}".to_string(), theme::DIM),
            Some(a) if a < HB_OK_WITHIN => ("builder beating".to_string(), theme::OK),
            Some(a) if a < HB_WARN_WITHIN => {
                (format!("builder: no beat in {}", fmt_age(a)), theme::WARN)
            }
            Some(a) => (
                format!("builder stopped: no beat in {}", fmt_age(a)),
                theme::ALERT,
            ),
        };
        let name = s.orbit.name();
        let pos = orbit_pv(&name, "POSITION");
        let (orbit, c) = match s.feed.sample(&pos).map(|x| x.status) {
            None | Some(PvStatus::NeverConnected) => (format!("waiting for {pos}"), theme::DIM),
            Some(PvStatus::Disconnected) => (format!("{pos} lost"), theme::ALERT),
            Some(PvStatus::TypeUnsupported) => (format!("{pos}: unsupported type"), theme::ALERT),
            Some(PvStatus::Connected) => match s.orbit.event_time {
                None => (format!("{name}: no cycle yet"), theme::DIM),
                Some(t) => {
                    let full = format!(
                        "event {} \u{b7} orbit {}",
                        fmt_clock_utc(t),
                        seen_change_text(s.orbit.seen, s.now)
                    );
                    let short = format!("event {}", fmt_clock_utc(t));
                    let fits = |t: &str| width_of(t) + 3 + width_of(&beat) <= area.width;
                    // The heartbeat outlives the event words: paused, the
                    // Pause chip carries the time; idle, so does the idle text.
                    let text = if fits(&full) {
                        full
                    } else if !s.ops.live.is_paused() && fits(&short) {
                        short
                    } else {
                        String::new()
                    };
                    (text, theme::FG)
                }
            },
        };
        let used = put(frame, area.x, area.y, area.width, &orbit, fg(c));
        let x = if used > 0 { area.x + used + 3 } else { area.x };
        let right = area.x + area.width;
        let used = put(frame, x, area.y, right.saturating_sub(x), &beat, fg(beat_c));
        if let Some(n) = &s.orbit.notice {
            let x = x + used + 3;
            put(
                frame,
                x,
                area.y,
                right.saturating_sub(x),
                n,
                fg(theme::WARN),
            );
        }
    }
}
