//! Every write on the page: one batch at a time, each target resolved by its
//! readback or, for test mode, by the controller's own PVs. An ack alone proves
//! nothing here: a settings PV reads back what it was given, and test mode's puts
//! are not confirmed by the IOC at all.

use super::feed::Feed;
use bpm_registry::dring::array_edit::{array_matches, Element};
use bpm_registry::dring::soft_trigger::{FireVerdict, FireWatch};
use bpm_registry::dring::test_mode::{JudgeOutcome, TestModeJudge};
use bpm_registry::dring::{node_pv, setting_pv, NODES};
use crossbeam_channel::{Receiver, TryRecvError};
use pv_registry::{Handle, PutError, PvKey, PvValue};

/// How long a setting's readback has to confirm a write, seconds.
pub const SETTING_WINDOW: f64 = 10.0;
/// How long `TEST_MODE_MINUTES` has, seconds.
pub const MINUTES_WINDOW: f64 = 15.0;

/// A scalar as the transport wants it: uint32 words past `i32::MAX` ship as
/// doubles, which pvxs converts (the IOTA convention).
pub fn scalar_value(v: f64) -> PvValue {
    if v == v.round() && v.abs() <= f64::from(i32::MAX) {
        PvValue::Long(v as i32)
    } else {
        PvValue::Double(v)
    }
}

/// A whole array as its element type wants it.
pub fn array_value(e: Element, v: &[f64]) -> PvValue {
    match e {
        Element::I32 => PvValue::LongArray(v.iter().map(|x| *x as i32).collect()),
        Element::U32 if v.iter().all(|x| *x <= f64::from(i32::MAX)) => {
            PvValue::LongArray(v.iter().map(|x| *x as i32).collect())
        }
        Element::F32 | Element::U32 => PvValue::DoubleArray(v.to_vec()),
    }
}

/// What a value looks like in a dialog or the log.
pub fn value_text(v: &PvValue) -> String {
    match v {
        PvValue::Double(x) => {
            if *x == x.round() {
                format!("{}", *x as i64)
            } else {
                format!("{x}")
            }
        }
        PvValue::Long(x) => x.to_string(),
        PvValue::DoubleArray(a) => format!("[{} values]", a.len()),
        PvValue::LongArray(a) => format!("[{} values]", a.len()),
        PvValue::StringArray(a) => format!("[{} values]", a.len()),
        PvValue::String(s) => format!("\"{s}\""),
        PvValue::Enum { index, .. } => index.to_string(),
        PvValue::Table(t) => format!("[table, {} rows]", t.rows()),
    }
}

#[derive(Debug, Clone)]
pub enum Confirm {
    Equals {
        pv: String,
        value: f64,
    },
    Array {
        pv: String,
        element: Element,
        written: Vec<f64>,
    },
    /// Test mode: judged on `TEST_MODE`, its status and expiry.
    Judge(TestModeJudge),
    /// The soft trigger: judged on each node's `LAST_TRIGGER_TIME` moving,
    /// since the control word's echo stays at 16.
    Fired(FireWatch),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Outcome {
    Pending,
    Ok,
    Err,
    Refused,
    Timeout,
}

impl Outcome {
    fn done(self) -> bool {
        self != Outcome::Pending
    }
}

/// One PV to write.
#[derive(Debug, Clone)]
pub struct Plan {
    pub name: String,
    pub pv: String,
    pub value: PvValue,
    pub confirm: Confirm,
    pub window: f64,
}

struct Target {
    plan: Plan,
    rx: Option<Receiver<Result<(), PutError>>>,
    acked: bool,
    ack_error: Option<String>,
    outcome: Outcome,
    detail: Option<String>,
}

pub struct Batch {
    pub label: String,
    pub noun: &'static str,
    sent_at: f64,
    targets: Vec<Target>,
}

impl Batch {
    pub fn done(&self) -> bool {
        self.targets.iter().all(|t| t.outcome.done())
    }

    pub fn all_ok(&self) -> bool {
        self.targets.iter().all(|t| t.outcome == Outcome::Ok)
    }

    pub fn count(&self, o: Outcome) -> usize {
        self.targets.iter().filter(|t| t.outcome == o).count()
    }

    pub fn first_error(&self) -> Option<String> {
        self.targets
            .iter()
            .find(|t| {
                matches!(
                    t.outcome,
                    Outcome::Err | Outcome::Refused | Outcome::Timeout
                )
            })
            .map(|t| {
                format!(
                    "{}: {}",
                    t.plan.name,
                    t.detail.as_deref().unwrap_or("failed")
                )
            })
    }

    /// The first target's detail: its error, or what confirmed it.
    pub fn detail(&self) -> Option<&str> {
        self.targets.first().and_then(|t| t.detail.as_deref())
    }

    /// `GAIN → 1 array: 1 ok · 1 pending — first error`.
    pub fn summary(&self) -> String {
        let n = self.targets.len();
        let mut parts = vec![format!("{} ok", self.count(Outcome::Ok))];
        for (o, word) in [
            (Outcome::Err, "err"),
            (Outcome::Refused, "refused"),
            (Outcome::Timeout, "timeout"),
            (Outcome::Pending, "pending"),
        ] {
            let c = self.count(o);
            if c > 0 {
                parts.push(format!("{c} {word}"));
            }
        }
        let s = if n == 1 { "" } else { "s" };
        let tail = self
            .first_error()
            .or_else(|| {
                self.all_ok()
                    .then(|| self.detail().map(str::to_string))
                    .flatten()
            })
            .map_or(String::new(), |e| format!(" \u{2014} {e}"));
        format!(
            "{} \u{2192} {n} {}{s}: {}{tail}",
            self.label,
            self.noun,
            parts.join(" \u{b7} ")
        )
    }
}

/// What the readbacks say about `t` right now.
fn judge(t: &mut Target, feed: &Feed, sent_at: f64, now: f64) -> Option<(Outcome, Option<String>)> {
    let window = t.plan.window;
    match &mut t.plan.confirm {
        Confirm::Equals { pv, value } => {
            let s = feed.sample(pv)?;
            let equal = s.scalar() == Some(*value);
            if equal && (s.arrived >= sent_at || t.acked) {
                return Some((Outcome::Ok, None));
            }
            None
        }
        Confirm::Array {
            pv,
            element,
            written,
        } => {
            let s = feed.sample(pv)?;
            let equal = array_matches(*element, s.array(), written);
            if equal && (s.arrived >= sent_at || t.acked) {
                return Some((Outcome::Ok, None));
            }
            None
        }
        Confirm::Judge(j) => {
            let mode = feed.scalar(&setting_pv("TEST_MODE"));
            let status = feed.text(&setting_pv("TEST_MODE_STATUS"));
            let expires = feed.int(&setting_pv("TEST_MODE_EXPIRES"));
            match j.judge(mode, status, expires, now) {
                JudgeOutcome::Wait => None,
                JudgeOutcome::Done => Some((Outcome::Ok, None)),
                JudgeOutcome::Refused => Some((
                    Outcome::Refused,
                    Some(
                        status
                            .unwrap_or("refused by the test-mode controller")
                            .to_string(),
                    ),
                )),
            }
        }
        Confirm::Fired(w) => {
            let time = |n: usize| feed.scalar(&node_pv(NODES[n], "LAST_TRIGGER_TIME"));
            match w.verdict(time, now - sent_at, window) {
                FireVerdict::Wait => None,
                FireVerdict::All { of } => {
                    Some((Outcome::Ok, Some(format!("fired {of} of {of} nodes"))))
                }
                FireVerdict::Some { fired, of, missing } => {
                    let names: Vec<&str> = missing.iter().map(|n| NODES[*n]).collect();
                    Some((
                        Outcome::Err,
                        Some(format!(
                            "fired {fired} of {of} nodes; no new acquisition on {}",
                            names.join(", ")
                        )),
                    ))
                }
                FireVerdict::None { of } => Some(match &t.ack_error {
                    Some(e) => (Outcome::Err, Some(e.clone())),
                    None => (
                        Outcome::Timeout,
                        Some(format!(
                            "none of {of} nodes took an acquisition in {window:.0} s"
                        )),
                    ),
                }),
            }
        }
    }
}

#[derive(Default)]
pub struct Writes {
    latest: Option<Batch>,
}

impl Writes {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn latest(&self) -> Option<&Batch> {
        self.latest.as_ref()
    }

    pub fn busy(&self) -> bool {
        self.latest.as_ref().is_some_and(|b| !b.done())
    }

    /// Sends `plans` as one batch; `false` (nothing sent) while busy or empty.
    pub fn begin(
        &mut self,
        registry: &Handle,
        label: String,
        noun: &'static str,
        plans: Vec<Plan>,
        feed: &mut Feed,
        now: f64,
    ) -> bool {
        if self.busy() || plans.is_empty() {
            return false;
        }
        let what = plans
            .iter()
            .map(|p| format!("{} \u{2190} {}", p.pv, value_text(&p.value)))
            .collect::<Vec<_>>()
            .join(", ");
        feed.log(
            super::feed::Level::Info,
            format!("sent {label}: {what}"),
            now,
        );
        let targets = plans
            .into_iter()
            .map(|plan| Target {
                rx: Some(registry.put(PvKey::new(plan.pv.clone()), plan.value.clone())),
                plan,
                acked: false,
                ack_error: None,
                outcome: Outcome::Pending,
                detail: None,
            })
            .collect();
        self.latest = Some(Batch {
            label,
            noun,
            sent_at: now,
            targets,
        });
        true
    }

    /// Ends the batch's targets still in flight (a Stop supersedes a Start).
    pub fn abandon(&mut self, detail: &str) {
        if let Some(b) = &mut self.latest {
            for t in b
                .targets
                .iter_mut()
                .filter(|t| t.outcome == Outcome::Pending)
            {
                t.outcome = Outcome::Err;
                t.detail = Some(detail.to_string());
            }
        }
    }

    /// Advances the batch; returns whether anything changed.
    pub fn poll(&mut self, feed: &mut Feed, now: f64) -> bool {
        let Some(b) = &mut self.latest else {
            return false;
        };
        let was_done = b.done();
        let sent_at = b.sent_at;
        let mut changed = false;
        for t in b
            .targets
            .iter_mut()
            .filter(|t| t.outcome == Outcome::Pending)
        {
            if let Some(rx) = &t.rx {
                match rx.try_recv() {
                    Ok(Ok(())) => {
                        t.acked = true;
                        t.rx = None;
                        changed = true;
                    }
                    // An ack that fails is reported only if the readback never
                    // arrives: the value may still have landed.
                    Ok(Err(e)) => {
                        t.ack_error = Some(e.to_string());
                        t.rx = None;
                        changed = true;
                    }
                    Err(TryRecvError::Empty) => {}
                    Err(TryRecvError::Disconnected) => {
                        t.ack_error = Some("the put never answered".into());
                        t.rx = None;
                    }
                }
            }
            if let Some((o, d)) = judge(t, feed, sent_at, now) {
                t.outcome = o;
                t.detail = d;
                changed = true;
            } else if now - sent_at >= t.plan.window {
                t.outcome = if t.ack_error.is_some() {
                    Outcome::Err
                } else {
                    Outcome::Timeout
                };
                t.detail = Some(t.ack_error.clone().unwrap_or_else(|| {
                    format!("no confirming readback in {:.0} s", t.plan.window)
                }));
                changed = true;
            }
        }
        if !was_done && b.done() {
            let level = if b.all_ok() {
                super::feed::Level::Info
            } else {
                super::feed::Level::Error
            };
            let line = b.summary();
            feed.log(level, line, now);
        }
        changed
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn a_table_value_reads_as_its_row_count() {
        let t = pv_registry::Table {
            labels: vec!["a".into()],
            names: vec!["a".into()],
            columns: vec![pv_registry::Column::Int(vec![1, 2, 3])],
        };
        assert_eq!(value_text(&PvValue::Table(t)), "[table, 3 rows]");
    }

    use super::*;
    use pv_registry::{PvStatus, Registry};

    const PV: &str = "LOOPBACK:TEST:NOT:SERVED";

    fn plan(window: f64) -> Plan {
        Plan {
            name: "x".into(),
            pv: PV.into(),
            value: PvValue::Long(5),
            confirm: Confirm::Equals {
                pv: PV.into(),
                value: 5.0,
            },
            window,
        }
    }

    #[test]
    fn large_uint32_ships_as_a_double() {
        assert_eq!(scalar_value(5.0), PvValue::Long(5));
        assert_eq!(scalar_value(4294967295.0), PvValue::Double(4294967295.0));
        assert_eq!(
            array_value(Element::U32, &[1.0, 4294967295.0]),
            PvValue::DoubleArray(vec![1.0, 4294967295.0])
        );
        assert_eq!(
            array_value(Element::U32, &[1.0, 2.0]),
            PvValue::LongArray(vec![1, 2])
        );
        assert_eq!(
            array_value(Element::I32, &[-1.0]),
            PvValue::LongArray(vec![-1])
        );
        assert_eq!(
            array_value(Element::F32, &[1.5]),
            PvValue::DoubleArray(vec![1.5])
        );
    }

    #[test]
    fn a_batch_ends_ok_only_on_its_readback() {
        let r = Registry::spawn();
        let mut f = Feed::new();
        let mut w = Writes::new();
        assert!(w.begin(
            &r,
            "x = 5".into(),
            "setting",
            vec![plan(10.0)],
            &mut f,
            100.0
        ));
        assert!(w.busy());
        assert!(
            !w.begin(&r, "y".into(), "setting", vec![plan(10.0)], &mut f, 100.0),
            "one at a time"
        );
        f.ingest(PV, PvStatus::Connected, Some(PvValue::Double(4.0)), 101.0);
        w.poll(&mut f, 101.0);
        assert!(w.busy(), "the old value confirms nothing");
        f.ingest(PV, PvStatus::Connected, Some(PvValue::Double(5.0)), 102.0);
        w.poll(&mut f, 102.0);
        assert!(!w.busy());
        assert!(w.latest().unwrap().all_ok());
        assert_eq!(
            w.latest().unwrap().summary(),
            "x = 5 \u{2192} 1 setting: 1 ok"
        );
    }

    #[test]
    fn no_readback_is_a_timeout_not_a_success() {
        let r = Registry::spawn();
        let mut f = Feed::new();
        let mut w = Writes::new();
        w.begin(&r, "x".into(), "setting", vec![plan(10.0)], &mut f, 100.0);
        w.poll(&mut f, 109.0);
        assert!(w.busy());
        w.poll(&mut f, 110.0);
        assert!(!w.busy());
        let b = w.latest().unwrap();
        assert!(!b.all_ok());
        assert!(b.first_error().unwrap().contains("x:"));
    }

    #[test]
    fn a_stale_equal_value_does_not_confirm_before_the_ack() {
        let r = Registry::spawn();
        let mut f = Feed::new();
        f.ingest(PV, PvStatus::Connected, Some(PvValue::Double(5.0)), 50.0);
        let mut w = Writes::new();
        w.begin(&r, "x".into(), "setting", vec![plan(10.0)], &mut f, 100.0);
        w.poll(&mut f, 100.0);
        assert!(w.busy(), "arrived before the put and no ack yet");
    }

    #[test]
    fn abandon_ends_what_is_in_flight() {
        let r = Registry::spawn();
        let mut f = Feed::new();
        let mut w = Writes::new();
        w.begin(&r, "x".into(), "request", vec![plan(90.0)], &mut f, 100.0);
        w.abandon("superseded by Stop");
        assert!(!w.busy());
        assert!(w
            .latest()
            .unwrap()
            .first_error()
            .unwrap()
            .contains("superseded"));
    }
}
