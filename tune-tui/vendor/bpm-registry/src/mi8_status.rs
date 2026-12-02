//! MI-8 status decoding: adapter CONTROLLER:STATUS bits and the FPGA
//! STATUS_REG bit map (workbook: DDR calib, JESD sync, LCLK alive, DMA
//! flags, error bits 16-20). Pure — no EPICS types.

use crate::status::Health;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BitField {
    pub label: &'static str,
    pub health: Health,
    pub detail: String,
}

fn flag(label: &'static str, set: bool, when_set: Health) -> BitField {
    BitField {
        label,
        health: if set { when_set } else { Health::Ok },
        detail: String::new(),
    }
}

/// Adapter bits: 0x1 REDIS_ERR, 0x2 NO_DATA, 0x4 PARSE_ERR, 0x8 BPM_ERR.
pub fn controller_bits(v: i32) -> Vec<BitField> {
    vec![
        flag("REDIS", v & 0x1 != 0, Health::Error),
        flag("DATA", v & 0x2 != 0, Health::Warn),
        flag("PARSE", v & 0x4 != 0, Health::Error),
        flag("BPM", v & 0x8 != 0, Health::Error),
    ]
}

/// FPGA STATUS_REG (workbook map). "Good" polarity fields report Error
/// when NOT in their nominal state; error bits report Error when set.
pub fn status_reg_fields(v: u32) -> Vec<BitField> {
    let jesd = (v >> 4) & 0xF;
    let mut out = vec![
        BitField {
            label: "CALIB",
            health: if v & 0x1 != 0 {
                Health::Ok
            } else {
                Health::Error
            },
            detail: String::new(),
        },
        BitField {
            label: "JESD",
            health: if jesd == 0xF {
                Health::Ok
            } else {
                Health::Error
            },
            detail: format!("{jesd:#x}"),
        },
        // Polarity unconfirmed with the driver team — the `n` prefix
        // suggests active-low (bit set = healthy) and the workbook row for
        // this bit is blank, so this is downgraded to Warn rather than Error
        // until confirmed (see mi8-bpm spec open items).
        flag("nTHERM", v & (1 << 2) != 0, Health::Warn),
        // STATUS_REG bit 1: c2_data_compare_error, the primary copy (workbook).
        flag("CMP ERR0", v & (1 << 1) != 0, Health::Error),
        BitField {
            label: "LCLK M",
            health: if v & (1 << 11) != 0 {
                Health::Ok
            } else {
                Health::Error
            },
            detail: String::new(),
        },
        BitField {
            label: "LCLK S",
            health: if v & (1 << 12) != 0 {
                Health::Ok
            } else {
                Health::Error
            },
            detail: String::new(),
        },
        BitField {
            label: "DMA RDY",
            health: if v & (1 << 10) != 0 {
                Health::Ok
            } else {
                Health::Warn
            },
            detail: String::new(),
        },
        flag("DDR BUSY", v & (1 << 9) != 0, Health::Warn),
    ];
    out.push(flag("TRIG M", v & (1 << 16) != 0, Health::Error));
    out.push(flag("TRIG S", v & (1 << 17) != 0, Health::Error));
    out.push(flag("DDR ERR", v & (1 << 18) != 0, Health::Error));
    out.push(flag("CMP ERR", v & (1 << 19) != 0, Health::Error));
    out.push(flag("DMA DEAD", v & (1 << 20) != 0, Health::Error));
    out
}

/// (short column label, full description) for every status column of the
/// TUI's digitizer table, in render order: adapter heartbeat, the 4
/// `CONTROLLER:STATUS` bits (`controller_bits` order), then the 13 FPGA
/// `STATUS_REG` fields (`status_reg_fields` order). The short labels head
/// the table columns; the descriptions fill the legend beside it.
pub const STATUS_BIT_DOC: [(&str, &str); 18] = [
    ("HB", "Adapter heartbeat (5 s; stale >12 s warn, >30 s red)"),
    ("RDS", "CONTROLLER 0x1 REDIS_ERR - adapter lost Redis"),
    ("DAT", "CONTROLLER 0x2 NO_DATA - no acquisitions arriving"),
    (
        "PRS",
        "CONTROLLER 0x4 PARSE_ERR - BUNCH packet parse failed",
    ),
    ("BPM", "CONTROLLER 0x8 BPM_ERR - per-BPM processing error"),
    ("CAL", "STATUS_REG b0 - DDR calibration done"),
    ("JESD", "STATUS_REG b4-7 - JESD lane sync (ok = 0xF)"),
    (
        "THRM",
        "STATUS_REG b2 nTHERM - thermal (polarity unconfirmed)",
    ),
    ("CMP0", "STATUS_REG b1 - c2 data compare error (primary)"),
    ("LCKM", "STATUS_REG b11 - local clock master alive"),
    ("LCKS", "STATUS_REG b12 - local clock slave alive"),
    ("DMA", "STATUS_REG b10 - DMA ready"),
    ("DDRB", "STATUS_REG b9 - DDR busy"),
    ("TRGM", "STATUS_REG b16 - trigger master fault"),
    ("TRGS", "STATUS_REG b17 - trigger slave fault"),
    ("DDRE", "STATUS_REG b18 - DDR error"),
    ("CMPE", "STATUS_REG b19 - data compare error"),
    ("DMAD", "STATUS_REG b20 - DMA dead"),
];

/// MODE_REG (0x54) field map, from the data-format workbook's Register Bit
/// Fields sheet: `(msb, lsb, short column label, name, description)`. Bits
/// 7:5 and 31:11 are reserved. The short labels head the status table's
/// numeric MODE columns (values, not health dots).
pub const MODE_REG_FIELDS: [(u8, u8, &str, &str, &str); 5] = [
    (0, 0, "TRG", "trigger_enable", "enable the trigger input"),
    (1, 1, "CEN", "cal_enable", "enable the built-in cal pulse"),
    (
        3,
        2,
        "TMD",
        "trigger_mode",
        "0 internal \u{b7} 1 self \u{b7} 2 external",
    ),
    (4, 4, "LKM", "lclk_master", "accept LCLK-lite (master mode)"),
    (
        10,
        8,
        "ACQ",
        "acq_mode",
        "stream: 1 raw \u{b7} 2 HPF \u{b7} 3 FIR \u{b7} 4-7 interp",
    ),
];

/// Extract a `MODE_REG_FIELDS` field value from a register word.
pub fn mode_field_value(reg: u32, msb: u8, lsb: u8) -> u32 {
    (reg >> lsb) & ((1u32 << (msb - lsb + 1)) - 1)
}

/// Drop-down menu labels per `MODE_REG_FIELDS` entry, indexed by field
/// value (every slice covers the field's full bit width). ACQ names follow
/// the workbook's ACQ Mode Encoding sheet; 0 is the default bunch stream.
pub const MODE_FIELD_OPTIONS: [&[&str]; 5] = [
    &["0 disabled", "1 enabled"],
    &["0 off", "1 cal pulse on"],
    &["0 internal", "1 self", "2 external", "3 (reserved)"],
    &["0 off", "1 LCLK master"],
    &[
        "0 bunch (default)",
        "1 ADC raw",
        "2 ADC HPF",
        "3 ADC FIR",
        "4 interp ch0/1",
        "5 interp ch2/3",
        "6 interp ch4/5",
        "7 interp ch6/7",
    ],
];

#[cfg(test)]
mod tests {
    use super::*;
    use crate::status::Health;

    fn health_of(fields: &[BitField], label: &str) -> Health {
        fields.iter().find(|f| f.label == label).unwrap().health
    }

    #[test]
    fn controller_all_clear_is_ok() {
        let f = controller_bits(0);
        assert_eq!(f.len(), 4);
        assert!(f.iter().all(|b| b.health == Health::Ok));
    }

    #[test]
    fn controller_bits_classify() {
        let f = controller_bits(0x1 | 0x2 | 0x8);
        assert_eq!(health_of(&f, "REDIS"), Health::Error);
        assert_eq!(health_of(&f, "DATA"), Health::Warn); // NO_DATA
        assert_eq!(health_of(&f, "PARSE"), Health::Ok);
        assert_eq!(health_of(&f, "BPM"), Health::Error);
    }

    #[test]
    fn status_reg_nominal() {
        // calib done, jesd 0xF, lclk M+S alive, dma ready; no errors.
        let v = 0x1 | (0xF << 4) | (1 << 10) | (1 << 11) | (1 << 12);
        let f = status_reg_fields(v);
        assert_eq!(health_of(&f, "CALIB"), Health::Ok);
        assert_eq!(health_of(&f, "JESD"), Health::Ok);
        assert_eq!(health_of(&f, "LCLK M"), Health::Ok);
        assert_eq!(health_of(&f, "LCLK S"), Health::Ok);
        assert_eq!(health_of(&f, "DMA RDY"), Health::Ok);
        assert_eq!(health_of(&f, "DDR BUSY"), Health::Ok);
        assert!(f.iter().all(|b| b.health != Health::Error));
    }

    #[test]
    fn status_reg_faults() {
        // no calib, jesd 0x3, dma dead (bit 20), trig master (16), nTherm (2).
        let v = (0x3 << 4) | (1 << 20) | (1 << 16) | (1 << 2);
        let f = status_reg_fields(v);
        assert_eq!(health_of(&f, "CALIB"), Health::Error);
        assert_eq!(health_of(&f, "JESD"), Health::Error);
        let jesd = f.iter().find(|x| x.label == "JESD").unwrap();
        assert_eq!(jesd.detail, "0x3");
        // Polarity unconfirmed with the driver team — downgraded to Warn
        // until confirmed (see mi8-bpm spec open items).
        assert_eq!(health_of(&f, "nTHERM"), Health::Warn);
        assert_eq!(health_of(&f, "TRIG M"), Health::Error);
        assert_eq!(health_of(&f, "DMA DEAD"), Health::Error);
        assert_eq!(health_of(&f, "DDR BUSY"), Health::Ok);
    }

    #[test]
    fn status_reg_cmp_err0_bit1() {
        // Nominal register (bit 1 clear) must still pass: CMP ERR0 reads Ok.
        let nominal = 0x1 | (0xF << 4) | (1 << 10) | (1 << 11) | (1 << 12);
        let f = status_reg_fields(nominal);
        assert_eq!(health_of(&f, "CMP ERR0"), Health::Ok);

        // Bit 1 set (c2_data_compare_error primary copy) reads Error.
        let f = status_reg_fields(1 << 1);
        assert_eq!(health_of(&f, "CMP ERR0"), Health::Error);
    }

    #[test]
    fn mode_field_options_cover_every_field_width() {
        for ((msb, lsb, ..), opts) in MODE_REG_FIELDS.iter().zip(MODE_FIELD_OPTIONS) {
            assert_eq!(opts.len(), 1 << (msb - lsb + 1));
            // Each label leads with its numeric value.
            for (v, o) in opts.iter().enumerate() {
                assert!(o.starts_with(&v.to_string()), "{o}");
            }
        }
    }

    #[test]
    fn status_bit_doc_covers_every_column_in_decoder_order() {
        // 1 heartbeat + 4 controller bits + 13 STATUS_REG fields.
        assert_eq!(
            STATUS_BIT_DOC.len(),
            1 + controller_bits(0).len() + status_reg_fields(0).len()
        );
        // The controller and FPGA slices track the decoders' field order.
        assert_eq!(STATUS_BIT_DOC[1].0, "RDS"); // REDIS
        assert_eq!(STATUS_BIT_DOC[4].0, "BPM");
        assert_eq!(STATUS_BIT_DOC[5].0, "CAL"); // CALIB, first STATUS_REG field
        assert_eq!(STATUS_BIT_DOC[17].0, "DMAD"); // DMA DEAD, last
                                                  // Labels stay short enough for the table header.
        assert!(STATUS_BIT_DOC.iter().all(|(l, _)| l.len() <= 4));
    }

    #[test]
    fn mode_field_extraction() {
        // trigger_enable set, trigger_mode = external (2), acq_mode = 5.
        let reg = 0b101_0000_1001u32; // b10:8 = 101, b4 = 0, b3:2 = 10, b0 = 1
        assert_eq!(mode_field_value(reg, 0, 0), 1);
        assert_eq!(mode_field_value(reg, 1, 1), 0);
        assert_eq!(mode_field_value(reg, 3, 2), 2);
        assert_eq!(mode_field_value(reg, 4, 4), 0);
        assert_eq!(mode_field_value(reg, 10, 8), 5);
        // Field widths line up with the documented map; short labels fit
        // the table's compact numeric columns.
        for (msb, lsb, short, ..) in MODE_REG_FIELDS {
            assert!(msb >= lsb && msb <= 10);
            assert!(short.len() <= 3);
        }
    }
}
