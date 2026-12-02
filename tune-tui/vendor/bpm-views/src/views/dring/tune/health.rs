//! Operational Q is current only for a valid plane from a healthy, fresh,
//! unheld publication and the known effective settings.
use super::{pv, Feed, TuneResult, TuneState};
use serde_json::Value;

impl TuneState {
    /// An active SPEC monitor describes the current accepted revision. Once
    /// closed, a later RESULT can advance beyond the last monitored revision.
    pub(super) fn awaiting_revision(&self, result: &TuneResult) -> bool {
        match &self.accepted {
            Some(a) => !a.matches_result(result),
            None => self
                .observed_spec
                .as_ref()
                .is_some_and(|a| !a.reached_by(result)),
        }
    }

    pub fn source_age_ms(&self, feed: &Feed, now: f64) -> Option<f64> {
        let result_age = self
            .result
            .as_ref()
            .filter(|r| r.source_time_ms != 0)
            .map(|r| (now * 1000.0 - r.source_time_ms as f64).max(0.0));
        if !self.is_live_selection() {
            return result_age;
        }
        result_age.map(|age| age.max(server_age_ms(feed, now).unwrap_or(0.0)))
    }
    pub fn service_freshness(&self, feed: &Feed, now: f64) -> &'static str {
        if feed.text(&pv("RESULT")).is_none() {
            return "DISCONNECTED";
        }
        if self.browser.live_error.is_some() || self.result_error.is_some() {
            return "INVALID RESULT";
        }
        let Some(result) = self.browser.live_result.as_deref().or(self.result.as_ref()) else {
            return "WAITING";
        };
        let state = feed.int(&pv("STATE"));
        match state {
            Some(4) => return "SERVER ERROR",
            Some(5) => return "NO SOURCE",
            Some(1..=3) => {}
            _ => return "SERVER STATE UNKNOWN",
        }
        if result.source_time_ms == 0 {
            return "NO SOURCE";
        }
        if result.source_time_ms as f64 > now * 1000.0 + 25.0 {
            return "FUTURE SOURCE";
        }
        if self.awaiting_revision(result) {
            return "REANALYZING";
        }
        if state == Some(3)
            || (now * 1000.0 - result.source_time_ms as f64)
                .max(server_age_ms(feed, now).unwrap_or(0.0))
                > result.stale_after_ms()
        {
            return "STALE SOURCE";
        }
        if result.synthetic
            && result
                .effective_spec
                .pointer("/quality/suppress_synthetic")
                .and_then(Value::as_bool)
                .unwrap_or(true)
        {
            return "SYNTHETIC";
        }
        let beat = feed.sample(&pv("HEARTBEAT"));
        if !beat
            .is_some_and(|s| s.connected() && s.seen.is_some_and(|seen| now - seen.changed <= 5.0))
        {
            return "SERVER SILENT";
        }
        if state == Some(2) {
            "PROCESSING"
        } else {
            "LIVE"
        }
    }

    pub fn freshness(&self, feed: &Feed, now: f64) -> &'static str {
        let service = self.service_freshness(feed, now);
        if matches!(service, "LIVE" | "PROCESSING")
            && (self.result_held || !self.is_live_selection())
        {
            "HELD RESULT"
        } else {
            service
        }
    }

    /// Numeric operational readout follows server validity. Historical plots
    /// retain the immutable RESULT and are explicitly labeled when not current.
    pub fn current_q(&self, plane: &str, feed: &Feed, now: f64) -> Option<f64> {
        if !self.is_live_selection() || !matches!(self.freshness(feed, now), "LIVE" | "PROCESSING")
        {
            return None;
        }
        let r = self.result.as_ref()?;
        let p = r.planes.get(plane)?;
        let enabled = r
            .effective_spec
            .pointer(&format!("/planes/{plane}/enabled"))
            .and_then(Value::as_bool)
            != Some(false);
        p.q.filter(|q| enabled && matches!(p.state.as_str(), "valid" | "ok") && q.is_finite())
    }
}

fn server_age_ms(feed: &Feed, now: f64) -> Option<f64> {
    feed.sample(&pv("SOURCE_AGE_MS")).and_then(|s| {
        s.scalar()
            .filter(|age| age.is_finite() && *age >= 0.0)
            .map(|age| age + (now - s.arrived).max(0.0) * 1000.0)
    })
}
