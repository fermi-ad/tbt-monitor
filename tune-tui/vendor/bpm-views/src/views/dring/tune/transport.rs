//! The editor's TUNE settings envelopes. Both tune displays read RESULT
//! through the same checked model in `bpm_registry::dring::tune_result`.
use bpm_registry::dring::tune_result::TuneResult;
use serde::{Deserialize, Serialize};
use serde_json::Value;
/// Added to the four read-only RESULT/health monitors while the editor is
/// open or a request still needs its receipt and accepted readback.
pub const SETTINGS_LEAVES: [&str; 4] = ["SPEC", "SPEC_STATUS", "DEFAULT_SPEC", "SCHEMA"];

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct AcceptedSpec {
    pub revision: u64,
    pub spec: Value,
}

impl AcceptedSpec {
    pub(super) fn matches_result(&self, r: &TuneResult) -> bool {
        r.configuration_revision == self.revision && r.effective_spec == self.spec
    }

    /// A later result also releases this comparison once SPEC is unmonitored.
    pub(super) fn reached_by(&self, r: &TuneResult) -> bool {
        r.configuration_revision > self.revision || self.matches_result(r)
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct SpecRequest {
    pub request_id: String,
    pub expected_revision: u64,
    pub spec: Value,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct SpecReceipt {
    pub request_id: String,
    pub accepted: bool,
    pub revision: u64,
    pub message: String,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Planes {
    X,
    Y,
    #[default]
    Both,
}
impl Planes {
    pub fn keys(self) -> &'static [&'static str] {
        match self {
            Self::X => &["H"],
            Self::Y => &["V"],
            Self::Both => &["H", "V"],
        }
    }
    pub fn label(self) -> &'static str {
        match self {
            Self::X => "X",
            Self::Y => "Y",
            Self::Both => "Both",
        }
    }
}
pub fn plane_label(key: &str) -> &'static str {
    if key == "H" {
        "X"
    } else {
        "Y"
    }
}
