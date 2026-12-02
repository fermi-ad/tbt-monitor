//! The idle ring: when no node has triggered within the warning window the
//! ring is idle. Operators turn orbits off and pick any event, so that is a
//! state, not a fault: nothing is drawn red for it, and the status row says
//! since when. One silent node among triggering ones is still a fault.

use super::super::state::DringState;
use bpm_registry::dring::status::{self, since_seen_change, SeenChange, ACQ_OK_WITHIN};
use bpm_registry::dring::{node_pv, NODES};

fn trigger_seen(s: &DringState) -> Vec<Option<SeenChange>> {
    NODES
        .iter()
        .map(|n| s.feed.seen(&node_pv(n, "LAST_TRIGGER_TIME")))
        .collect()
}

/// No node's `LAST_TRIGGER_TIME` changed within the warning window (and at
/// least one is watched): the ring is idle, which is not a fault.
pub fn ring_idle(s: &DringState) -> bool {
    let since: Vec<Option<f64>> = trigger_seen(s)
        .into_iter()
        .map(|c| since_seen_change(c, s.now, ACQ_OK_WITHIN))
        .collect();
    status::ring_idle(&since)
}

/// While idle: the last trigger change seen, else when the trigger times
/// were first seen (nothing has changed since).
pub fn idle_since(s: &DringState) -> Option<f64> {
    if !ring_idle(s) {
        return None;
    }
    let seen = trigger_seen(s);
    status::last_change(&seen).or_else(|| {
        seen.iter()
            .flatten()
            .map(|c| c.first_seen)
            .min_by(f64::total_cmp)
    })
}
