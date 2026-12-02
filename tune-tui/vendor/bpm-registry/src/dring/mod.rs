//! Delivery Ring roster and PV names (delivery-ring-bpms `docs/PV-HANDOFF.md`,
//! `docs/EPICS_PVS.md`). Six houses, five nodes a house, four BPMs a node: 30
//! nodes, 120 BPMs. `digit240` (staging) is left out. BPM names are unique, so
//! per-BPM PVs carry no node segment. Everything here is ported from the
//! Flutter page's `lib/core/dring/`, keeping its test vectors.

pub mod array_edit;
pub mod injection;
pub mod listing;
pub mod orbit;
pub mod orbit_order;
pub mod ref_file;
pub mod settings_text;
pub mod soft_trigger;
pub mod spectrum;
pub mod status;
pub mod tbt;
pub mod tbt_tune;
pub mod test_mode;
pub mod tune_result;

use crate::model::{Bpm, Digitizer, Plane, System, SystemId};

/// The IOC namespace.
pub const NS: &str = "DR:BPM:";

/// The six houses, in ring order.
pub const HOUSES: [u32; 6] = [10, 20, 30, 40, 50, 60];

pub const NODES_PER_HOUSE: usize = 5;

/// The 30 nodes, house by house (the grid's column order).
pub const NODES: [&str; 30] = [
    "digit10", "digit11", "digit12", "digit13", "digit14", //
    "digit20", "digit21", "digit22", "digit23", "digit24", //
    "digit30", "digit31", "digit32", "digit33", "digit34", //
    "digit40", "digit41", "digit42", "digit43", "digit44", //
    "digit50", "digit51", "digit52", "digit53", "digit54", //
    "digit60", "digit61", "digit62", "digit63", "digit64",
];

/// Each node's BPMs in channel order. BPM *d* of a node owns `GAIN` / `DELAY`
/// entries 2*d* and 2*d*+1.
pub const NODE_BPMS: [[&str; 4]; 30] = [
    ["HP101", "VP102", "HP103", "VP104"],
    ["HP105", "VP106", "HP107", "VP108"],
    ["HP109", "VP110", "HP111", "VP112"],
    ["HP113", "VP114", "HP115", "VP116"],
    ["HP117", "VP118", "HP119", "VP119"],
    ["VP219", "HP219", "VP218", "HP217"],
    ["VP216", "HP215", "VP214", "HP213"],
    ["VP212", "HP211", "VP210", "HP209"],
    ["VP208", "HP207", "VP206", "HP205"],
    ["VP204", "HP203", "VP202", "HP201"],
    ["HP301", "VP302", "HP303", "VP304"],
    ["HP305", "VP306", "HP307", "VP308"],
    ["HP309", "VP310", "HP311", "VP312"],
    ["HP313", "VP314", "HP315", "VP316"],
    ["HP317", "VP318", "HP319", "VP319"],
    ["VP419", "HP419", "VP418", "HP417"],
    ["VP416", "HP415", "VP414", "HP413"],
    ["VP412", "HP411", "VP410", "HP409"],
    ["VP408", "HP407", "VP406", "HP405"],
    ["VP404", "HP403", "VP402", "HP401"],
    ["HP501", "VP502", "HP503", "VP504"],
    ["HP505", "VP506", "HP507", "VP508"],
    ["HP509", "VP510", "HP511", "VP512"],
    ["HP513", "VP514", "HP515", "VP516"],
    ["HP517", "VP518", "HP519", "VP519"],
    ["VP619", "HP619", "VP618", "HP617"],
    ["VP616", "HP615", "VP614", "HP613"],
    ["VP612", "HP611", "VP610", "HP609"],
    ["VP608", "HP607", "VP606", "HP605"],
    ["VP604", "HP603", "VP602", "HP601"],
];

/// The BPMs whose turn-by-turn arrays production has always rotated by one:
/// index *i* holds turn *i*+1, the last index turn 0.
pub const ROTATED: [&str; 2] = ["HP303", "VP304"];

pub const BPM_COUNT: usize = 120;

/// Every BPM, house by house: a BPM's ring index is its index here, and the
/// order of every orbit array the map gives (`DR:BPM:ORBIT:BPMS`).
pub fn ring_bpms() -> Vec<&'static str> {
    NODE_BPMS.iter().flatten().copied().collect()
}

/// Name of ring index `i`.
pub fn bpm_at(i: usize) -> &'static str {
    NODE_BPMS[i / 4][i % 4]
}

pub fn index_of(bpm: &str) -> Option<usize> {
    NODE_BPMS.iter().flatten().position(|b| *b == bpm)
}

pub fn plane_of(bpm: &str) -> Plane {
    if bpm.starts_with('V') {
        Plane::Vertical
    } else {
        Plane::Horizontal
    }
}

fn plane_indices(plane: Plane) -> Vec<usize> {
    (0..BPM_COUNT)
        .filter(|&i| plane_of(bpm_at(i)) == plane)
        .collect()
}

/// Ring indices of the horizontal BPMs, in ring order.
pub fn h_indices() -> Vec<usize> {
    plane_indices(Plane::Horizontal)
}

/// Ring indices of the vertical BPMs, in ring order.
pub fn v_indices() -> Vec<usize> {
    plane_indices(Plane::Vertical)
}

pub fn house_of_node(node: usize) -> u32 {
    HOUSES[node / NODES_PER_HOUSE]
}

pub fn node_index_of(bpm: &str) -> Option<usize> {
    index_of(bpm).map(|i| i / 4)
}

pub fn house_of(bpm: &str) -> Option<u32> {
    node_index_of(bpm).map(house_of_node)
}

pub fn channel_of(bpm: &str) -> Option<usize> {
    index_of(bpm).map(|i| i % 4)
}

/// `digit21` to `21` (the grid column header).
pub fn node_label(node: &str) -> &str {
    node.strip_prefix("digit").unwrap_or(node)
}

/// The number in a BPM's name: `HP301` to 301.
pub fn bpm_number(bpm: &str) -> u32 {
    bpm.get(2..).and_then(|s| s.parse().ok()).unwrap_or(0)
}

/// Legacy's in-band no-beam placeholder `INTENSITY` of `bpm` (1000 + n), as the
/// float32 the IOC serves. Our stack marks a no-beam turn with `POSITION`
/// 999.99 instead and keeps the measured intensity.
pub fn no_beam_intensity(bpm: &str) -> f64 {
    f64::from((1000.0 + f64::from(bpm_number(bpm))) as f32)
}

pub fn bpm_pv(bpm: &str, leaf: &str) -> String {
    format!("{NS}{bpm}:{leaf}")
}

pub fn node_pv(node: &str, leaf: &str) -> String {
    format!("{NS}{node}:{leaf}")
}

pub fn setting_pv(setting: &str) -> String {
    format!("{NS}{setting}")
}

pub fn orbit_pv(orbit: &str, leaf: &str) -> String {
    format!("{NS}ORBIT:{orbit}:{leaf}")
}

pub fn orbit_builder_pv(leaf: &str) -> String {
    format!("{NS}ORBIT:{leaf}")
}

pub fn test_pv(leaf: &str) -> String {
    format!("{NS}TEST:{leaf}")
}

/// One system setting: name, unit, whether the legacy stack serves it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Setting {
    pub name: &'static str,
    pub unit: &'static str,
    pub legacy: bool,
}

const fn s(name: &'static str, unit: &'static str, legacy: bool) -> Setting {
    Setting { name, unit, legacy }
}

/// The 16 system settings, in the PV map's order. Units: `trn` turns, `wd`
/// words: `DMA_READOUT_SIZE` counts the 32-bit words each node reads (turns x
/// 8), `DMA_SIZE` the 512-bit words a board collects.
pub const SETTINGS: [Setting; 16] = [
    s("BPM_DIGITAL_STATUS", "ctl", false),
    s("BPM_SPILL_LENGTH", "trn", true),
    s("DMA_READOUT_SIZE", "wd", true),
    s("DMA_SIZE", "wd", true),
    s("BP1_CALIBRATION", "cal", false),
    s("BP2_CALIBRATION", "cal", false),
    s("BP3_CALIBRATION", "cal", false),
    s("BP4_CALIBRATION", "cal", false),
    s("BP5_CALIBRATION", "cal", false),
    s("BP6_CALIBRATION", "cal", true),
    s("ORBIT_EVENT", "evt", false),
    s("CLOSED_ORBIT_START_TURN", "trn", false),
    s("CLOSED_ORBIT_SIZE", "trn", false),
    s("DISPLAY_ORBIT_START_TURN", "trn", true),
    s("DISPLAY_ORBIT_SIZE", "trn", true),
    s("FLASH_ORBIT_START_TURN", "trn", true),
];

/// The roster as the hub's generic system model.
pub fn dring_system() -> System {
    System {
        id: SystemId::Dring,
        digitizers: NODES
            .iter()
            .zip(NODE_BPMS.iter())
            .map(|(node, bpms)| Digitizer {
                name: (*node).to_string(),
                pv_prefix: format!("{NS}{node}:"),
                bpms: bpms
                    .iter()
                    .map(|b| Bpm {
                        name: (*b).to_string(),
                        plane: plane_of(b),
                    })
                    .collect(),
            })
            .collect(),
    }
}
