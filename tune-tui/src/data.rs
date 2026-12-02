//! Types used by the read-only command-line diagnostics.
use std::collections::HashMap;

use anyhow::{Result, bail, ensure};
use serde::{Deserialize, Serialize};

pub const MAX_SHOTS: usize = 200;

#[derive(Clone, Copy, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct TurnRange {
    pub start: u16,
    pub end: u16,
}

impl Default for TurnRange {
    fn default() -> Self {
        Self::STANDARD
    }
}

impl TurnRange {
    pub const STANDARD: Self = Self { start: 2, end: 465 };

    pub fn validate(self) -> Result<Self> {
        ensure!(
            2 <= self.start && self.start <= self.end && self.end <= 1000,
            "Use turns 2–1,000 in ascending order"
        );
        Ok(self)
    }

    pub fn parse(input: &str) -> Result<Self> {
        let (start, end) = if let Some((start, end)) = input.split_once(['-', '–']) {
            (start.trim().parse()?, end.trim().parse()?)
        } else {
            let mut words = input.split_whitespace();
            let start = words.next().unwrap_or_default().parse()?;
            let end = words.next().map(str::parse).transpose()?.unwrap_or(start);
            ensure!(
                words.next().is_none(),
                "Enter one turn or a start and end turn"
            );
            (start, end)
        };
        Self { start, end }.validate()
    }
}

fn named_slots(names: &[String], vertical: bool) -> Result<[Option<usize>; 60]> {
    let mut slots = HashMap::with_capacity(names.len());
    for (index, name) in names.iter().enumerate() {
        let name = name.strip_prefix("D:").unwrap_or(name);
        if slots.insert(name, index).is_some() {
            bail!("Duplicate BPM {name} in orbit inventory");
        }
    }
    Ok(bpm_registry::dring::orbit_order::names(vertical).map(|name| slots.get(name).copied()))
}

fn reorder(values: &[Option<f64>], slots: &[Option<usize>; 60]) -> Vec<Option<f64>> {
    slots
        .iter()
        .map(|slot| slot.and_then(|i| values.get(i).copied().flatten()))
        .collect()
}

#[derive(Clone, Debug, Serialize)]
pub struct CurrentOrbit {
    pub h: Vec<Option<f64>>,
    pub v: Vec<Option<f64>>,
}

impl CurrentOrbit {
    pub fn from_wire(names: &[String], positions: &[Option<f64>]) -> Result<Self> {
        ensure!(
            positions.is_empty() || positions.len() == names.len(),
            "Current position count does not match the BPM inventory"
        );
        Ok(Self {
            h: reorder(positions, &named_slots(names, false)?),
            v: reorder(positions, &named_slots(names, true)?),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn diagnostic_orbits_keep_missing_readings_under_their_own_names() {
        let names = ["VP206", "HP203", "D:HP301", "VP302", "VP204"].map(String::from);
        let orbit =
            CurrentOrbit::from_wire(&names, &[Some(1.0), Some(2.0), Some(3.0), Some(4.0), None])
                .unwrap();
        assert_eq!(&orbit.h[..3], &[Some(3.0), None, Some(2.0)]);
        assert_eq!(&orbit.v[..4], &[Some(4.0), None, None, Some(1.0)]);
    }
}
