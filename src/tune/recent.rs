//! Rolling beam-confirmed history shared by the processor, archive seeder and read-only sidecar.
use std::collections::{BTreeMap, BTreeSet};

use anyhow::{Result, ensure};
use serde::{Deserialize, Serialize};

use super::{SourceProvenance, TuneResult, injection::InjectionResult};

mod store;
pub use store::{contains_shot, read, update_trajectory, upsert_shot};

pub const CAPACITY: usize = 200;
const FIRST: usize = 2;
const LAST: usize = 465;
const SAMPLES: usize = LAST - FIRST + 1;

pub type Layout = BTreeMap<String, Vec<String>>;
type ByPlane<T> = BTreeMap<String, T>;

/// A beam gate has independently confirmed this acquisition. Missing BPMs retain
/// their slots. Values are mm on turns 2..=465; invalid samples are represented by NaN.
pub struct BeamShot {
    pub id: String,
    pub source_time_ms: u64,
    pub sources: Vec<SourceProvenance>,
    pub orbit_evidence: String,
    pub calibration_sha256: Option<String>,
    pub bpms: Layout,
    pub positions: ByPlane<Vec<Vec<f32>>>,
    pub injection: Option<InjectionResult>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum OrbitSlice {
    #[default]
    Early,
    Late,
    Turn(u16),
}

impl OrbitSlice {
    fn index(self) -> Result<usize> {
        match self {
            Self::Early => Ok(0),
            Self::Late => Ok(1),
            Self::Turn(turn) if (FIRST..=LAST).contains(&(turn as usize)) => Ok(turn as usize),
            Self::Turn(_) => anyhow::bail!("orbit turn must be 2 through 465"),
        }
    }
}

impl<'de> Deserialize<'de> for OrbitSlice {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        #[derive(Deserialize)]
        #[serde(untagged)]
        enum Wire {
            Label(String),
            Turn(u16),
        }
        match Wire::deserialize(deserializer)? {
            Wire::Label(s) if s == "early" => Ok(Self::Early),
            Wire::Label(s) if s == "late" => Ok(Self::Late),
            Wire::Turn(t) if (FIRST..=LAST).contains(&(t as usize)) => Ok(Self::Turn(t)),
            _ => Err(serde::de::Error::custom(
                "orbit must be early, late or a stored turn from 2 through 465",
            )),
        }
    }
}

#[derive(Default, Debug, Clone, Serialize, Deserialize)]
pub struct ShortTune {
    pub early: Option<f64>,
    pub late: Option<f64>,
    pub delta: Option<f64>,
}

#[derive(Default, Debug, Serialize, Deserialize)]
struct Trajectory {
    points: Vec<(f64, Option<f64>)>,
    original: usize,
}

#[derive(Debug, Serialize)]
pub struct Plane {
    #[serde(flatten)]
    pub tune: ShortTune,
    pub trajectory: Vec<(f64, Option<f64>)>,
    pub original_trajectory_points: usize,
    pub orbit: Vec<Option<f32>>,
}

#[derive(Debug, Serialize)]
pub struct Shot {
    pub id: String,
    pub source_time_ms: u64,
    pub orbit_evidence: String,
    pub calibration_sha256: Option<String>,
    #[serde(flatten)]
    pub planes: ByPlane<Plane>,
}

#[derive(Debug, Serialize)]
pub struct Page {
    pub revision: String,
    pub bpms: Layout,
    pub shots: Vec<Shot>,
}

#[derive(Debug)]
pub enum Read {
    Unchanged(String),
    Page(Page),
}

fn short_tunes(injection: &InjectionResult) -> ByPlane<ShortTune> {
    injection
        .planes
        .iter()
        .map(|(name, p)| {
            (
                name.clone(),
                ShortTune {
                    early: p
                        .early
                        .q
                        .filter(|v| v.is_finite() && p.early.reasons.is_empty()),
                    late: p
                        .late
                        .q
                        .filter(|v| v.is_finite() && p.late.reasons.is_empty()),
                    delta: p.delta_q.filter(|v| {
                        v.is_finite()
                            && p.state == "valid"
                            && p.early.reasons.is_empty()
                            && p.late.reasons.is_empty()
                    }),
                },
            )
        })
        .collect()
}

fn projected_trajectories(result: &TuneResult) -> ByPlane<Trajectory> {
    const MAX_POINTS: usize = 1024;
    result
        .planes
        .iter()
        .map(|(name, plane)| {
            // Both ends in the source are zero-based, with an exclusive upper bound.
            let point = |w: &super::WindowResult| {
                (
                    (w.start_turn as f64 + w.end_turn_exclusive as f64 + 1.0) / 2.0,
                    w.q.filter(|q| q.is_finite() && matches!(w.state.as_str(), "valid" | "ok")),
                )
            };
            let n = plane.windows.len();
            let points = if n <= MAX_POINTS {
                plane.windows.iter().map(point).collect()
            } else {
                // Preserve real extrema at real turn coordinates. Any gap in a
                // bucket breaks the polyline, including when the screen is very dense.
                let mut points = Vec::with_capacity(MAX_POINTS);
                for group in plane.windows.chunks(n.div_ceil(MAX_POINTS / 2)) {
                    if let Some(gap) = group.iter().find(|w| point(w).1.is_none()) {
                        points.push(point(gap));
                        continue;
                    }
                    let mut min = point(&group[0]);
                    let mut max = min;
                    for p in group.iter().map(point) {
                        if p.1 < min.1 {
                            min = p;
                        }
                        if p.1 >= max.1 {
                            max = p;
                        }
                    }
                    let (first, last) = if min.0 <= max.0 {
                        (min, max)
                    } else {
                        (max, min)
                    };
                    points.push(first);
                    if first.0 != last.0 {
                        points.push(last);
                    }
                }
                points
            };
            (
                name.clone(),
                Trajectory {
                    points,
                    original: n,
                },
            )
        })
        .collect()
}

/// Store orbit slices contiguously, allowing a bounded SQL substr() to read
/// precisely one selected turn or average without materializing all waveforms.
fn encode_orbit(shot: &BeamShot) -> Result<(usize, Vec<u8>)> {
    ensure!(
        shot.bpms.len() == 2 && shot.positions.len() == 2,
        "need horizontal and vertical BPM layout"
    );
    let mut names = BTreeSet::new();
    let mut channels = Vec::new();
    for plane in ["H", "V"] {
        let ids = shot
            .bpms
            .get(plane)
            .ok_or_else(|| anyhow::anyhow!("missing {plane} layout"))?;
        let positions = shot
            .positions
            .get(plane)
            .ok_or_else(|| anyhow::anyhow!("missing {plane} positions"))?;
        ensure!(
            ids.len() == positions.len() && ids.len() <= 60,
            "invalid {plane} position count"
        );
        for (id, values) in ids.iter().zip(positions) {
            ensure!(
                !id.is_empty() && id.len() <= 64 && names.insert(id),
                "invalid or duplicate BPM name"
            );
            ensure!(
                values.is_empty() || values.len() == SAMPLES,
                "wrong number of samples for {id}"
            );
            channels.push(if shot.calibration_sha256.is_some() {
                values.as_slice()
            } else {
                &[]
            });
        }
    }
    ensure!(!channels.is_empty(), "empty BPM layout");
    let mut bytes = Vec::with_capacity(channels.len() * 4 * (SAMPLES + 2));
    for start in [0, 338 - FIRST] {
        for ch in &channels {
            let mut sum = 0.0f64;
            let mut n = 0;
            for &value in ch.get(start..start + 128).unwrap_or_default() {
                if value.is_finite() {
                    sum += f64::from(value);
                    n += 1;
                }
            }
            let mean = if n == 0 {
                f32::NAN
            } else {
                (sum / f64::from(n)) as f32
            };
            bytes.extend_from_slice(&mean.to_le_bytes());
        }
    }
    for turn in 0..SAMPLES {
        for ch in &channels {
            let value = ch
                .get(turn)
                .copied()
                .filter(|v| v.is_finite())
                .unwrap_or(f32::NAN);
            bytes.extend_from_slice(&value.to_le_bytes());
        }
    }
    Ok((channels.len(), bytes))
}

#[cfg(test)]
mod tests;
