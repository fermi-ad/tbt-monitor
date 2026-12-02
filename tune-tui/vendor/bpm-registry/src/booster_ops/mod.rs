//! Booster page orbit model: assembling per-crate orbit tables into one
//! machine orbit (`orbit`) and saved reference orbits (`reference`). Pure,
//! no EPICS types; word decoding is `booster_orbit_packet`'s.

pub mod arrays;
pub mod flash_hold;
pub mod flash_int;
pub mod orbit;
pub mod reference;
pub mod settings;
pub mod timers;
pub mod tune;

pub use orbit::{assemble, history_len, record_label};
pub use reference::{capture, delta, list, load, save, OrbitRef};

/// Which orbit PV a view reads. See `orbit` for how `record` indexes each.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum OrbitSource {
    Flash,
    FlashHistory,
    Smooth,
    Closed,
}

impl OrbitSource {
    pub fn label(self) -> &'static str {
        match self {
            Self::Flash => "Flash",
            Self::FlashHistory => "Flash history",
            Self::Smooth => "Smooth",
            Self::Closed => "Closed",
        }
    }

    /// PV leaf (without the `_<NN>` crate suffix).
    pub fn crate_leaf(self) -> &'static str {
        match self {
            Self::Flash => "FLASH_ORBIT",
            Self::FlashHistory => "FLASH_ORBIT_H",
            Self::Smooth => "SMOOTH_ORBIT",
            Self::Closed => "CLOSED_ORBIT",
        }
    }

    /// Can `record` step through more than one record?
    pub fn has_history(self) -> bool {
        !matches!(self, Self::Flash)
    }

    /// Lowercase file-name token.
    pub fn file_token(self) -> &'static str {
        match self {
            Self::Flash => "flash",
            Self::FlashHistory => "flash-history",
            Self::Smooth => "smooth",
            Self::Closed => "closed",
        }
    }
}

/// One plane's positions in roster order (`booster::BPM_CONFIG`, names
/// starting `H` or `V`). NaN = no data, never 0.
#[derive(Debug, Clone, PartialEq)]
pub struct Plane {
    pub names: Vec<&'static str>,
    pub pos: Vec<f64>,
}

/// A whole-machine orbit. `intensity_h` is parallel to `h.names`,
/// `intensity_v` to `v.names`; NaN = none. `assemble` fills them from the
/// record (long-section horizontals only, V none); `flash_int::apply` puts in
/// the per-BPM values a new-front-end crate publishes with its flash orbit.
#[derive(Debug, Clone, PartialEq)]
pub struct BoosterOrbit {
    pub h: Plane,
    pub v: Plane,
    pub intensity_h: Vec<f64>,
    pub intensity_v: Vec<f64>,
    /// `HH:MM:SS turn N` of the newest record used, if any.
    pub stamp: Option<String>,
    /// `(crate_nn, seconds behind the newest crate's record)`; `None` = the
    /// crate supplied no real record.
    pub per_crate_age: Vec<(&'static str, Option<f64>)>,
}

#[cfg(test)]
pub(crate) fn fixture_words(name: &str) -> Vec<u32> {
    let p = format!(
        "{}/tests/fixtures/booster/{name}.json",
        env!("CARGO_MANIFEST_DIR")
    );
    let v: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(p).unwrap()).unwrap();
    v["value"]
        .as_array()
        .unwrap()
        .iter()
        .map(|x| x.as_u64().unwrap() as u32)
        .collect()
}
