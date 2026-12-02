//! Rolling beam-confirmed history shared by the processor, archive seeder and read-only sidecar.
use std::collections::{BTreeMap, BTreeSet};

use anyhow::{Result, ensure};
use serde::{Deserialize, Serialize};

use super::{
    SourceProvenance, TuneResult,
    injection::{EARLY_TUNE_MAX_TURN, EarlyTunePoint, EarlyTuneTrajectory, InjectionResult},
};

mod store;
pub use store::{
    contains_shot, read, read_redis, read_saved, read_saved_orbit, update_trajectory, upsert_shot,
    upsert_shot_with_early,
};
pub(crate) use store::{
    import_redis, project_retained_orbit, read_saved_orbit_redis, update_trajectory_redis,
    upsert_shot_redis,
};

pub const CAPACITY: usize = 200;
pub const DATABASE_FILE: &str = "recent-injections/history.sqlite";
const FIRST: usize = 2;
const LEGACY_LAST_TURN: usize = 465;
pub const MAX_ORBIT_TURN: usize = EARLY_TUNE_MAX_TURN;
const MAX_ORBIT_SAMPLES: usize = MAX_ORBIT_TURN - FIRST + 1;

pub type Layout = BTreeMap<String, Vec<String>>;
type ByPlane<T> = BTreeMap<String, T>;

/// A beam gate has independently confirmed this acquisition. Missing BPMs retain
/// their slots. Values are mm starting at stored turn 2, through turn 1000 at
/// most. Unqualified samples are NaN and a short array leaves a gap after it.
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
    Range {
        start: u16,
        end: u16,
    },
}

impl OrbitSlice {
    /// The first two stored slots are compatibility means. All other slots
    /// have the same index as their one-based stored turn.
    fn slots(self) -> Result<(usize, usize)> {
        let (start, end, max) = match self {
            Self::Early => return Ok((0, 1)),
            Self::Late => return Ok((1, 1)),
            Self::Turn(turn) => (turn, turn, LEGACY_LAST_TURN),
            Self::Range { start, end } => (start, end, MAX_ORBIT_TURN),
        };
        let (start, end) = (usize::from(start), usize::from(end));
        ensure!(
            start >= FIRST && start <= end && end <= max,
            "orbit requires 2 <= start <= end <= {max}"
        );
        Ok((start, end - start + 1))
    }
}

impl<'de> Deserialize<'de> for OrbitSlice {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        #[derive(Deserialize)]
        #[serde(untagged)]
        enum Wire {
            Label(String),
            Turn(u16),
            Range { start: u16, end: u16 },
        }
        let slice = match Wire::deserialize(deserializer)? {
            Wire::Label(s) if s == "early" => Self::Early,
            Wire::Label(s) if s == "late" => Self::Late,
            Wire::Turn(turn) => Self::Turn(turn),
            Wire::Range { start, end } => Self::Range { start, end },
            Wire::Label(_) => return Err(serde::de::Error::custom("unknown legacy orbit window")),
        };
        slice.slots().map_err(serde::de::Error::custom)?;
        Ok(slice)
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
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub orbit_counts: Vec<u16>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub early_trajectory: Vec<EarlyTunePoint>,
}

#[derive(Debug, Serialize)]
pub struct Shot {
    pub id: String,
    pub source_time_ms: u64,
    pub orbit_evidence: String,
    pub calibration_sha256: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub fixed_tune_algorithm: Option<&'static str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub fixed_tune_evidence: Option<&'static str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub early_tune_algorithm: Option<&'static str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub early_tune_evidence: Option<&'static str>,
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

/// Store orbit samples in turn order. The precomputed means keep legacy reads
/// cheap. A range query reads only the selected part of the retained prefix.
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
                values.len() <= MAX_ORBIT_SAMPLES,
                "too many orbit samples for {id}"
            );
            channels.push(if shot.calibration_sha256.is_some() {
                values.as_slice()
            } else {
                &[]
            });
        }
    }
    ensure!(!channels.is_empty(), "empty BPM layout");
    let samples = channels.iter().map(|c| c.len()).max().unwrap_or(0);
    let mut bytes = Vec::with_capacity(channels.len() * 4 * (samples + 2));
    for start in [0, 338 - FIRST] {
        for ch in &channels {
            let mut sum = 0.0f64;
            let mut n = 0;
            for &value in ch.iter().skip(start).take(128) {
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
    for turn in 0..samples {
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
