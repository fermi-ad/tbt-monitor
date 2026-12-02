//! IOTA proton BPM system definition + EPICS PV-name builders.
//!
//! Source of truth: `iota-proton-bpm/config/redis-pvxs-ioc.yaml` — the served
//! PV namespace (967 PVs, verified live against the IOC on bidaq0). Names are
//! ACNET device names under the `N:P` prefix: BPM-scoped `N:P<BPM><LEAF>`,
//! crate-scoped `N:PB<NN><LEAF>` (NN ∈ 10..=20, 240), system-controller
//! `N:PB<LEAF>`, timing board `N:PT100<LEAF>`.
//!
//! Cadence mnemonic on per-BPM leaves: trailing `P`/`I` = turn-by-turn
//! (level-1 IRQ), trailing `O` = orbit-DMA cadence (level-2 IRQ).

use crate::model::{Bpm, Digitizer, Plane, System, SystemId};

const NS: &str = "N:P";

/// 11 production boards (10..=20), 2 BPMs each, in `SystemConfig.json
/// bpm_list` ring order — the exact order of the orbit-array slots. Last
/// board's 2nd BPM is the injection BPM `BINJX`. All IOTA BPMs carry both
/// planes (4-plate buttons); plane here tags the dominant readout.
const BOARD_BPMS: [(u16, [&str; 2]); 11] = [
    (10, ["IBA1CX", "IBA2RX"]),
    (11, ["IBA3RX", "IBB1RX"]),
    (12, ["IBB2RX", "IBC1RX"]),
    (13, ["IBC2RX", "IBD1RX"]),
    (14, ["IBD2RX", "IBE1RX"]),
    (15, ["IBE2RX", "IBE2LX"]),
    (16, ["IBE1LX", "IBD2LX"]),
    (17, ["IBD1LX", "IBC2LX"]),
    (18, ["IBC1LX", "IBB2LX"]),
    (19, ["IBB1LX", "IBA3LX"]),
    (20, ["IBA2LX", "BINJX"]),
];

/// The test cart: digitizer 240 carries `TEST1X`/`TEST2X`. In the served
/// namespace but NOT in `bpm_list` — its BPMs never appear in the orbit
/// arrays, so it stays out of `iota_system()` (whose BPM order must mirror
/// the array slots) and joins only the status grid + waveform browser.
pub const TEST_BOARD: u16 = 240;
pub const TEST_BPMS: [&str; 2] = ["TEST1X", "TEST2X"];

/// Every digitizer with a crate-scoped PV family, status-grid column order.
pub const STATUS_BOARDS: [u16; 12] = [10, 11, 12, 13, 14, 15, 16, 17, 18, 19, 20, 240];

pub fn iota_system() -> System {
    let digitizers = BOARD_BPMS
        .iter()
        .map(|(board, names)| Digitizer {
            name: format!("digit{board}"),
            pv_prefix: format!("{NS}B{board}"),
            bpms: names
                .iter()
                .map(|n| Bpm {
                    name: (*n).to_string(),
                    plane: Plane::Horizontal,
                })
                .collect(),
        })
        .collect();
    System {
        id: SystemId::Iota,
        digitizers,
    }
}

/// Production board numbers 10..=20 (ring order).
pub fn iota_boards() -> impl Iterator<Item = u16> {
    BOARD_BPMS.iter().map(|(b, _)| *b)
}

/// The 22 ring BPM names in orbit-array slot order (`bpm_list` order).
pub fn ring_names() -> Vec<&'static str> {
    BOARD_BPMS.iter().flat_map(|(_, names)| *names).collect()
}

/// The two BPMs living on `board` (production or test cart).
pub fn board_bpms(board: u16) -> Option<[&'static str; 2]> {
    if board == TEST_BOARD {
        return Some(TEST_BPMS);
    }
    BOARD_BPMS
        .iter()
        .find(|(b, _)| *b == board)
        .map(|(_, names)| *names)
}

/// The board a BPM lives on.
pub fn board_of(bpm: &str) -> Option<u16> {
    if TEST_BPMS.contains(&bpm) {
        return Some(TEST_BOARD);
    }
    BOARD_BPMS
        .iter()
        .find(|(_, names)| names.contains(&bpm))
        .map(|(b, _)| *b)
}

/// A writable crate-scoped register (per-digitizer DAQ knob) for the
/// controls pane: `(pv_leaf, label, description)`. PV = `IotaPv::board(nn, leaf)`;
/// every one has an `_S` write key + `_R` confirm key on the IOC.
pub const CRATE_SETTABLES: [(&str, &str, &str); 9] = [
    (
        "TBTM",
        "TBT mode",
        "TBT DMA mode: 0 off, 1 CIC I/Q, 3 FIR I/Q, 5 magnitude",
    ),
    ("TBTSZ", "TBT size", "TBT DMA buffer size (words)"),
    (
        "ORBM",
        "Orbit mode",
        "Orbit DMA mode: 0 off, 1 I/Q, 3 magnitude",
    ),
    ("ORBSZ", "Orbit size", "Orbit DMA buffer size (words)"),
    ("ORBRT", "Orbit rate", "Orbit decimation factor (1..255)"),
    ("RAWM", "Raw mode", "Raw DMA mode: 0 off, 1 on, 3 test"),
    ("RAWSZ", "Raw size", "Raw DMA buffer size (words)"),
    ("BPMCALM", "Cal mode", "BPM calibration mode"),
    ("BPMACQD", "Acq delay", "BPM acquisition delay"),
];

/// A writable system-controller fan-out setting: `(pv, label, description)`.
/// Each write fans out from the system controller to every digitizer (and,
/// for BPMMODE, the timing board). Order mirrors `SystemConfig.json
/// system_fanout` with the mode selector first.
pub const SYSTEM_SETTABLES: [(&str, &str, &str); 12] = [
    (
        "N:PBBPMMODE",
        "BPM mode",
        "Preset: 0 Injection, 1 Orbit, 2 Orbit Manual",
    ),
    ("N:PBDSPFREQ", "DDC freq", "DDC NCO frequency word (Hz)"),
    ("N:PBDSPCICR", "CIC drate", "DDC CIC decimation rate"),
    ("N:PBDSPCICG", "CIC gain", "DDC CIC gain (dB)"),
    ("N:PBDSPDDC", "DDC mode", "DMA DDC data mode"),
    ("N:PBDSPRAW", "RAW mode", "DMA raw data mode"),
    ("N:PBSYNCGM", "Gate mode", "Sync gate input mode"),
    ("N:PBSYNCGD", "Gate delay", "Sync gate delay (ns)"),
    ("N:PBSYNCGS", "Gate scale", "Sync gate delay scale"),
    ("N:PBORBITEN", "Orbit en", "Orbit aggregation enable"),
    (
        "N:PBORBITSIZE",
        "Orbit size",
        "Orbit aggregation size (turns)",
    ),
    (
        "N:PBORBITSTRT",
        "Orbit start",
        "Orbit aggregation start turn",
    ),
];

/// Timing-board controls: `(pv, label, description)`. Read key == write key
/// on the IOC (no `_R`/`_S` split).
pub const TIMING_SETTABLES: [(&str, &str, &str); 3] = [
    (
        "N:PT100ARM",
        "Arm",
        "Timing arm: 0 injection, 3 V-kicker, 4 H-kicker, 5 default",
    ),
    ("N:PT100DISARM", "Disarm", "Timing disarm"),
    ("N:PT100TRIG", "Trigger", "Software trigger"),
];

pub struct IotaPv;

impl IotaPv {
    // ── system-controller orbit aggregations (backend BPM_SYSTEM) ─────────
    // TBT-driven pipeline (level-1 IRQ, keys HORIZONTAL_ORBIT_R etc.).
    pub fn orbit_h() -> String {
        format!("{NS}BORBITH")
    }
    pub fn orbit_v() -> String {
        format!("{NS}BORBITV")
    }
    pub fn orbit_i() -> String {
        format!("{NS}BORBITI")
    }
    pub fn orbit_hdr() -> String {
        format!("{NS}BORBITHDR")
    }
    pub fn orbit_stat() -> String {
        format!("{NS}BORBITSTAT")
    }
    pub fn orbit_cnt() -> String {
        format!("{NS}BORBITCNT")
    }
    pub fn orbit_rx() -> String {
        format!("{NS}BORBITRX")
    }
    // Orbit-DMA-driven pipeline (level-2 IRQ, keys HORIZONTAL_ORBIT_DMA_R).
    pub fn orbit_dma_h() -> String {
        format!("{NS}BORBHO")
    }
    pub fn orbit_dma_v() -> String {
        format!("{NS}BORBVO")
    }
    pub fn orbit_dma_i() -> String {
        format!("{NS}BORBIO")
    }
    pub fn orbit_dma_hdr() -> String {
        format!("{NS}BORBHDR")
    }
    pub fn orbit_dma_stat() -> String {
        format!("{NS}BORBSTAT")
    }

    // ── system-controller health scalars ──────────────────────────────────
    pub fn sys_heartbeat() -> String {
        format!("{NS}BSYSHRTBT")
    }
    pub fn sys_status() -> String {
        format!("{NS}BSYSSTAT")
    }
    pub fn sys_connections() -> String {
        format!("{NS}BSYSCONN")
    }
    pub fn sys_fanout_ok() -> String {
        format!("{NS}BSYSFANOK")
    }
    pub fn bpm_mode() -> String {
        format!("{NS}BBPMMODE")
    }

    // ── per-BPM (leaf on N:P<BPM>) ────────────────────────────────────────
    /// Turn-by-turn horizontal position (mm), key `HORIZONTAL_R`.
    pub fn bpm_hp(bpm: &str) -> String {
        format!("{NS}{bpm}HP")
    }
    /// Turn-by-turn vertical position (mm), key `VERTICAL_R`.
    pub fn bpm_vp(bpm: &str) -> String {
        format!("{NS}{bpm}VP")
    }
    /// Turn-by-turn intensity, key `INTENSITY_R`.
    pub fn bpm_i(bpm: &str) -> String {
        format!("{NS}{bpm}I")
    }
    /// Orbit-cadence horizontal position (mm), key `ORBIT_HORIZONTAL_R`.
    pub fn bpm_ho(bpm: &str) -> String {
        format!("{NS}{bpm}HO")
    }
    /// Orbit-cadence vertical position (mm), key `ORBIT_VERTICAL_R`.
    pub fn bpm_vo(bpm: &str) -> String {
        format!("{NS}{bpm}VO")
    }
    /// Orbit-cadence intensity, key `ORBIT_INTENSITY_R`.
    pub fn bpm_io(bpm: &str) -> String {
        format!("{NS}{bpm}IO")
    }

    /// Per-plate data: `N:P{bpm}{ch}{kind}`. `ch` ∈ {A,B,C,D}; `kind` ∈
    /// {I → FIR I, Q → FIR Q, M → TBT magnitude, P → TBT phase,
    ///  O → orbit-cadence magnitude}.
    pub fn bpm_channel(bpm: &str, ch: char, kind: char) -> String {
        format!("{NS}{bpm}{ch}{kind}")
    }

    // ── per-crate (leaf on N:PB<NN>) ──────────────────────────────────────
    /// Generic crate-scoped PV: `N:PB{board}{leaf}` — use with the leaves in
    /// [`CRATE_SETTABLES`] or the readings below.
    pub fn board(board: u16, leaf: &str) -> String {
        format!("{NS}B{board}{leaf}")
    }
    pub fn board_heartbeat(board: u16) -> String {
        Self::board(board, "HRTBEAT")
    }
    pub fn board_errstat(board: u16) -> String {
        Self::board(board, "ERRSTAT")
    }
    pub fn board_sysstat(board: u16) -> String {
        Self::board(board, "SYSSTAT")
    }
    /// Raw 32-bit RF PLL / I/O clock status register (key `IO_STATUS_R`);
    /// decode with [`crate::iota_status::io_status_bits`].
    pub fn board_iostat(board: u16) -> String {
        Self::board(board, "IOST")
    }
    /// Level-1 IRQ buffer (key `TBT_DATA_R`), content per `TBT_DMA_MODE`.
    pub fn board_tbt_wave(board: u16) -> String {
        Self::board(board, "TBT")
    }
    /// Level-2 IRQ buffer (key `ORBIT_DATA_R`), content per `ORBIT_DMA_MODE`.
    pub fn board_orbit_wave(board: u16) -> String {
        Self::board(board, "ORB")
    }
    /// Level-0 IRQ buffer (key `RAW_DATA_R`).
    pub fn board_raw_wave(board: u16) -> String {
        Self::board(board, "RAW")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn iota_has_eleven_boards_and_22_bpms() {
        let sys = iota_system();
        assert_eq!(sys.digitizers.len(), 11);
        assert_eq!(sys.bpm_count(), 22);
    }

    #[test]
    fn first_and_last_bpms_are_ring_ordered() {
        let sys = iota_system();
        let names: Vec<&str> = sys.all_bpms().map(|b| b.name.as_str()).collect();
        assert_eq!(names[0], "IBA1CX");
        assert_eq!(names[21], "BINJX");
    }

    #[test]
    fn status_roster_includes_test_cart() {
        assert_eq!(STATUS_BOARDS.len(), 12);
        assert_eq!(STATUS_BOARDS[11], TEST_BOARD);
        assert_eq!(board_bpms(240), Some(["TEST1X", "TEST2X"]));
        assert_eq!(board_bpms(13), Some(["IBC2RX", "IBD1RX"]));
        assert_eq!(board_bpms(9), None);
        assert_eq!(board_of("IBD1RX"), Some(13));
        assert_eq!(board_of("TEST2X"), Some(240));
        assert_eq!(board_of("NOPE"), None);
    }

    // PV names below are pinned against iota-proton-bpm/config/redis-pvxs-ioc.yaml.

    #[test]
    fn orbit_pv_names() {
        assert_eq!(IotaPv::orbit_h(), "N:PBORBITH");
        assert_eq!(IotaPv::orbit_v(), "N:PBORBITV");
        assert_eq!(IotaPv::orbit_i(), "N:PBORBITI");
        assert_eq!(IotaPv::orbit_hdr(), "N:PBORBITHDR");
        assert_eq!(IotaPv::orbit_stat(), "N:PBORBITSTAT");
        assert_eq!(IotaPv::orbit_cnt(), "N:PBORBITCNT");
        assert_eq!(IotaPv::orbit_rx(), "N:PBORBITRX");
    }

    #[test]
    fn orbit_dma_pv_names() {
        assert_eq!(IotaPv::orbit_dma_h(), "N:PBORBHO");
        assert_eq!(IotaPv::orbit_dma_v(), "N:PBORBVO");
        assert_eq!(IotaPv::orbit_dma_i(), "N:PBORBIO");
        assert_eq!(IotaPv::orbit_dma_hdr(), "N:PBORBHDR");
        assert_eq!(IotaPv::orbit_dma_stat(), "N:PBORBSTAT");
    }

    #[test]
    fn system_scalar_pv_names() {
        assert_eq!(IotaPv::sys_heartbeat(), "N:PBSYSHRTBT");
        assert_eq!(IotaPv::sys_status(), "N:PBSYSSTAT");
        assert_eq!(IotaPv::sys_connections(), "N:PBSYSCONN");
        assert_eq!(IotaPv::sys_fanout_ok(), "N:PBSYSFANOK");
        assert_eq!(IotaPv::bpm_mode(), "N:PBBPMMODE");
    }

    #[test]
    fn per_bpm_tbt_and_orbit_pv_names() {
        assert_eq!(IotaPv::bpm_hp("IBA1CX"), "N:PIBA1CXHP");
        assert_eq!(IotaPv::bpm_vp("IBA1CX"), "N:PIBA1CXVP");
        assert_eq!(IotaPv::bpm_i("BINJX"), "N:PBINJXI");
        assert_eq!(IotaPv::bpm_ho("IBA1CX"), "N:PIBA1CXHO");
        assert_eq!(IotaPv::bpm_vo("TEST1X"), "N:PTEST1XVO");
        assert_eq!(IotaPv::bpm_io("BINJX"), "N:PBINJXIO");
    }

    #[test]
    fn per_channel_pv_names() {
        assert_eq!(IotaPv::bpm_channel("IBA1CX", 'A', 'Q'), "N:PIBA1CXAQ");
        assert_eq!(IotaPv::bpm_channel("IBA1CX", 'D', 'P'), "N:PIBA1CXDP");
        assert_eq!(IotaPv::bpm_channel("BINJX", 'B', 'O'), "N:PBINJXBO");
    }

    #[test]
    fn board_pv_names() {
        assert_eq!(IotaPv::board_heartbeat(10), "N:PB10HRTBEAT");
        assert_eq!(IotaPv::board_errstat(20), "N:PB20ERRSTAT");
        assert_eq!(IotaPv::board_sysstat(240), "N:PB240SYSSTAT");
        assert_eq!(IotaPv::board_iostat(10), "N:PB10IOST");
        assert_eq!(IotaPv::board_tbt_wave(10), "N:PB10TBT");
        assert_eq!(IotaPv::board_orbit_wave(240), "N:PB240ORB");
        assert_eq!(IotaPv::board_raw_wave(15), "N:PB15RAW");
        assert_eq!(IotaPv::board(12, "TBTM"), "N:PB12TBTM");
        assert_eq!(iota_boards().count(), 11);
    }

    #[test]
    fn settable_tables_name_served_pvs() {
        // Crate leaves compose under N:PB<NN>.
        for (leaf, _, _) in CRATE_SETTABLES {
            assert!(IotaPv::board(10, leaf).starts_with("N:PB10"));
        }
        assert_eq!(CRATE_SETTABLES[0].0, "TBTM");
        assert_eq!(SYSTEM_SETTABLES[0].0, "N:PBBPMMODE");
        assert_eq!(SYSTEM_SETTABLES[1].0, "N:PBDSPFREQ");
        assert_eq!(TIMING_SETTABLES[0].0, "N:PT100ARM");
    }
}
