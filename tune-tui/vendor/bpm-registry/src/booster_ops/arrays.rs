//! The four 20,000-turn per-BPM arrays the Booster page plots.

use crate::booster::BoosterPv;

#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ArrayKind {
    Position,
    Intensity,
    MagnitudeA,
    MagnitudeB,
}

impl ArrayKind {
    pub fn label(self) -> &'static str {
        match self {
            Self::Position => "Position",
            Self::Intensity => "Intensity",
            Self::MagnitudeA => "Magnitude A",
            Self::MagnitudeB => "Magnitude B",
        }
    }

    pub fn unit(self) -> &'static str {
        match self {
            Self::Position => "mm",
            Self::Intensity => "",
            Self::MagnitudeA | Self::MagnitudeB => "counts",
        }
    }

    pub fn leaf(self) -> &'static str {
        match self {
            Self::Position => "POSITION",
            Self::Intensity => "INTENSITY",
            Self::MagnitudeA => "MAGNITUDE_A",
            Self::MagnitudeB => "MAGNITUDE_B",
        }
    }
}

pub fn array_pv(bpm: &str, k: ArrayKind) -> String {
    BoosterPv::bpm(bpm, k.leaf())
}

/// Position carries 999.99 on no-beam turns: those become NaN (a gap, never
/// a value). Other arrays pass through.
pub fn clean(k: ArrayKind, raw: &[f64]) -> Vec<f64> {
    match k {
        ArrayKind::Position => raw
            .iter()
            .map(|&x| if x.abs() >= 999.0 { f64::NAN } else { x })
            .collect(),
        _ => raw.to_vec(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn clean_position_masks_999() {
        let c = clean(ArrayKind::Position, &[1.0, 999.99, -999.99, -2.5]);
        assert_eq!(c[0], 1.0);
        assert!(c[1].is_nan() && c[2].is_nan());
        assert_eq!(c[3], -2.5);
        assert_eq!(clean(ArrayKind::Intensity, &[999.99]), vec![999.99]);
    }

    #[test]
    fn clean_masks_the_live_fixture() {
        let p = format!(
            "{}/tests/fixtures/booster/HP21L_POSITION.json",
            env!("CARGO_MANIFEST_DIR")
        );
        let v: serde_json::Value =
            serde_json::from_str(&std::fs::read_to_string(p).unwrap()).unwrap();
        let raw: Vec<f64> = v["value"]
            .as_array()
            .unwrap()
            .iter()
            .map(|x| x.as_f64().unwrap())
            .collect();
        assert_eq!(raw.len(), 20000);
        let c = clean(ArrayKind::Position, &raw);
        assert!(c.iter().all(|x| x.is_nan() || x.abs() < 999.0));
        assert!(c.iter().any(|x| x.is_finite()));
        assert!(c.iter().any(|x| x.is_nan()));
    }

    #[test]
    fn names() {
        assert_eq!(
            array_pv("HP21L", ArrayKind::MagnitudeA),
            "BOOSTER:BPM:HP21L:MAGNITUDE_A"
        );
        assert_eq!(ArrayKind::Position.unit(), "mm");
        assert_eq!(ArrayKind::Intensity.unit(), "");
        assert_eq!(ArrayKind::MagnitudeB.label(), "Magnitude B");
    }
}
