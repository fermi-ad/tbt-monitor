//! Delivery Ring 2-D orbit slots, in beam order from injection.
//! George Deinlein's December 2 lists supply both planes. The horizontal
//! list omits HP201; FunctionsAtBPMs_newOptics_BPH301.dat places it at
//! S = 97.16 cm, between HP301 (15.24 cm) and HP203 (983.62 cm).

use super::index_of;
use std::sync::OnceLock;

const NAMES: [[&str; 60]; 2] = [
    [
        "HP301", "HP201", "HP203", "HP205", "HP207", "HP209", "HP211", "HP213", "HP215", "HP217",
        "HP219", "HP119", "HP117", "HP115", "HP113", "HP111", "HP109", "HP107", "HP105", "HP103",
        "HP101", "HP601", "HP603", "HP605", "HP607", "HP609", "HP611", "HP613", "HP615", "HP617",
        "HP619", "HP519", "HP517", "HP515", "HP513", "HP511", "HP509", "HP507", "HP505", "HP503",
        "HP501", "HP401", "HP403", "HP405", "HP407", "HP409", "HP411", "HP413", "HP415", "HP417",
        "HP419", "HP319", "HP317", "HP315", "HP313", "HP311", "HP309", "HP307", "HP305", "HP303",
    ],
    [
        "VP302", "VP202", "VP204", "VP206", "VP208", "VP210", "VP212", "VP214", "VP216", "VP218",
        "VP219", "VP119", "VP118", "VP116", "VP114", "VP112", "VP110", "VP108", "VP106", "VP104",
        "VP102", "VP602", "VP604", "VP606", "VP608", "VP610", "VP612", "VP614", "VP616", "VP618",
        "VP619", "VP519", "VP518", "VP516", "VP514", "VP512", "VP510", "VP508", "VP506", "VP504",
        "VP502", "VP402", "VP404", "VP406", "VP408", "VP410", "VP412", "VP414", "VP416", "VP418",
        "VP419", "VP319", "VP318", "VP316", "VP314", "VP312", "VP310", "VP308", "VP306", "VP304",
    ],
];

pub fn names(vertical: bool) -> &'static [&'static str; 60] {
    &NAMES[usize::from(vertical)]
}

/// Horizontal plot slot used for HP201's beam evidence and gap indication.
pub fn hp201_slot() -> usize {
    names(false)
        .iter()
        .position(|&bpm| bpm == "HP201")
        .expect("HP201 has a physical orbit slot")
}

/// Acquisition indices for the plot's named slots. Node/channel addressing
/// and the stored reference files continue to use acquisition indices.
pub fn ring_indices(vertical: bool) -> &'static [usize; 60] {
    static INDICES: OnceLock<[[usize; 60]; 2]> = OnceLock::new();
    &INDICES.get_or_init(|| {
        NAMES.map(|plane| plane.map(|name| index_of(name).expect("orbit BPM in the ring roster")))
    })[usize::from(vertical)]
}
