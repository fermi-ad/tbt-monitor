//! The TBT event arm both pages share: the user names a TCLK event and arms
//! (Off / Single / Live); only complete shots of that event are shown. The
//! matching is `bpm_registry::event_arm`'s; this keeps the mode, the event,
//! the shown shot and the status, takes updates as the feed drains them, and
//! names the PVs it needs (the clock PV and each group's header PV) while
//! armed. Off is the page as it was: nothing subscribed, nothing kept.

use bpm_registry::event_arm::{
    clock_pv, clock_time, header_time, parse_code, status_text_units, utc_date_time_ms, utc_hms_ms,
    Group, Matcher, Mode, Ns, Outcome, Rule, Shot, Status, KEEP,
};
use pv_registry::PvValue;
use std::sync::Arc;
use std::time::{SystemTime, UNIX_EPOCH};

pub struct Arm {
    pub mode: Mode,
    pub code: u8,
    pub shown: Option<Shot>,
    pub status: Status,
    /// Picks that serve no live arrays, named on the status line.
    pub no_live: Vec<&'static str>,
    /// Said after the status (the Delivery Ring's trigger event).
    pub warn: Option<String>,
    /// The event box while open: the hex typed so far.
    pub entry: Option<String>,
    rule: Rule,
    groups: Vec<Group>,
    matcher: Matcher,
    seq: u64,
    dropped_seen: u64,
    /// Count drops from the next tick on (armed, re-armed, re-planned).
    rebase: bool,
    paused: bool,
    /// The shown shot's status, kept under a transient one.
    label: Option<Status>,
    /// The newest armed-event time seen, and the client time of the last tick.
    last_event: Option<Ns>,
    now: f64,
}

/// A wait this long (client seconds) past the last event names it.
const SAY_LAST_AFTER_S: f64 = 5.0;

fn ns(t: SystemTime) -> Option<Ns> {
    t.duration_since(UNIX_EPOCH)
        .ok()
        .and_then(|d| Ns::try_from(d.as_nanos()).ok())
}

/// The value's elements as u32 words (either shape the transport gives).
fn words(v: &PvValue) -> Option<Vec<u32>> {
    match v {
        PvValue::LongArray(a) => Some(a.iter().map(|x| *x as u32).collect()),
        PvValue::DoubleArray(a) => Some(a.iter().map(|x| *x as i64 as u32).collect()),
        _ => None,
    }
}

impl Arm {
    pub fn new(code: u8, rule: Rule) -> Self {
        Self {
            mode: Mode::Off,
            code,
            shown: None,
            status: Status::Waiting,
            no_live: Vec::new(),
            warn: None,
            entry: None,
            rule,
            groups: Vec::new(),
            matcher: Matcher::new(rule, Vec::new()),
            seq: 0,
            dropped_seen: 0,
            rebase: true,
            paused: false,
            label: None,
            last_event: None,
            now: 0.0,
        }
    }

    pub fn armed(&self) -> bool {
        self.mode != Mode::Off
    }

    /// The clock PVs and each group's header PV; none while Off.
    pub fn pvs(&self) -> Vec<String> {
        if !self.armed() {
            return Vec::new();
        }
        let mut v = self.clocks();
        v.extend(self.groups.iter().filter_map(|g| g.header_pv.clone()));
        v
    }

    pub fn groups(&self) -> &[Group] {
        &self.groups
    }

    /// The armed event's clock PV, then the rule's trigger's (the
    /// Delivery Ring's `$F6`): all must be up to match.
    pub fn clocks(&self) -> Vec<String> {
        let mut v = vec![clock_pv(self.code)];
        if let Some(t) = self.rule.trigger().filter(|t| *t != self.code) {
            v.push(clock_pv(t));
        }
        v
    }

    /// New picks: the shown shot goes, the wait starts again.
    pub fn restart(&mut self, groups: Vec<Group>, no_live: Vec<&'static str>) {
        self.groups = groups;
        self.no_live = no_live;
        self.reset();
    }

    fn reset(&mut self) {
        if self.shown.take().is_some() {
            self.seq += 1;
        }
        self.label = None;
        self.rebase = true;
        self.status = Status::Waiting;
        self.fresh();
    }

    /// A new matcher on the same groups: what was buffered is dropped.
    fn fresh(&mut self) {
        self.matcher = Matcher::new(self.rule, self.groups.clone());
    }

    pub fn set_mode(&mut self, m: Mode) {
        if m != self.mode {
            self.mode = m;
            self.reset();
        }
    }

    pub fn set_code(&mut self, c: u8) {
        if c != self.code {
            self.code = c;
            self.last_event = None;
            self.reset();
        }
    }

    /// Single and a shot shown: nothing more is taken until re-armed.
    pub fn held(&self) -> bool {
        self.mode == Mode::Single && self.shown.is_some()
    }

    /// Single again from a held shot: wait for the next one.
    pub fn rearm(&mut self) {
        self.mode = Mode::Single;
        self.reset();
    }

    /// One publication as the feed drains it.
    pub fn observe(&mut self, pv: &str, v: &PvValue, stamp: Option<SystemTime>, now: f64) {
        if !self.armed() || self.paused || self.held() {
            return;
        }
        let is_trigger = self.rule.trigger().is_some_and(|t| pv == clock_pv(t));
        if pv == clock_pv(self.code) || is_trigger {
            if let Some(t) = words(v).and_then(|w| clock_time(&w)) {
                if pv == clock_pv(self.code) {
                    self.last_event = self.last_event.max(Some(t));
                }
                // A (re)subscription sends the last value, however old: that
                // is history for `last $XX`, never the start of a shot.
                if now - t as f64 / 1e9 > KEEP as f64 / 1e9 {
                    return;
                }
                if pv == clock_pv(self.code) {
                    self.matcher.on_event(t);
                }
                if is_trigger {
                    self.matcher.on_trigger(t, now);
                }
            }
            return;
        }
        let Some(s) = stamp.and_then(ns) else {
            return;
        };
        if self
            .groups
            .iter()
            .any(|g| g.header_pv.as_deref() == Some(pv))
        {
            let bytes: Option<Vec<u8>> = words(v).map(|w| w.iter().map(|x| *x as u8).collect());
            if let Some(h) = bytes.and_then(|b| header_time(&b)) {
                self.matcher.on_header(pv, s, h, now);
            }
        } else if self.groups.iter().any(|g| g.arrays.iter().any(|a| a == pv)) {
            let values = match v {
                PvValue::DoubleArray(a) => a.clone(),
                PvValue::LongArray(a) => a.iter().map(|x| f64::from(*x)).collect(),
                _ => return,
            };
            self.matcher.on_array(pv, s, Arc::new(values), now);
        }
    }

    /// Decides what arrived. True when a new shot is shown. Paused: nothing
    /// is taken; on Live the matcher starts fresh (the shown shot stays).
    pub fn tick(&mut self, now: f64, paused: bool, clock_up: bool, dropped: u64) -> bool {
        if !self.armed() {
            return false;
        }
        self.now = now;
        if paused {
            self.paused = true;
            return false;
        }
        if self.paused {
            self.paused = false;
            self.fresh();
        }
        if self.held() {
            return false;
        }
        if !clock_up {
            self.status = Status::NoClock;
            // Ages out what arrived: nothing can match without the clock.
            let _ = self.matcher.poll(now);
            return false;
        }
        if self.status == Status::NoClock {
            self.status = self.label.clone().unwrap_or(Status::Waiting);
        }
        if self.rebase || dropped < self.dropped_seen {
            self.rebase = false;
            self.dropped_seen = dropped;
        } else if dropped > self.dropped_seen {
            self.dropped_seen = dropped;
            self.status = Status::MissedUpdates;
        }
        let mut new = false;
        for o in self.matcher.poll(now) {
            match o {
                Outcome::Shot(s) => {
                    self.status = Status::Shown {
                        event: s.event,
                        held: self.mode == Mode::Single,
                        groups: s.groups,
                        of: self.groups.len(),
                    };
                    self.label = Some(self.status.clone());
                    self.shown = Some(s);
                    self.seq += 1;
                    new = true;
                    if self.mode == Mode::Single {
                        break;
                    }
                }
                Outcome::Incomplete => self.status = Status::IncompleteSkipped,
            }
        }
        new
    }

    /// The shown shot's array.
    pub fn array(&self, pv: &str) -> Option<&[f64]> {
        self.shown.as_ref()?.arrays.get(pv).map(|a| a.as_slice())
    }

    /// Bumps for every shot shown (and when one is dropped).
    pub fn shot_seq(&self) -> u64 {
        self.seq
    }

    /// Group-shots and event times the matcher keeps (tests).
    pub fn kept(&self) -> (usize, usize) {
        self.matcher.held()
    }

    /// The status words; empty while Off. A shown shot's event and time stay
    /// first, a passing condition (`missed updates`, `no clock`, …) after it;
    /// a long wait names the last time the event fired.
    pub fn text(&self, unit: &str) -> String {
        if !self.armed() {
            return String::new();
        }
        let full =
            |s: &Status| status_text_units(self.code, s, &self.no_live, self.warn.as_deref(), unit);
        match (&self.label, &self.status) {
            (Some(l), s) if s != l && *s != Status::Waiting => {
                let head = status_text_units(self.code, l, &[], None, unit);
                format!("{head} \u{b7} {}", full(s))
            }
            (Some(l), _) => full(l),
            (None, Status::Waiting) => {
                let all = full(&Status::Waiting);
                let core = status_text_units(self.code, &Status::Waiting, &[], None, unit);
                let last = match self.last_event {
                    Some(e) if self.now - e as f64 / 1e9 > SAY_LAST_AFTER_S => {
                        format!(" \u{b7} last ${:02X} {} UTC", self.code, utc_hms_ms(e))
                    }
                    _ => String::new(),
                };
                format!("{core}{last}{}", &all[core.len()..])
            }
            (None, s) => full(s),
        }
    }

    /// The shown shot's event: `($1D, 2026-11-30T23:14:07.537Z)`.
    fn shown_event(&self) -> Option<(String, String)> {
        let s = self.shown.as_ref().filter(|_| self.armed())?;
        Some((format!("${:02X}", self.code), utc_date_time_ms(s.event)))
    }

    /// Copy/Export: `event` and `event_utc` columns first on every row while
    /// a shot is shown; the table as it is otherwise.
    pub fn label(&self, mut t: crate::export::Table) -> crate::export::Table {
        let Some((code, utc)) = self.shown_event() else {
            return t;
        };
        t.headers
            .splice(0..0, ["event".to_string(), "event_utc".to_string()]);
        for row in &mut t.rows {
            row.splice(0..0, [code.clone(), utc.clone()]);
        }
        t
    }

    /// `-ev1D` on an export stem while a shot is shown, else nothing.
    pub fn stem_suffix(&self) -> String {
        if self.shown_event().is_some() {
            format!("-ev{:02X}", self.code)
        } else {
            String::new()
        }
    }

    /// `a`: Off → Single → Live → Off.
    pub fn cycle(&mut self) {
        let m = self.mode.next();
        self.set_mode(m);
    }

    /// A mode chip's click: Single on a held shot re-arms.
    pub fn click_mode(&mut self, m: Mode) {
        if m == Mode::Single && self.held() {
            self.rearm();
        } else {
            self.set_mode(m);
        }
    }

    /// The event chip's text: `[1D]`, or `[1D_]` while typing.
    pub fn event_label(&self) -> String {
        match &self.entry {
            Some(t) => format!("[{t}_]"),
            None => format!("[{:02X}]", self.code),
        }
    }

    /// Cells `Event ` and the four chips take (each chip ` x ` plus a gap).
    pub fn chips_width(&self) -> u16 {
        let label = width(&self.event_label()) + 2;
        let modes: usize = MODES.iter().map(|m| m.label().len() + 3).sum();
        (6 + label + 1 + modes) as u16
    }

    /// Rows the arm row takes at `w`: 1, or 2 when the status goes below.
    pub fn rows(&self, w: u16, unit: &str) -> u16 {
        let t = self.text(unit);
        if t.is_empty() || usize::from(self.chips_width()) + width(&t) <= usize::from(w) {
            1
        } else {
            2
        }
    }

    /// A key while the event box is open: `None` when it is not open,
    /// `Some(Err(..))` when Enter found no event code.
    pub fn entry_key(
        &mut self,
        code: crossterm::event::KeyCode,
    ) -> Option<Result<(), &'static str>> {
        use crossterm::event::KeyCode;
        let text = self.entry.as_mut()?;
        match code {
            KeyCode::Char(c) if c.is_ascii_hexdigit() || c == '$' || c == 'x' => {
                if text.len() < 4 {
                    text.push(c.to_ascii_uppercase());
                }
            }
            KeyCode::Backspace => {
                text.pop();
            }
            KeyCode::Esc => self.entry = None,
            KeyCode::Enter => {
                let t = self.entry.take().unwrap_or_default();
                match parse_code(&t.replace('X', "x")) {
                    Some(c) => self.set_code(c),
                    None => return Some(Err(BAD_EVENT)),
                }
            }
            _ => {}
        }
        Some(Ok(()))
    }
}

/// The modes, in chip order.
pub const MODES: [Mode; 3] = [Mode::Off, Mode::Single, Mode::Live];

/// What an Enter with no event code says.
pub const BAD_EVENT: &str = "event: two hex digits";

fn width(t: &str) -> usize {
    t.chars().count()
}

/// The longest run of whole ` · ` parts of `t` that fits `w` (else the first
/// part cut at a space): never cut mid-word.
pub fn fit(t: &str, w: usize) -> String {
    if width(t) <= w {
        return t.to_string();
    }
    let mut out = String::new();
    for part in t.split(" \u{b7} ") {
        let next = if out.is_empty() {
            part.to_string()
        } else {
            format!("{out} \u{b7} {part}")
        };
        if width(&next) > w {
            break;
        }
        out = next;
    }
    if out.is_empty() {
        for word in t.split(' ') {
            let next = if out.is_empty() {
                word.to_string()
            } else {
                format!("{out} {word}")
            };
            if width(&next) > w {
                break;
            }
            out = next;
        }
    }
    out
}

/// The status words' colour.
pub fn status_color(s: &Status) -> ratatui::style::Color {
    match s {
        Status::Shown { .. } => crate::theme::OK,
        Status::Waiting => crate::theme::FG,
        _ => crate::theme::WARN,
    }
}

#[cfg(test)]
#[path = "event_arm_tests.rs"]
mod tests;
