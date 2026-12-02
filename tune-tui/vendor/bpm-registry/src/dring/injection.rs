//! The atomic fixed-window measurement shared by live, saved and replay results.
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

pub const RESULT_LEAF: &str = "INJ:RESULT";
pub const RESULT_PV: &str = "DR:BPM:TUNE:INJ:RESULT";
pub const EARLY_TURNS: [u16; 2] = [2, 129];
pub const LATE_TURNS: [u16; 2] = [338, 465];

/// Minimum coherent overlap with the predicted lattice for each fit version.
pub fn fixed_fit_overlap(algorithm: &str) -> Option<&'static str> {
    match algorithm {
        "injection-tune-delta-v1" => Some("0.80"),
        "injection-tune-delta-v2" => Some("0.60"),
        _ => None,
    }
}

pub fn early_fit_overlap(algorithm: &str) -> Option<&'static str> {
    match algorithm {
        "injection-tune-trajectory-v1" => Some("0.80"),
        "injection-tune-trajectory-v2" => Some("0.60"),
        _ => None,
    }
}

#[derive(Debug, Deserialize)]
pub struct Publication {
    pub schema_version: u32,
    pub algorithm: String,
    pub result_kind: String,
    pub acquisition_id: String,
    pub source_time_ms: u64,
    pub captured_at_ms: u64,
    pub published_at_ms: u64,
    pub stale_after_ms: u64,
    pub synthetic: bool,
    pub injection: Option<Measurement>,
    #[serde(default)]
    pub warnings: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Measurement {
    pub schema_version: u32,
    pub algorithm: String,
    pub acquisition_id: String,
    pub source_time_ms: u64,
    pub beam_evidence: String,
    pub mode_evidence: Option<ModeEvidence>,
    pub planes: BTreeMap<String, Plane>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ModeEvidence {
    pub global: ModeReadback,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ModeReadback {
    pub qualified: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Plane {
    pub state: String,
    pub reasons: Vec<String>,
    pub delta_q: Option<f64>,
    pub early: Window,
    pub late: Window,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Window {
    pub turn_start_1: usize,
    pub turn_stop_1: usize,
    pub q: Option<f64>,
    pub candidate_q: Option<f64>,
    pub n_channels: usize,
    pub n_digitizers: usize,
}

impl Measurement {
    pub fn qualified_mode(&self) -> bool {
        self.mode_evidence
            .as_ref()
            .is_some_and(|r| r.global.qualified)
    }

    pub fn matches(&self, id: &str, stamp: u64) -> bool {
        self.schema_version == 1
            && fixed_fit_overlap(&self.algorithm).is_some()
            && !id.is_empty()
            && stamp > 0
            && self.acquisition_id == id
            && self.source_time_ms == stamp
    }
}

impl Plane {
    pub fn accepted(&self) -> Option<f64> {
        self.delta_q.filter(|q| {
            q.is_finite()
                && self.state == "valid"
                && self.reasons.is_empty()
                && self.early.q.is_some_and(f64::is_finite)
                && self.late.q.is_some_and(f64::is_finite)
        })
    }
}

impl Publication {
    pub fn measurement(&self) -> Option<&Measurement> {
        self.injection.as_ref().filter(|m| {
            m.algorithm == self.algorithm && m.matches(&self.acquisition_id, self.source_time_ms)
        })
    }

    pub fn status(&self, now_ms: u64) -> &'static str {
        if self.schema_version != 1
            || fixed_fit_overlap(&self.algorithm).is_none()
            || self.published_at_ms == 0
        {
            return "INVALID";
        }
        if self.result_kind == "unavailable" {
            return "UNAVAILABLE";
        }
        if !matches!(self.result_kind.as_str(), "live" | "source_refresh") {
            return "INVALID SOURCE";
        }
        if self.source_time_ms > now_ms.saturating_add(25)
            || self.source_time_ms > self.captured_at_ms.saturating_add(25)
        {
            return "FUTURE SOURCE";
        }
        if self.synthetic {
            return "SYNTHETIC";
        }
        let Some(m) = self.measurement() else {
            return "MISSING OR MISMATCHED RESULT";
        };
        if now_ms.saturating_sub(self.source_time_ms) > self.stale_after_ms {
            return "STALE";
        }
        if m.beam_evidence != "paired_live_intensity" {
            return "UNQUALIFIED BEAM";
        }
        if !m.qualified_mode() {
            return "UNQUALIFIED MODE";
        }
        "LIVE"
    }
}
