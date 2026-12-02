//! The server's tune measurement, `DR:BPM:TUNE:RESULT`: tbt-monitor's
//! versioned JSON contract (schema 1). The Delivery Ring TBT waterfall and
//! the dedicated TUNE view share this parser and the four RESULT/health
//! monitors in [`WATCHED`]. The waterfall only reads. The dedicated
//! settings editor manages its own monitors and explicit settings Apply.
//!
//! The server reports the real fractional tune (the Delivery Ring's
//! horizontal near 0.65, searched in 0.62–0.68 by its default spec); the
//! waterfall draws it as reported. One BPM alone sees only the folded value
//! ([`fold`]), which is what the Local source shows.

use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::BTreeMap;

/// Read-only TUNE leaves used by either server-result display.
pub const WATCHED: [&str; 4] = ["RESULT", "HEARTBEAT", "SOURCE_AGE_MS", "STATE"];

pub fn pv(leaf: &str) -> String {
    format!("DR:BPM:TUNE:{leaf}")
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct TuneResult {
    pub schema_version: u32,
    pub algorithm: String,
    pub software_version: String,
    pub generation: u64,
    pub acquisition_id: String,
    pub source_time_ms: u64,
    pub processed_at_ms: u64,
    pub configuration_revision: u64,
    pub result_kind: String,
    pub synthetic: bool,
    pub processing_ms: u64,
    pub effective_spec: Value,
    pub sources: Vec<SourceProvenance>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub injection: Option<super::injection::Measurement>,
    pub planes: BTreeMap<String, PlaneResult>,
    pub warnings: Vec<String>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct SourceProvenance {
    pub id: String,
    pub source_key: String,
    pub source_stream_id: String,
    pub intensity_stream_id: Option<String>,
    pub sample_count: usize,
    pub intensity_sample_count: Option<usize>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct PlaneResult {
    pub state: String,
    pub reasons: Vec<String>,
    pub mode: String,
    pub requested_n: usize,
    pub available_n: usize,
    pub selected_members: Vec<String>,
    pub available_turns: usize,
    pub used_turns: usize,
    pub fit_windows: usize,
    pub q: Option<f64>,
    /// The spectrum's tune coordinates, strictly increasing.
    pub spectrum_tune: Vec<f64>,
    pub windows: Vec<WindowResult>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct WindowResult {
    pub start_turn: usize,
    pub end_turn_exclusive: usize,
    pub center_turn: usize,
    pub state: String,
    pub reasons: Vec<String>,
    pub q: Option<f64>,
    pub candidate_q: Option<f64>,
    pub raw_q: Option<f64>,
    pub tracked_q: Option<f64>,
    pub confidence: Option<f64>,
    pub beam_fraction: Option<f64>,
    pub suspicious_step: bool,
    pub used_raw_fallback: bool,
    /// One value per `spectrum_tune` point; `None` = no value there.
    pub spectrum_power: Vec<Option<f64>>,
}

impl WindowResult {
    /// The server called this window good and gave it a tune. The state
    /// words (`valid`, `ok`; PR #10's fixtures also use `low_confidence`)
    /// are not yet checked against the live server.
    pub fn ok(&self) -> bool {
        matches!(self.state.as_str(), "valid" | "ok") && self.q.is_some_and(f64::is_finite)
    }
}

impl PlaneResult {
    /// The window at this exact reported turn, independent of another
    /// plane's window count, gaps or starting turn.
    pub fn window_at(&self, center_turn: usize) -> Option<&WindowResult> {
        let index = self
            .windows
            .binary_search_by_key(&center_turn, |w| w.center_turn)
            .ok()?;
        self.windows.get(index)
    }
}

impl TuneResult {
    /// Identifies one publication, including a reanalysis of the same spill.
    pub fn identity(&self) -> (u64, &str, u64, u64) {
        (
            self.generation,
            &self.acquisition_id,
            self.configuration_revision,
            self.processed_at_ms,
        )
    }

    /// A source older than this is stale (`quality.stale_after_ms`, 30 s
    /// when the spec does not say).
    pub fn stale_after_ms(&self) -> f64 {
        self.effective_spec
            .pointer("/quality/stale_after_ms")
            .and_then(Value::as_f64)
            .filter(|v| v.is_finite() && *v > 0.0)
            .unwrap_or(30_000.0)
    }

    /// The tune band the server tracks a plane in
    /// (`planes.<plane>.trajectory_band`), when the spec gives one.
    pub fn trajectory_band(&self, plane: &str) -> Option<[f64; 2]> {
        let b = self
            .effective_spec
            .pointer(&format!("/planes/{plane}/trajectory_band"))?
            .as_array()?;
        let (lo, hi) = (b.first()?.as_f64()?, b.get(1)?.as_f64()?);
        (lo.is_finite() && hi.is_finite() && lo < hi).then_some([lo, hi])
    }

    pub fn validate(&self) -> Result<(), String> {
        if self.schema_version != 1 {
            return Err(format!("unsupported result schema {}", self.schema_version));
        }
        for (name, p) in &self.planes {
            if !["H", "V"].contains(&name.as_str()) {
                return Err(format!("unknown plane {name}"));
            }
            if p.spectrum_tune.iter().any(|v| !v.is_finite())
                || p.spectrum_tune.windows(2).any(|v| v[0] >= v[1])
            {
                return Err(format!("{name}: invalid frequency coordinates"));
            }
            if p.windows
                .windows(2)
                .any(|w| w[0].center_turn >= w[1].center_turn)
            {
                return Err(format!("{name}: unordered window centers"));
            }
            for w in &p.windows {
                if w.start_turn >= w.end_turn_exclusive
                    || w.center_turn < w.start_turn
                    || w.center_turn >= w.end_turn_exclusive
                {
                    return Err(format!("{name}: invalid window bounds"));
                }
                if !w.spectrum_power.is_empty() && w.spectrum_power.len() != p.spectrum_tune.len() {
                    return Err(format!("{name}: spectrum axis/value length mismatch"));
                }
            }
        }
        Ok(())
    }
}

/// `RESULT`'s text as a checked result.
pub fn parse(text: &str) -> Result<TuneResult, String> {
    let r: TuneResult = serde_json::from_str(text).map_err(|e| e.to_string())?;
    r.validate()?;
    Ok(r)
}

/// A fractional tune folded into 0..0.5: `q` and `1 − q` look the same to
/// one BPM sampled once a turn. The waterfall draws the server's tune
/// unfolded (it is the real tune); this is for matching it to Local's.
pub fn fold(q: f64) -> f64 {
    let f = q.rem_euclid(1.0);
    if f > 0.5 {
        1.0 - f
    } else {
        f
    }
}

#[cfg(test)]
#[path = "tune_result_tests.rs"]
mod tests;
