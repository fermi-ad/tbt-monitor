//! Test mode as a client sees it: the state `DR:BPM:TEST_MODE` reads, the banner,
//! the verifier's stages and per-BPM verdicts, and how a request is judged from
//! the readbacks. Its puts are not confirmed by the IOC: the outcome is what
//! `TEST_MODE` and `TEST_MODE_STATUS` read next.

use super::orbit::orbit_slots;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TestModeState {
    Off,
    On,
    Starting,
    Stopping,
}

impl TestModeState {
    pub fn name(self) -> &'static str {
        match self {
            TestModeState::Off => "off",
            TestModeState::On => "on",
            TestModeState::Starting => "starting",
            TestModeState::Stopping => "stopping",
        }
    }
}

pub fn test_mode_of(v: Option<f64>) -> Option<TestModeState> {
    match v {
        Some(0.0) => Some(TestModeState::Off),
        Some(1.0) => Some(TestModeState::On),
        Some(2.0) => Some(TestModeState::Starting),
        Some(3.0) => Some(TestModeState::Stopping),
        _ => None,
    }
}

/// Whether values may be synthetic: on, starting or stopping.
pub fn is_test_mode(s: Option<TestModeState>) -> bool {
    matches!(s, Some(x) if x != TestModeState::Off)
}

/// The banner's line. `expires` is `TEST_MODE_EXPIRES`, unix seconds.
pub fn test_mode_banner(
    state: TestModeState,
    expires: Option<i64>,
    now: f64,
    status: Option<&str>,
) -> String {
    let mut parts = vec!["TEST MODE".to_string(), "values are synthetic".to_string()];
    match expires {
        Some(at) if state == TestModeState::On && at > 0 => {
            let left = (at as f64 - now).max(0.0) as i64;
            let day = at.rem_euclid(86400);
            parts.push(format!(
                "on, stops {:02}:{:02} UTC ({}:{:02} left)",
                day / 3600,
                (day / 60) % 60,
                left / 60,
                left % 60
            ));
        }
        _ => parts.push(state.name().to_string()),
    }
    if let Some(s) = status.filter(|s| !s.is_empty()) {
        parts.push(s.to_string());
    }
    parts.join(" \u{b7} ")
}

/// What a status says may be left on boards after test mode.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Leftovers {
    /// Nodes whose gains may still be the test pattern.
    pub gains: Vec<String>,
    /// Nodes whose PVs may still hold test values.
    pub values: Vec<String>,
}

/// The `digitNN` list a phrase's text starts with (`digit10, digit11`).
fn list_after(text: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut rest = text;
    while let Some(tail) = rest.strip_prefix("digit") {
        let digits = tail.chars().take_while(char::is_ascii_digit).count();
        if digits == 0 {
            break;
        }
        out.push(format!("digit{}", &tail[..digits]));
        match tail[digits..].strip_prefix(", ") {
            Some(next) => rest = next,
            None => break,
        }
    }
    out
}

/// The `digitNN` list a phrase's text ends with.
fn list_before(text: &str) -> Vec<String> {
    let mut out = Vec::new();
    for part in text.rsplit(", ") {
        let word = part.rsplit(' ').next().unwrap_or("");
        let num = word.strip_prefix("digit");
        if num.map_or(true, |n| {
            n.is_empty() || !n.chars().all(|c| c.is_ascii_digit())
        }) {
            break;
        }
        out.insert(0, word.to_string());
        if part.contains(' ') {
            break;
        }
    }
    out
}

/// The leftovers `status` names.
pub fn test_mode_leftovers(status: Option<&str>) -> Leftovers {
    let Some(s) = status else {
        return Leftovers::default();
    };
    let mut gains = Vec::new();
    for (i, _) in s.match_indices("not confirmed on ") {
        gains.extend(list_after(&s[i + "not confirmed on ".len()..]));
    }
    for (i, _) in s.match_indices(" not restored after the last test") {
        for n in list_before(&s[..i]) {
            if !gains.contains(&n) {
                gains.push(n);
            }
        }
    }
    let mut values = Vec::new();
    for (i, _) in s.match_indices("no normal acquisition from ") {
        values.extend(list_after(&s[i + "no normal acquisition from ".len()..]));
    }
    Leftovers { gains, values }
}

/// `STAGES` (comma-separated) paired with `STAGE_RESULT`, as far as both go.
/// Results: 0 skipped, 1 pass, 2 fail.
pub fn test_stages(names: Option<&str>, results: Option<&[f64]>) -> Vec<(String, i64)> {
    let (Some(names), Some(results)) = (names, results) else {
        return Vec::new();
    };
    names
        .split(',')
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .zip(results)
        .map(|(n, r)| (n.to_string(), r.round() as i64))
        .collect()
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BpmVerdict {
    Untested,
    Pass,
    Fail,
}

/// `per_slot` (in `DR:BPM:ORBIT:BPMS` order) per ring index; NaN where it has
/// no entry.
pub fn per_ring(per_slot: Option<&[f64]>, bpms: Option<&str>) -> Vec<f64> {
    orbit_slots(bpms)
        .into_iter()
        .map(|s| {
            s.and_then(|s| per_slot.and_then(|a| a.get(s)).copied())
                .unwrap_or(f64::NAN)
        })
        .collect()
}

pub fn bpm_verdicts(per_slot: Option<&[f64]>, bpms: Option<&str>) -> Vec<BpmVerdict> {
    per_ring(per_slot, bpms)
        .into_iter()
        .map(|v| {
            if v == 1.0 {
                BpmVerdict::Pass
            } else if v == 2.0 {
                BpmVerdict::Fail
            } else {
                BpmVerdict::Untested
            }
        })
        .collect()
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TestRequest {
    Start,
    Extend,
    Stop,
}

impl TestRequest {
    pub fn name(self) -> &'static str {
        match self {
            TestRequest::Start => "start",
            TestRequest::Extend => "extend",
            TestRequest::Stop => "stop",
        }
    }

    /// How long the request may take to show in `TEST_MODE`, seconds.
    pub fn window(self) -> f64 {
        if self == TestRequest::Extend {
            15.0
        } else {
            90.0
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum JudgeOutcome {
    Wait,
    Done,
    Refused,
}

/// How long a start may read 0 with a `refused` status before that is its
/// refusal, though the status read the same when it was sent.
pub const REFUSAL_GRACE: f64 = 8.0;

/// Judges one request from the readbacks that arrive after it was sent. Built
/// when the request is sent, with the status and expiry it saw then.
#[derive(Debug, Clone)]
pub struct TestModeJudge {
    pub request: TestRequest,
    sent_at: f64,
    status: Option<String>,
    expires: Option<i64>,
    saw_transition: bool,
    status_moved: bool,
}

impl TestModeJudge {
    pub fn new(
        request: TestRequest,
        sent_at: f64,
        status: Option<String>,
        expires: Option<i64>,
    ) -> Self {
        Self {
            request,
            sent_at,
            status,
            expires,
            saw_transition: false,
            status_moved: false,
        }
    }

    fn new_refusal(&self, status: Option<&str>, now: f64) -> bool {
        status.is_some_and(|s| {
            s.starts_with("refused")
                && (Some(s) != self.status.as_deref()
                    || self.status_moved
                    || now - self.sent_at >= REFUSAL_GRACE)
        })
    }

    pub fn judge(
        &mut self,
        mode: Option<f64>,
        status: Option<&str>,
        expires: Option<i64>,
        now: f64,
    ) -> JudgeOutcome {
        if status.is_some() && status != self.status.as_deref() {
            self.status_moved = true;
        }
        let s = test_mode_of(mode);
        match self.request {
            TestRequest::Start => {
                if s == Some(TestModeState::Starting) {
                    self.saw_transition = true;
                }
                if s == Some(TestModeState::On) {
                    return JudgeOutcome::Done;
                }
                if s == Some(TestModeState::Off)
                    && (self.saw_transition || self.new_refusal(status, now))
                {
                    return JudgeOutcome::Refused;
                }
            }
            TestRequest::Extend => {
                if s == Some(TestModeState::Off) || self.new_refusal(status, now) {
                    return JudgeOutcome::Refused;
                }
                if expires.is_some_and(|e| e > self.expires.unwrap_or(0)) {
                    return JudgeOutcome::Done;
                }
            }
            TestRequest::Stop => {
                if s == Some(TestModeState::Off) {
                    return JudgeOutcome::Done;
                }
            }
        }
        JudgeOutcome::Wait
    }
}
