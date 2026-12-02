//! Put each returned orbit and its valid-turn counts on the physical plot axis.
use super::{Plane, Snapshot};
use bpm_registry::dring::orbit_order;
use std::collections::HashMap;

fn wire_slots(inventory: &[String], names: &[&str]) -> Result<Vec<Option<usize>>, String> {
    let mut by_name = HashMap::with_capacity(inventory.len());
    for (i, name) in inventory.iter().enumerate() {
        let bpm = name.strip_prefix("D:").unwrap_or(name);
        if by_name.insert(bpm, i).is_some() {
            return Err(format!("Duplicate BPM {bpm} in orbit inventory"));
        }
    }
    Ok(names
        .iter()
        .map(|&name| by_name.get(name).copied())
        .collect())
}

fn project_plane(plane: &mut Plane, slots: &[Option<usize>]) {
    plane.orbit = slots
        .iter()
        .map(|slot| slot.and_then(|i| plane.orbit[i]))
        .collect();
    if let Some(counts) = &mut plane.orbit_counts {
        *counts = slots
            .iter()
            .map(|slot| slot.map_or(0, |i| counts[i]))
            .collect();
    }
}

pub(super) fn project(snapshot: &mut Snapshot) -> Result<(), String> {
    let (h, v) = (orbit_order::names(false), orbit_order::names(true));
    let h_slots = wire_slots(&snapshot.bpms.h, h)?;
    let v_slots = wire_slots(&snapshot.bpms.v, v)?;
    // Old archive gates describe the whole shot. Their finite HP201 noise
    // and turn counts cannot establish that this particular pickup saw beam.
    let mut unpaired_h = h_slots.clone();
    unpaired_h[orbit_order::hp201_slot()] = None;
    for shot in &mut snapshot.shots {
        let paired = matches!(
            shot.orbit_evidence.as_str(),
            "live_paired_intensity" | "archive_paired_intensity"
        );
        project_plane(&mut shot.h, if paired { &h_slots } else { &unpaired_h });
        project_plane(&mut shot.v, &v_slots);
    }
    snapshot.bpms.h = h.iter().map(|&name| name.to_owned()).collect();
    snapshot.bpms.v = v.iter().map(|&name| name.to_owned()).collect();
    Ok(())
}
