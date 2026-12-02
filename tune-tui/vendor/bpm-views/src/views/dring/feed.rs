//! The page's PV store: subscribes to what the plan names, keeps each PV's newest
//! value and when it was first seen and last changed on this client's clock. PV
//! stamps are never used as times: legacy's run up to 116 days ahead. The
//! newest one is kept (`Sample::stamp`) only so the Booster page can tell
//! whether two PVs came from one publication, by comparing them.

use bpm_registry::dring::{injection::RESULT_PV, status::SeenChange};
use crossbeam_channel::{Receiver, TryRecvError};
use pv_registry::{Handle, PvKey, PvStatus, PvUpdate, PvValue, Subscription};
use std::collections::{HashMap, HashSet, VecDeque};
use std::time::{Duration, Instant, SystemTime};

/// Lines the log panel keeps.
const LOG_CAP: usize = 500;

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Level {
    Info,
    Warn,
    Error,
}

#[derive(Debug, Clone)]
pub struct LogLine {
    pub at: f64,
    pub level: Level,
    pub text: String,
}

/// One PV as this client last heard it.
#[derive(Debug, Clone)]
pub struct Sample {
    value: Option<PvValue>,
    pub status: PvStatus,
    pub seen: Option<SeenChange>,
    /// When the last value arrived, changed or not.
    pub arrived: f64,
    /// Bumped each time the value changes.
    pub seq: u64,
    /// The PV's own timestamp on the last value, as the server stamped it.
    /// For comparing with another PV's, never with this client's clock.
    pub stamp: Option<SystemTime>,
}

impl Sample {
    pub fn connected(&self) -> bool {
        self.status == PvStatus::Connected
    }

    fn live(&self) -> Option<&PvValue> {
        self.value.as_ref().filter(|_| self.connected())
    }

    pub fn scalar(&self) -> Option<f64> {
        match self.live()? {
            PvValue::Double(v) => Some(*v),
            PvValue::Long(v) => Some(f64::from(*v)),
            PvValue::Enum { index, .. } => Some(f64::from(*index)),
            _ => None,
        }
    }

    pub fn int(&self) -> Option<i64> {
        self.scalar()
            .filter(|v| v.is_finite())
            .map(|v| v.round() as i64)
    }

    pub fn array(&self) -> Option<&[f64]> {
        match self.live()? {
            PvValue::DoubleArray(a) => Some(a),
            _ => None,
        }
    }

    pub fn text(&self) -> Option<&str> {
        match self.live()? {
            PvValue::String(s) => Some(s),
            _ => None,
        }
    }
}

/// Numeric arrays become doubles and text arrays one string, so readers have one
/// shape to handle whichever the transport handed back.
fn normalise(v: PvValue) -> PvValue {
    match v {
        PvValue::LongArray(a) => PvValue::DoubleArray(a.into_iter().map(f64::from).collect()),
        PvValue::StringArray(a) => PvValue::String(a.join(" ")),
        other => other,
    }
}

#[derive(Default)]
pub struct Feed {
    subs: HashMap<String, Subscription>,
    samples: HashMap<String, Sample>,
    log: VecDeque<LogLine>,
    pub first_data_logged: bool,
    // Deadline and next delay for a missing injection monitor. The source
    // timestamp and the time since the last spill never drive reconnection.
    injection_retry: Option<(Instant, Duration)>,
}

impl Feed {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn sample(&self, pv: &str) -> Option<&Sample> {
        self.samples.get(pv)
    }

    pub fn scalar(&self, pv: &str) -> Option<f64> {
        self.sample(pv).and_then(Sample::scalar)
    }

    pub fn int(&self, pv: &str) -> Option<i64> {
        self.sample(pv).and_then(Sample::int)
    }

    pub fn array(&self, pv: &str) -> Option<&[f64]> {
        self.sample(pv).and_then(Sample::array)
    }

    pub fn text(&self, pv: &str) -> Option<&str> {
        self.sample(pv).and_then(Sample::text)
    }

    pub fn seen(&self, pv: &str) -> Option<SeenChange> {
        self.sample(pv).and_then(|s| s.seen)
    }

    pub fn seq(&self, pv: &str) -> u64 {
        self.sample(pv).map_or(0, |s| s.seq)
    }

    /// The PV's own timestamp on its last value (`Sample::stamp`), while live.
    pub fn stamp(&self, pv: &str) -> Option<SystemTime> {
        self.sample(pv)
            .filter(|s| s.connected())
            .and_then(|s| s.stamp)
    }

    pub fn subscribed(&self, pv: &str) -> bool {
        self.subs.contains_key(pv)
    }

    /// Subscribes to what `plan` adds and drops what it no longer names, with
    /// their samples: a value not being watched is not known to be current.
    pub fn apply_plan(&mut self, registry: &Handle, plan: &[String]) {
        let want: HashSet<&String> = plan.iter().collect();
        self.subs.retain(|k, _| want.contains(k));
        self.samples.retain(|k, _| want.contains(k));
        if !self.subs.contains_key(RESULT_PV) {
            self.injection_retry = None;
        }
        for pv in plan {
            if !self.subs.contains_key(pv) {
                self.subs
                    .insert(pv.clone(), registry.subscribe(PvKey::new(pv.clone())));
            }
        }
    }

    /// Takes what arrived. Returns whether anything did.
    pub fn drain(&mut self, now: f64) -> bool {
        self.drain_with(now, |_, _| {})
    }

    /// Observe every publication before the latest-value store coalesces it.
    pub fn drain_with(&mut self, now: f64, mut observe: impl FnMut(&str, &PvValue)) -> bool {
        self.drain_stamped(now, |pv, v, _| observe(pv, v))
    }

    /// `drain_with`, handing each publication its PV timestamp too (the TBT
    /// event arm matches shots on them).
    pub fn drain_stamped(
        &mut self,
        now: f64,
        mut observe: impl FnMut(&str, &PvValue, Option<SystemTime>),
    ) -> bool {
        let mut updates = Vec::new();
        for (pv, sub) in &self.subs {
            let before = updates.len();
            let ended = drain_subscription(sub, |u| {
                updates.push((pv.clone(), u.status, u.value, u.ts));
            });
            if ended
                && pv == RESULT_PV
                && (updates.len() > before
                    || self.samples.get(pv).map(|s| s.status) != Some(PvStatus::Disconnected))
            {
                updates.push((pv.clone(), PvStatus::Disconnected, None, None));
            }
        }
        let any = !updates.is_empty();
        self.ingest_updates_stamped(updates, now, &mut observe);
        any
    }

    /// The registry drops its sender if monitor creation fails. A pending
    /// search may also remain open without ever supplying a first value.
    /// Rebind just this read monitor after 2, 4, 8, 16, then every 30 seconds.
    pub fn recover_injection(&mut self, registry: &Handle, now: Instant) -> bool {
        if !self.subscribed(RESULT_PV) || self.text(RESULT_PV).is_some() {
            self.injection_retry = None;
            return false;
        }
        let first = Duration::from_secs(2);
        let (deadline, delay) = self.injection_retry.get_or_insert((now + first, first));
        if now < *deadline {
            return false;
        }
        *delay = (*delay * 2).min(Duration::from_secs(30));
        *deadline = now + *delay;
        // Drop the old subscriber before attaching again. Subscribing first
        // would attach the new receiver to the same upstream monitor.
        self.subs.remove(RESULT_PV);
        self.samples.remove(RESULT_PV);
        self.subs.insert(
            RESULT_PV.to_owned(),
            registry.subscribe(PvKey::new(RESULT_PV)),
        );
        true
    }

    #[cfg(test)]
    fn ingest_updates_with(
        &mut self,
        updates: impl IntoIterator<Item = (String, PvStatus, Option<PvValue>, Option<SystemTime>)>,
        now: f64,
        mut observe: impl FnMut(&str, &PvValue),
    ) {
        self.ingest_updates_stamped(updates, now, |pv, v, _| observe(pv, v));
    }

    fn ingest_updates_stamped(
        &mut self,
        updates: impl IntoIterator<Item = (String, PvStatus, Option<PvValue>, Option<SystemTime>)>,
        now: f64,
        mut observe: impl FnMut(&str, &PvValue, Option<SystemTime>),
    ) {
        for (pv, status, value, stamp) in updates {
            if status == PvStatus::Connected {
                if let Some(value) = &value {
                    observe(&pv, value, stamp);
                }
            }
            self.ingest_stamped(&pv, status, value, stamp, now);
        }
    }

    /// Updates lost to a full queue, summed over the subscribed PVs named.
    pub fn dropped(&self, pvs: &[String]) -> u64 {
        pvs.iter()
            .filter_map(|pv| self.subs.get(pv))
            .map(|s| s.dropped())
            .sum()
    }

    /// One update. Value changes bump `seq`; losing or regaining a PV goes in
    /// the log, a first connect does not (it would be hundreds of lines).
    pub fn ingest(&mut self, pv: &str, status: PvStatus, value: Option<PvValue>, now: f64) {
        self.ingest_stamped(pv, status, value, None, now);
    }

    /// `ingest` with the PV's own timestamp, kept with the value.
    pub fn ingest_stamped(
        &mut self,
        pv: &str,
        status: PvStatus,
        value: Option<PvValue>,
        stamp: Option<SystemTime>,
        now: f64,
    ) {
        let e = self.samples.entry(pv.to_string()).or_insert(Sample {
            value: None,
            status,
            seen: None,
            arrived: 0.0,
            seq: 0,
            stamp: None,
        });
        let was_up = e.status == PvStatus::Connected && e.seen.is_some();
        let was_lost = e.status == PvStatus::Disconnected;
        e.status = status;
        let mut line = None;
        if status == PvStatus::Connected {
            if let Some(v) = value.map(normalise) {
                e.arrived = now;
                e.stamp = stamp;
                if e.value.as_ref() != Some(&v) {
                    e.value = Some(v);
                    e.seq += 1;
                    match &mut e.seen {
                        Some(s) => s.changed = now,
                        None => {
                            e.seen = Some(SeenChange {
                                first_seen: now,
                                changed: now,
                            })
                        }
                    }
                }
            }
            if was_lost {
                line = Some((Level::Info, format!("{pv} recovered")));
            }
        } else if was_up {
            line = Some((Level::Warn, format!("{pv} lost: {status:?}")));
        }
        if let Some((level, text)) = line {
            self.log(level, text, now);
        }
        if !self.first_data_logged && status == PvStatus::Connected {
            self.first_data_logged = true;
            self.log(Level::Info, "first data from the IOC".into(), now);
        }
    }

    pub fn log(&mut self, level: Level, text: String, now: f64) {
        if self.log.len() == LOG_CAP {
            self.log.pop_front();
        }
        self.log.push_back(LogLine {
            at: now,
            level,
            text,
        });
    }

    pub fn log_lines(&self) -> impl DoubleEndedIterator<Item = &LogLine> {
        self.log.iter()
    }

    pub fn clear_log(&mut self) {
        self.log.clear();
    }

    /// `(live, pending, lost)` over everything subscribed.
    pub fn counts(&self) -> (usize, usize, usize) {
        let (mut live, mut lost) = (0, 0);
        for s in self.samples.values() {
            match s.status {
                PvStatus::Connected if s.seen.is_some() => live += 1,
                PvStatus::Disconnected => lost += 1,
                _ => {}
            }
        }
        (live, self.subs.len().saturating_sub(live + lost), lost)
    }
}

/// A temporarily empty queue remains attached. Once the sender disappears
/// its last value can no longer establish connectivity.
fn drain_subscription(sub: &Receiver<PvUpdate>, mut observe: impl FnMut(PvUpdate)) -> bool {
    loop {
        match sub.try_recv() {
            Ok(update) => observe(update),
            Err(TryRecvError::Empty) => return false,
            Err(TryRecvError::Disconnected) => return true,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_closed_receiver_is_distinct_from_a_quiet_monitor() {
        let (sender, receiver) = crossbeam_channel::bounded(1);
        assert!(!drain_subscription(&receiver, |_| unreachable!()));
        drop(sender);
        assert!(drain_subscription(&receiver, |_| unreachable!()));
    }

    #[test]
    fn injection_rebinds_with_bounded_backoff_and_leaves_quiet_connected_values_alone() {
        let registry = pv_registry::Registry::spawn();
        let mut feed = Feed::new();
        let now = Instant::now();
        let at = |s| now + Duration::from_secs(s);
        feed.apply_plan(&registry, &[RESULT_PV.to_owned()]);
        for (second, should_retry) in [
            (0, false),
            (1, false),
            (2, true),
            (5, false),
            (6, true),
            (14, true),
            (30, true),
            (59, false),
            (60, true),
            (90, true),
        ] {
            assert_eq!(
                feed.recover_injection(&registry, at(second)),
                should_retry,
                "{second}"
            );
        }
        feed.ingest(
            RESULT_PV,
            PvStatus::Connected,
            Some(PvValue::String("stale spill".into())),
            1.0,
        );
        assert!(!feed.recover_injection(&registry, at(10000)));
        assert_eq!(feed.text(RESULT_PV), Some("stale spill"));
        feed.ingest(RESULT_PV, PvStatus::Disconnected, None, 1.1);
        assert!(!feed.recover_injection(&registry, at(10001)));
        assert!(feed.recover_injection(&registry, at(10003)));
        assert!(feed.text(RESULT_PV).is_none());
        feed.apply_plan(&registry, &[]);
        assert!(!feed.recover_injection(&registry, at(11000)));
    }

    #[test]
    fn a_drain_observes_every_publication_before_coalescing_the_latest_sample() {
        let mut f = Feed::new();
        let mut received = Vec::new();
        let updates = (1..=3).map(|id| {
            (
                "RESULT".into(),
                PvStatus::Connected,
                Some(PvValue::String(format!("spill-{id}"))),
                None,
            )
        });
        f.ingest_updates_with(updates, 100.0, |pv, value| {
            assert_eq!(pv, "RESULT");
            let PvValue::String(value) = value else {
                panic!("result string")
            };
            received.push(value.clone());
        });
        assert_eq!(received, ["spill-1", "spill-2", "spill-3"]);
        assert_eq!(f.text("RESULT"), Some("spill-3"));
        assert_eq!(f.seq("RESULT"), 3);
    }

    #[test]
    fn a_repeat_is_an_arrival_but_not_a_change() {
        let mut f = Feed::new();
        f.ingest("a", PvStatus::Connected, Some(PvValue::Double(1.0)), 10.0);
        f.ingest("a", PvStatus::Connected, Some(PvValue::Double(1.0)), 20.0);
        let s = f.sample("a").unwrap();
        assert_eq!(s.seq, 1);
        assert_eq!(s.arrived, 20.0);
        assert_eq!(s.seen.unwrap().changed, 10.0);
        f.ingest("a", PvStatus::Connected, Some(PvValue::Double(2.0)), 30.0);
        assert_eq!(f.seen("a").unwrap().changed, 30.0);
        assert_eq!(f.seen("a").unwrap().first_seen, 10.0);
    }

    #[test]
    fn nothing_reads_from_a_lost_pv_and_the_loss_is_logged() {
        let mut f = Feed::new();
        f.ingest("a", PvStatus::Connected, Some(PvValue::Double(1.0)), 10.0);
        f.ingest("a", PvStatus::Disconnected, None, 11.0);
        assert_eq!(f.scalar("a"), None);
        assert!(f
            .log_lines()
            .any(|l| l.text.contains("a lost") && l.level == Level::Warn));
        f.ingest("a", PvStatus::Connected, Some(PvValue::Double(1.0)), 12.0);
        assert_eq!(f.scalar("a"), Some(1.0));
        assert!(f.log_lines().any(|l| l.text.contains("a recovered")));
    }

    #[test]
    fn arrays_and_text_have_one_shape() {
        let mut f = Feed::new();
        f.ingest(
            "a",
            PvStatus::Connected,
            Some(PvValue::LongArray(vec![1, 2])),
            1.0,
        );
        assert_eq!(f.array("a"), Some(&[1.0, 2.0][..]));
        f.ingest(
            "b",
            PvStatus::Connected,
            Some(PvValue::StringArray(vec!["x".into(), "y".into()])),
            1.0,
        );
        assert_eq!(f.text("b"), Some("x y"));
    }
}
