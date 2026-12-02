//! Booster turn-by-turn packet decoding. Pure — no EPICS types.

/// Decoded turn-by-turn packet from Booster.
#[derive(Debug, Clone, PartialEq)]
pub struct TbtPacket {
    pub date_bcd: u32,
    pub time_bcd: u32,
    pub gpstime_secs: u32,
    pub gpstime_nsecs: u32,
    pub n_turns: u32,
    pub cycle_type: u32,
    pub positions: Vec<Option<f64>>,
}

/// Errors from TBT packet decoding.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TbtError {
    TooShort(usize),
    TruncatedTurns { expect: usize, got: usize },
}

/// Sentinel value for "no beam".
pub const NO_BEAM: f32 = 999.99;

/// Sentinel value for "no beam data".
pub const NO_BEAM_DATA: f32 = -999.99;

/// Undo the wire bit-swap on ONE 32-bit word and map sentinels to `None`.
///
/// This encoding — an IEEE-754 float32 whose two 16-bit halves are swapped
/// before going out on the wire (`rotate_left(16)` is its own inverse) —
/// isn't unique to the TBT packet's per-turn samples: `FLASH_ORBIT_POS`
/// (a plain scalar PV) uses the SAME encoding, reported over PVA as a raw
/// `uint32_t` rather than a `float`. Confirmed against the real IOC
/// (2026-08-06): `BOOSTER:BPM:HP21L:FLASH_ORBIT_POS` reads the raw word
/// `4284269689`, which `decode_word` resolves to the `NO_BEAM_DATA`
/// sentinel — i.e. `None`, not the nonsense ~4.28-billion "position" a
/// naive numeric cast would produce.
pub fn decode_word(word: u32) -> Option<f64> {
    let bits = word.rotate_left(16);
    let pos = f32::from_bits(bits);
    if pos == NO_BEAM || pos == NO_BEAM_DATA {
        None
    } else {
        Some(pos as f64)
    }
}

/// Decode `<BPM>:FLASH_ORBIT_POS`: a `uint32_t` holding PLAIN float32 bits
/// (not word-swapped; see `docs/booster-pv-formats.md`). Non-finite values
/// and anything with `|x| >= 999` (the no-beam sentinels) become `None`.
pub fn decode_flash_pos(bits: u32) -> Option<f64> {
    let x = f32::from_bits(bits);
    if !x.is_finite() || x.abs() >= 999.0 {
        None
    } else {
        Some(x as f64)
    }
}

/// Decode a turn-by-turn packet from raw bytes.
///
/// Wire format:
/// - Bytes 0-23: six LE u32 header fields (date_bcd, time_bcd, gpstime_secs,
///   gpstime_nsecs, n_turns, cycle_type)
/// - Each turn: one LE u32 with bit-swapped f32 (rotate_left(16) applied on wire)
/// - Tail: 0-3 bytes zero-padding to align to 4-byte boundary
///
/// Positions are mapped through `f32::from_bits()` after rotate-undoing, and
/// sentinel values (NO_BEAM, NO_BEAM_DATA) become `None`; all others become
/// `Some(f64)`.
pub fn decode(bytes: &[u8]) -> Result<TbtPacket, TbtError> {
    if bytes.len() < 24 {
        return Err(TbtError::TooShort(bytes.len()));
    }

    // Parse six LE u32 header fields.
    let date_bcd = u32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]);
    let time_bcd = u32::from_le_bytes([bytes[4], bytes[5], bytes[6], bytes[7]]);
    let gpstime_secs = u32::from_le_bytes([bytes[8], bytes[9], bytes[10], bytes[11]]);
    let gpstime_nsecs = u32::from_le_bytes([bytes[12], bytes[13], bytes[14], bytes[15]]);
    let n_turns = u32::from_le_bytes([bytes[16], bytes[17], bytes[18], bytes[19]]);
    let cycle_type = u32::from_le_bytes([bytes[20], bytes[21], bytes[22], bytes[23]]);

    let n_turns = n_turns as usize;

    // Calculate available turns from remaining bytes.
    let got = (bytes.len() - 24) / 4;
    if got < n_turns {
        return Err(TbtError::TruncatedTurns {
            expect: n_turns,
            got,
        });
    }

    // Decode positions.
    let mut positions = Vec::new();
    for i in 0..n_turns {
        let offset = 24 + i * 4;
        let word = u32::from_le_bytes([
            bytes[offset],
            bytes[offset + 1],
            bytes[offset + 2],
            bytes[offset + 3],
        ]);
        positions.push(decode_word(word));
    }

    Ok(TbtPacket {
        date_bcd,
        time_bcd,
        gpstime_secs,
        gpstime_nsecs,
        n_turns: n_turns as u32,
        cycle_type,
        positions,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn flash_pos_fixture_decodes_to_mm() {
        let raw = include_str!("../tests/fixtures/booster/HP21L_FLASH_ORBIT_POS.json");
        // No serde_json in this crate: the fixture's value is the last field.
        let tail = raw.split("\"value\":").nth(1).expect("value field");
        let digits: String = tail
            .trim()
            .chars()
            .take_while(char::is_ascii_digit)
            .collect();
        let bits: u32 = digits.parse().unwrap();
        let x = decode_flash_pos(bits).expect("fixture is a real position");
        assert!(x.is_finite() && x.abs() < 50.0, "{x}");
        assert!((x - 0.7301).abs() < 1e-3, "{x}");
    }

    #[test]
    fn flash_pos_sentinels_and_nonfinite_are_none() {
        assert_eq!(decode_flash_pos(999.99f32.to_bits()), None);
        assert_eq!(decode_flash_pos((-999.99f32).to_bits()), None);
        assert_eq!(decode_flash_pos(f32::NAN.to_bits()), None);
        assert_eq!(decode_flash_pos(f32::INFINITY.to_bits()), None);
        assert_eq!(decode_flash_pos(1.5f32.to_bits()), Some(1.5));
    }

    #[test]
    fn decode_word_recovers_a_real_position() {
        // 1.5f32 = 0x3FC00000; rotate_left(16) is its own inverse, so
        // applying it once builds the wire word from the true bits, exactly
        // undoing what `decode_word` does to recover them.
        let wire = 0x3FC00000u32.rotate_left(16);
        assert_eq!(decode_word(wire), Some(1.5));
    }

    /// Raw word captured 2026-08-06 from the live IOC:
    /// `BOOSTER:BPM:HP21L:FLASH_ORBIT_POS` reported `uint32_t = 4284269689`
    /// (no beam in the machine at capture time). This is the same
    /// rotate-swapped-float32 encoding as the TBT stream's per-turn words,
    /// not a plain uint32 magnitude — a naive numeric cast would read this
    /// as ~4.28 billion "mm" instead of the correct no-beam sentinel.
    #[test]
    fn decode_word_resolves_the_flash_orbit_pos_sentinel_from_the_real_ioc() {
        assert_eq!(decode_word(4284269689), None);
    }

    fn packet_bytes(positions: &[f32], cycle: u32) -> Vec<u8> {
        let mut b = Vec::new();
        for h in [
            0x26080500u32,
            0x12345600,
            1785951296,
            0,
            positions.len() as u32,
            cycle,
        ] {
            b.extend_from_slice(&h.to_le_bytes());
        }
        for p in positions {
            b.extend_from_slice(&p.to_bits().rotate_left(16).to_le_bytes());
        }
        b.extend_from_slice(&[0, 0, 0]);
        while b.len() % 4 != 0 {
            b.push(0);
        }
        b
    }

    #[test]
    fn decodes_header_and_positions() {
        let p = decode(&packet_bytes(&[1.5, -2.25], 0x17)).unwrap();
        assert_eq!(
            (p.n_turns, p.cycle_type, p.gpstime_secs),
            (2, 0x17, 1785951296)
        );
        assert_eq!(p.positions, vec![Some(1.5), Some(-2.25)]);
    }

    #[test]
    fn sentinels_become_gaps() {
        let p = decode(&packet_bytes(&[NO_BEAM, 3.0, NO_BEAM_DATA], 0x10)).unwrap();
        assert_eq!(p.positions, vec![None, Some(3.0), None]);
    }

    #[test]
    fn short_header_errors() {
        assert_eq!(decode(&[0u8; 10]), Err(TbtError::TooShort(10)));
    }

    #[test]
    fn truncated_turns_error() {
        let mut b = packet_bytes(&[1.0, 2.0], 0x10);
        b.truncate(28); // header + 1 turn only, n_turns says 2
        assert!(matches!(
            decode(&b),
            Err(TbtError::TruncatedTurns { expect: 2, got: 1 })
        ));
    }
}
