//! Pure, EPICS-free domain model + PV-name builders for the BPM systems.
pub mod analysis;
pub mod booster;
pub mod booster_lattice;
pub mod booster_ops;
pub mod booster_orbit_packet;
pub mod booster_orbit_slots;
pub mod booster_status;
pub mod booster_tbt;
pub mod buffers;
pub mod display;
pub mod dring;
pub mod event_arm;
pub mod files;
pub mod iota;
pub mod iota_status;
pub mod lattice;
pub mod linac;
pub mod linac_lattice;
pub mod linac_status;
pub mod mi8;
pub mod mi8_lattice;
pub mod mi8_status;
pub mod model;
pub mod orbit;
pub mod orbit3d;
pub mod pip2;
pub mod playback;
pub mod signals;
pub mod spectrum;
pub mod status;
pub mod tune_scan;

pub use model::{Bpm, Digitizer, Plane, System, SystemId};

/// All modeled systems, in canonical order (matches `SystemId::ALL` and the
/// `SystemIndex` used by navigation): IOTA, MI8, PIP2, Booster, Linac, Delivery
/// Ring.
pub fn systems() -> Vec<System> {
    vec![
        iota::iota_system(),
        mi8::mi8_system(),
        pip2::pip2_system(),
        booster::booster_system(),
        linac::linac_system(),
        dring::dring_system(),
    ]
}

pub fn system_by_index(i: usize) -> Option<System> {
    systems().into_iter().nth(i)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn systems_in_canonical_order() {
        let s = systems();
        assert_eq!(s.len(), 6);
        assert_eq!(s[0].id, SystemId::Iota);
        assert_eq!(s[1].id, SystemId::Mi8);
        assert_eq!(s[2].id, SystemId::Pip2);
        assert_eq!(s[3].id, SystemId::Booster);
        assert_eq!(s[4].id, SystemId::Linac);
        assert_eq!(s[5].id, SystemId::Dring);
    }

    #[test]
    fn system_by_index_resolves() {
        assert_eq!(system_by_index(0).unwrap().id, SystemId::Iota);
        assert_eq!(system_by_index(3).unwrap().id, SystemId::Booster);
        assert_eq!(system_by_index(4).unwrap().id, SystemId::Linac);
        assert_eq!(system_by_index(5).unwrap().id, SystemId::Dring);
        assert!(system_by_index(6).is_none());
    }
}
