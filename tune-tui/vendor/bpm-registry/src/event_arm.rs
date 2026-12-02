//! Correlated turn-by-turn shots: which arrays on screen belong to one
//! acquisition of one TCLK event. Pure, no EPICS types.
//!
//! The arrays of a shot arrive as separate updates, and on the Booster each
//! digitizer card stamps its own (cards differ by arrival jitter). So arrays
//! are grouped: a *group* shares one stamp per acquisition (a Booster card, a
//! Delivery Ring node), and a group's *instant* is its `TURN_BY_TURN` header
//! time when it has one, else the stamp. A shot is complete when every group
//! has all its arrays and the groups' instants agree within [`AGREE`]; it is
//! the armed event's when that event's time (the clock PV's value, never a
//! stamp) fits the [`Rule`]. Nothing partial or mixed is ever handed out.
//!
//! Times are UNIX ns; `now` is the client's clock in seconds, used only to
//! decide how long to wait.

#[path = "event_arm_text.rs"]
mod text;
pub use text::*;
#[path = "event_arm_burst.rs"]
mod burst;

use std::collections::{BTreeMap, HashMap, VecDeque};
use std::sync::Arc;

pub type Ns = i64;

const MS: Ns = 1_000_000;

/// How an event is matched to a shot's instant.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Rule {
    /// The event occurred in the shot's cycle, `[instant - pre, instant -
    /// pre + len)`: one cycle long from just before the reset, so
    /// consecutive cycles' windows tile and the next reset (0.35 ms before
    /// the next header) is never this cycle's.
    Cycle { pre: Ns, len: Ns },
    /// The Delivery Ring: frames are paired to `trigger` events by order
    /// within a burst (triggers no more than `gap` apart), never by lag; a
    /// trigger is the armed event's when that event fired no more than
    /// `label` before it. See `event_arm_burst.rs`.
    Burst { trigger: u8, gap: Ns, label: Ns },
}

/// The Booster: a shot is a 15 Hz cycle; the header sits 0.3–0.4 ms after
/// the cycle's reset event.
pub const BOOSTER_RULE: Rule = Rule::Cycle {
    pre: 2 * MS,
    len: 66_666_667,
};
/// The Delivery Ring. Each reset event (`DR_RESETS`) has exactly one
/// injection, its `$F6` a few ms after it, and each `$F6` triggers one
/// acquisition on every node. A node stamps the acquisition when the frame
/// reaches it (`digitNN:LAST_TRIGGER_TIME`): 111.6-112.3 ms after `$F6` on
/// 2026-12-01, but that lag follows the collection size, so no rule may rely
/// on it. Injections can be 30 ms apart, frames lag more than that, so a
/// node's k-th frame of a burst is the burst's k-th `$F6` (the approved
/// orbit-binning design's rule, 2026-10-31), and counts that disagree skip
/// the shot.
pub const DR_TRIGGER: u8 = 0xF6;
/// The Delivery Ring's reset events: a DR TBT is asked for by its reset.
pub const DR_RESETS: [u8; 8] = [0x96, 0x97, 0x98, 0x9A, 0x9B, 0x9C, 0x9D, 0x9E];
/// The one that fires today.
pub const DR_DEFAULT_EVENT: u8 = 0x9A;
pub const DR_RULE: Rule = Rule::Burst {
    trigger: DR_TRIGGER,
    // Spills are 30-50 ms apart, bursts about 0.8 s.
    gap: 300 * MS,
    // `$F6` follows its reset by a few ms; resets are 30 ms apart or more.
    label: 10 * MS,
};
/// Delivery Ring nodes' stamps of one acquisition agree within this
/// (measured spread 0.42-0.64 ms; injections can be 30 ms apart).
pub const DR_AGREE: Ns = 5 * MS;
/// Client seconds a closed DR burst waits for its nodes' frames: the 30
/// nodes' arrays arrived over 242-270 ms through the gateway (2026-12-01).
pub const DR_GRACE_S: f64 = 2.0;
/// Client seconds with no new trigger that close a burst.
pub const DR_QUIET_S: f64 = 0.5;

impl Rule {
    /// How far groups' instants may differ within one shot.
    pub fn agree(self) -> Ns {
        match self {
            Rule::Cycle { .. } => AGREE,
            Rule::Burst { .. } => DR_AGREE,
        }
    }

    /// Client seconds a group-shot waits for its event and other groups.
    pub fn grace_s(self) -> f64 {
        match self {
            Rule::Cycle { .. } => GRACE_S,
            Rule::Burst { .. } => DR_GRACE_S,
        }
    }

    /// The trigger event a burst rule also watches.
    pub fn trigger(self) -> Option<u8> {
        match self {
            Rule::Cycle { .. } => None,
            Rule::Burst { trigger, .. } => Some(trigger),
        }
    }
}
/// Groups' instants agree within 1 ms (the legacy `bpmPulseCheck` rule).
pub const AGREE: Ns = MS;
/// Client seconds a group-shot waits for its event or its other groups.
pub const GRACE_S: f64 = 0.25;
/// Event times kept, behind the newest.
pub const KEEP: Ns = 2_000_000_000;
/// Client seconds an unused group-shot of a later group is kept.
const KEEP_S: f64 = 2.0;
/// A header this far behind its stamp is the old server's arrival stamp.
const OLD_SERVER: std::ops::RangeInclusive<Ns> = 30 * MS..=60 * MS;

/// `EPICS_REDIS_TCLK:RT:<HH>`, two uppercase hex digits.
pub fn clock_pv(code: u8) -> String {
    format!("EPICS_REDIS_TCLK:RT:{code:02X}")
}

/// `1D`, `$1d`, `0x1D`, `c` → the event code; anything else `None`.
pub fn parse_code(s: &str) -> Option<u8> {
    let s = s.trim();
    let h = s
        .strip_prefix('$')
        .or_else(|| s.strip_prefix("0x"))
        .or_else(|| s.strip_prefix("0X"))
        .unwrap_or(s);
    if h.is_empty() || h.len() > 2 {
        return None;
    }
    u8::from_str_radix(h, 16).ok()
}

/// The clock PV's value `[sec, ns]` as UNIX ns.
pub fn clock_time(words: &[u32]) -> Option<Ns> {
    match words {
        [s, n, ..] if *n < 1_000_000_000 => Some(Ns::from(*s) * 1_000_000_000 + Ns::from(*n)),
        _ => None,
    }
}

/// A `TURN_BY_TURN` packet's GPS time (bytes 8..16: LE secs, nsecs).
pub fn header_time(bytes: &[u8]) -> Option<Ns> {
    let w = |i: usize| u32::from_le_bytes([bytes[i], bytes[i + 1], bytes[i + 2], bytes[i + 3]]);
    if bytes.len() < 16 {
        return None;
    }
    clock_time(&[w(8), w(12)])
}

fn split(t: Ns) -> (i64, i64) {
    (
        t.div_euclid(86_400_000_000_000),
        t.rem_euclid(86_400_000_000_000),
    )
}

/// `HH:MM:SS.mmm` in UTC.
pub fn utc_hms_ms(t: Ns) -> String {
    let (_, d) = split(t);
    let ms = d / MS;
    format!(
        "{:02}:{:02}:{:02}.{:03}",
        ms / 3_600_000,
        ms / 60_000 % 60,
        ms / 1000 % 60,
        ms % 1000
    )
}

/// `YYYY-MM-DDTHH:MM:SS.mmmZ`.
pub fn utc_date_time_ms(t: Ns) -> String {
    // Days to civil date (H. Hinnant's algorithm).
    let z = split(t).0 + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = yoe + era * 400 + i64::from(month <= 2);
    format!("{year:04}-{month:02}-{day:02}T{}Z", utc_hms_ms(t))
}

/// Arrays sharing one stamp per acquisition.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Group {
    pub name: String,
    pub arrays: Vec<String>,
    /// The group's `TURN_BY_TURN` PV, whose header names the instant.
    pub header_pv: Option<String>,
}

/// A complete shot of the armed event.
#[derive(Debug, Clone)]
pub struct Shot {
    pub event: Ns,
    /// The first group's instant.
    pub instant: Ns,
    pub groups: usize,
    pub arrays: HashMap<String, Arc<Vec<f64>>>,
}

#[derive(Debug, Clone)]
pub enum Outcome {
    Shot(Shot),
    /// A shot of the armed event lacked arrays or a group.
    Incomplete,
}

#[derive(Debug, Default)]
struct GroupShot {
    arrays: HashMap<String, Arc<Vec<f64>>>,
    header: Option<Ns>,
    first_seen: f64,
}

pub struct Matcher {
    rule: Rule,
    groups: Vec<Group>,
    /// pv → (group, is the header)
    index: HashMap<String, (usize, bool)>,
    events: VecDeque<Ns>,
    /// Trigger times and the client time each was seen (`Rule::Burst`).
    triggers: VecDeque<(Ns, f64)>,
    shots: Vec<BTreeMap<Ns, GroupShot>>,
}

impl Matcher {
    pub fn new(rule: Rule, groups: Vec<Group>) -> Self {
        let mut index = HashMap::new();
        for (g, gr) in groups.iter().enumerate() {
            for a in &gr.arrays {
                index.insert(a.clone(), (g, false));
            }
            if let Some(h) = &gr.header_pv {
                index.insert(h.clone(), (g, true));
            }
        }
        let shots = groups.iter().map(|_| BTreeMap::new()).collect();
        Self {
            rule,
            groups,
            index,
            events: VecDeque::new(),
            triggers: VecDeque::new(),
            shots,
        }
    }

    pub fn on_event(&mut self, t: Ns) {
        if self.events.contains(&t) {
            return;
        }
        let at = self.events.partition_point(|e| *e < t);
        self.events.insert(at, t);
        let newest = *self.events.back().unwrap_or(&t);
        while self.events.front().is_some_and(|e| newest - e > KEEP) {
            self.events.pop_front();
        }
    }

    fn slot(&mut self, g: usize, stamp: Ns, now: f64) -> &mut GroupShot {
        self.shots[g].entry(stamp).or_insert_with(|| GroupShot {
            first_seen: now,
            ..Default::default()
        })
    }

    pub fn on_array(&mut self, pv: &str, stamp: Ns, values: Arc<Vec<f64>>, now: f64) {
        if let Some(&(g, false)) = self.index.get(pv) {
            self.slot(g, stamp, now)
                .arrays
                .insert(pv.to_string(), values);
        }
    }

    pub fn on_header(&mut self, pv: &str, stamp: Ns, header: Ns, now: f64) {
        if let Some(&(g, true)) = self.index.get(pv) {
            self.slot(g, stamp, now).header = Some(header);
        }
    }

    /// The group-shot's instant, when known.
    fn instant(&self, g: usize, stamp: Ns, gs: &GroupShot) -> Option<Ns> {
        if self.groups[g].header_pv.is_some() {
            gs.header
        } else {
            Some(stamp)
        }
    }

    /// Ready: every array in and the instant known, and the header not mixed.
    fn ready(&self, g: usize, stamp: Ns, gs: &GroupShot) -> Option<Ns> {
        if gs.arrays.len() < self.groups[g].arrays.len() {
            return None;
        }
        let i = self.instant(g, stamp, gs)?;
        if self.groups[g].header_pv.is_some() {
            let d = stamp - i;
            if !(d.abs() < AGREE || OLD_SERVER.contains(&d)) {
                return None;
            }
        }
        Some(i)
    }

    fn event_for(&self, instant: Ns) -> Option<Ns> {
        match self.rule {
            Rule::Cycle { pre, len } => self
                .events
                .iter()
                .copied()
                .find(|e| *e >= instant - pre && *e < instant - pre + len),
            Rule::Burst { .. } => None,
        }
    }

    /// For each other group, the stamp of a ready group-shot agreeing with
    /// `instant`; `None` if any group has none.
    fn partners(&self, instant: Ns) -> Option<Vec<Ns>> {
        (1..self.groups.len())
            .map(|g| {
                self.shots[g].iter().find_map(|(s, gs)| {
                    self.ready(g, *s, gs)
                        .filter(|i| (i - instant).abs() <= self.rule.agree())
                        .map(|_| *s)
                })
            })
            .collect()
    }

    pub fn poll(&mut self, now: f64) -> Vec<Outcome> {
        let mut out = Vec::new();
        if self.groups.is_empty() {
            return out;
        }
        if let Rule::Burst { gap, label, .. } = self.rule {
            return self.poll_burst(now, gap, label);
        }
        let stamps: Vec<Ns> = self.shots[0].keys().copied().collect();
        for stamp in stamps {
            let Some(gs) = self.shots[0].get(&stamp) else {
                continue;
            };
            let aged = now - gs.first_seen >= self.rule.grace_s();
            let instant = self.instant(0, stamp, gs);
            let ready = self.ready(0, stamp, gs);
            let partners = ready.and_then(|i| self.partners(i));
            let event = instant.and_then(|i| self.event_for(i));
            let complete = ready.is_some() && partners.is_some();
            match (ready, partners, event) {
                (Some(i), Some(p), Some(e)) => {
                    let mut arrays = self.shots[0].remove(&stamp).unwrap().arrays;
                    for (g, s) in p.iter().enumerate() {
                        if let Some(x) = self.shots[g + 1].remove(s) {
                            arrays.extend(x.arrays);
                        }
                        self.shots[g + 1].retain(|k, _| k > s);
                    }
                    self.shots[0].retain(|k, _| *k > stamp);
                    out.push(Outcome::Shot(Shot {
                        event: e,
                        instant: i,
                        groups: self.groups.len(),
                        arrays,
                    }));
                }
                _ if aged => {
                    if event.is_some() && !complete {
                        out.push(Outcome::Incomplete);
                    }
                    self.shots[0].remove(&stamp);
                }
                _ => {}
            }
        }
        for g in 1..self.shots.len() {
            self.shots[g].retain(|_, gs| now - gs.first_seen <= KEEP_S);
        }
        out
    }

    /// `(event times, group-shots)` held (tests).
    pub fn held(&self) -> (usize, usize) {
        (
            self.events.len(),
            self.shots.iter().map(BTreeMap::len).sum(),
        )
    }
}

#[cfg(test)]
#[path = "event_arm_tests.rs"]
mod tests;
