//! Node status: the grid rows, their health rules and the value texts.
//!
//! Every judgement is made on when a value last CHANGED on this client's clock:
//! legacy PV stamps run up to 116 days ahead and cannot be used. Times are unix
//! seconds as `f64`.

use crate::status::Health;

/// `HB` windows, shared with the other machines' heartbeats.
pub const HB_OK_WITHIN: f64 = 12.0;
pub const HB_WARN_WITHIN: f64 = 30.0;
/// `ACQ` is ok while the trigger time changed within three acquisitions.
pub const ACQ_OK_WITHIN: f64 = 45.0;
pub const ACQ_WARN_WITHIN: f64 = 120.0;

fn windowed(since: Option<f64>, ok: f64, warn: f64) -> Health {
    match since {
        None => Health::Unknown,
        Some(s) if s <= ok => Health::Ok,
        Some(s) if s <= warn => Health::Warn,
        Some(_) => Health::Error,
    }
}

pub fn hb_health(since_change: Option<f64>) -> Health {
    windowed(since_change, HB_OK_WITHIN, HB_WARN_WITHIN)
}

pub fn acq_health(since_change: Option<f64>) -> Health {
    windowed(since_change, ACQ_OK_WITHIN, ACQ_WARN_WITHIN)
}

/// No orbits is a state, not a fault: the ring is idle when at least one node
/// has been watched and none triggered within the warning window. One silent
/// node among triggering ones is not idle.
pub fn ring_idle(acq_since: &[Option<f64>]) -> bool {
    acq_since.iter().any(Option::is_some)
        && !acq_since
            .iter()
            .any(|s| s.is_some_and(|s| s <= ACQ_WARN_WITHIN))
}

/// A node's trigger health; unknown while the whole ring is idle.
pub fn node_acq_health(since: Option<f64>, idle: bool) -> Health {
    if idle {
        Health::Unknown
    } else {
        acq_health(since)
    }
}

/// The newest `changed` among values that changed after first being seen.
pub fn last_change(seen: &[Option<SeenChange>]) -> Option<f64> {
    seen.iter()
        .flatten()
        .filter(|c| c.changed > c.first_seen)
        .map(|c| c.changed)
        .max_by(f64::total_cmp)
}

/// When this client first saw a value and when it last changed.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct SeenChange {
    pub first_seen: f64,
    pub changed: f64,
}

/// Seconds since `c` changed, counting only changes seen: a value unchanged
/// since it was first seen is unknown for `grace`, then counts as unchanged
/// since first seen. A frozen PV never looks alive for a recent first reading.
pub fn since_seen_change(c: Option<SeenChange>, now: f64, grace: f64) -> Option<f64> {
    let c = c?;
    if c.changed > c.first_seen {
        return Some(now - c.changed);
    }
    let watched = now - c.first_seen;
    if watched <= grace {
        None
    } else {
        Some(watched)
    }
}

/// A short age: `4s`, `12m`, `3h`, `2d`.
pub fn fmt_age(secs: f64) -> String {
    let s = secs.max(0.0) as u64;
    if s < 120 {
        format!("{s}s")
    } else if s / 60 < 120 {
        format!("{}m", s / 60)
    } else if s / 3600 < 48 {
        format!("{}h", s / 3600)
    } else {
        format!("{}d", s / 86400)
    }
}

/// `changed 4s ago`, `no change in 42s`, or an em dash.
pub fn seen_change_text(c: Option<SeenChange>, now: f64) -> String {
    match c {
        None => "\u{2014}".into(),
        Some(c) if c.changed > c.first_seen => {
            format!("changed {} ago", fmt_age(now - c.changed))
        }
        Some(c) => format!("no change in {}", fmt_age(now - c.first_seen)),
    }
}

/// A table-cell age: `4s`, or `≥42s` when no change was seen; empty without a
/// value.
pub fn seen_age_cell(c: Option<SeenChange>, now: f64) -> String {
    match c {
        None => String::new(),
        Some(c) if c.changed > c.first_seen => fmt_age(now - c.changed),
        Some(c) => format!("\u{2265}{}", fmt_age(now - c.first_seen)),
    }
}

/// Which stack a node's data comes from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NodeStack {
    Legacy,
    Ours,
    Unknown,
}

impl NodeStack {
    /// The grid cell.
    pub fn short(self) -> &'static str {
        match self {
            NodeStack::Legacy => "L",
            NodeStack::Ours => "N",
            NodeStack::Unknown => "\u{2014}",
        }
    }
}

/// `PROCESSING_DONE` answers only on the new stack. `unserved` means the node
/// itself answers while that PV does not: over direct PVA the same absence is
/// also what a dead IOC looks like, so a caller passes it only with the node's
/// heartbeat connected.
pub fn node_stack(connected: bool, unserved: bool) -> NodeStack {
    if connected {
        NodeStack::Ours
    } else if unserved {
        NodeStack::Legacy
    } else {
        NodeStack::Unknown
    }
}

/// The grid's rows, top to bottom.
pub const STATUS_ROWS: [&str; 6] = ["HB", "ACQ", "STK", "RD ms", "PROC ms", "BEAM"];

/// Each row's short meaning (the definitions panel).
pub const STATUS_MEANINGS: [&str; 6] = [
    "heartbeat changing (CONTROLLER_HEARTBEAT)",
    "acquiring (LAST_TRIGGER_TIME changes)",
    "data source (PROCESSING_DONE answers on new)",
    "READOUT_TIME",
    "PROCESSING_TIME",
    "BPMs with data in the orbit",
];

/// `us` as whole milliseconds for a grid cell (`2208` to `2`).
pub fn ms_text(us: Option<i64>) -> String {
    match us {
        None => "\u{2014}".into(),
        Some(u) => format!("{}", (u as f64 / 1000.0).round() as i64),
    }
}

/// A gain or delay element: whole without a point.
pub fn num_text(v: f64) -> String {
    if v == v.round() {
        format!("{}", v as i64)
    } else {
        format!("{v:.3}")
    }
}

/// Gain or delay of channel `d` (its entries 2d and 2d+1).
pub fn pair_text(xs: Option<&[f64]>, d: usize) -> String {
    match xs {
        Some(x) if x.len() >= 2 * d + 2 => {
            format!("{}/{}", num_text(x[2 * d]), num_text(x[2 * d + 1]))
        }
        _ => "\u{2014}".into(),
    }
}

/// `hh:mm:ss` UTC of unix seconds `t`.
pub fn fmt_clock_utc(t: f64) -> String {
    let s = t.max(0.0) as u64 % 86400;
    format!("{:02}:{:02}:{:02}", s / 3600, (s / 60) % 60, s % 60)
}
