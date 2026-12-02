//! The nine Booster BPM flash/RPT timers (delay device + its event-list
//! companion) and the 4-byte event-list encoding.

pub struct TimerDev {
    pub label: &'static str,
    pub delay: &'static str,
    pub events: &'static str,
    pub units: &'static str,
}

const fn t(
    label: &'static str,
    delay: &'static str,
    events: &'static str,
    units: &'static str,
) -> TimerDev {
    TimerDev {
        label,
        delay,
        events,
        units,
    }
}

/// B:BPMBCO is in seconds, B:BPMFT1..8 in microseconds.
pub const TIMERS: [TimerDev; 9] = [
    t("RPT", "B:BPMBCO", "B:BPMBC1", "s"),
    t("FLASH 1", "B:BPMFT1", "B:BPFT11", "µs"),
    t("FLASH 2", "B:BPMFT2", "B:BPFT21", "µs"),
    t("FLASH 3", "B:BPMFT3", "B:BPFT31", "µs"),
    t("FLASH 4", "B:BPMFT4", "B:BPFT41", "µs"),
    t("FLASH 5", "B:BPMFT5", "B:BPFT51", "µs"),
    t("FLASH 6", "B:BPMFT6", "B:BPFT61", "µs"),
    t("FLASH 7", "B:BPMFT7", "B:BPFT71", "µs"),
    t("FLASH 8", "B:BPMFT8", "B:BPFT81", "µs"),
];

/// Up to three TCLK event bytes. Wire form (`.SETTING.RAW`, 4 bytes, as the
/// live devices read on 2026-11-13, e.g. `B:BPFT11` = `01 1D FF FF`): byte 0
/// = count, then the events, the rest 0xFF.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EventList(pub Vec<u8>);

impl EventList {
    /// Bytes on the wire.
    pub const LEN: usize = 4;
    /// Events a list holds at most.
    pub const MAX_EVENTS: usize = Self::LEN - 1;

    /// Checked constructor: at most 3 events, none 0xFF (the filler byte), no duplicates.
    pub fn new(events: Vec<u8>) -> Result<Self, String> {
        if events.len() > Self::MAX_EVENTS {
            return Err(format!(
                "at most {} events, got {}",
                Self::MAX_EVENTS,
                events.len()
            ));
        }
        for (i, e) in events.iter().enumerate() {
            if *e == 0xFF {
                return Err("FF is the filler byte, not an event".into());
            }
            if events[..i].contains(e) {
                return Err(format!("duplicate event {e:02X}"));
            }
        }
        Ok(Self(events))
    }

    /// Decode the 4-byte companion. Bytes after the counted range are tolerated.
    pub fn decode(b: &[u8]) -> Result<Self, String> {
        if b.is_empty() {
            return Err("empty event list".into());
        }
        if b.len() < Self::LEN {
            return Err(format!(
                "event list is {} bytes, need {}",
                b.len(),
                Self::LEN
            ));
        }
        let n = b[0] as usize;
        if n > Self::MAX_EVENTS {
            return Err(format!(
                "event list count {n} is more than {}",
                Self::MAX_EVENTS
            ));
        }
        if b[1..1 + n].contains(&0xFF) {
            return Err("event list has a filler byte (FF) inside its count".into());
        }
        Ok(Self(b[1..1 + n].to_vec()))
    }

    pub fn encode(&self) -> [u8; Self::LEN] {
        let mut o = [0xFFu8; Self::LEN];
        let n = self.0.len().min(Self::MAX_EVENTS);
        o[0] = n as u8;
        o[1..1 + n].copy_from_slice(&self.0[..n]);
        o
    }

    /// Hex event bytes separated by spaces or commas; at most 3, no FF, no duplicates.
    pub fn parse(text: &str) -> Result<Self, String> {
        let v: Result<Vec<u8>, String> = text
            .split(|c: char| c.is_whitespace() || c == ',')
            .filter(|s| !s.is_empty())
            .map(|s| {
                let h = s
                    .strip_prefix("0x")
                    .or_else(|| s.strip_prefix("0X"))
                    .unwrap_or(s);
                u8::from_str_radix(h, 16).map_err(|_| format!("not a hex event: {s}"))
            })
            .collect();
        Self::new(v?)
    }

    pub fn show(&self) -> String {
        self.0
            .iter()
            .map(|e| format!("{e:02X}"))
            .collect::<Vec<_>>()
            .join(" ")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn event_list_round_trip() {
        let l = EventList(vec![0x1D, 0x17]);
        assert_eq!(l.encode(), [2, 0x1D, 0x17, 0xFF]);
        assert_eq!(EventList::decode(&l.encode()).unwrap(), l);
        assert_eq!(EventList::parse("1D 17").unwrap(), l);
        assert_eq!(l.show(), "1D 17");
        assert_eq!(EventList(vec![]).encode(), [0, 0xFF, 0xFF, 0xFF]);
        assert_eq!(EventList(vec![1, 2, 3]).encode(), [3, 1, 2, 3]);
        assert_eq!(EventList::LEN, 4);
        assert_eq!(EventList::MAX_EVENTS, 3);
    }

    /// The live lists, read through ACNET on 2026-11-13.
    #[test]
    fn event_list_decodes_the_live_values() {
        let live: [(&str, [u8; 4], u8); 3] = [
            ("B:BPFT11", [0x01, 0x1D, 0xFF, 0xFF], 0x1D),
            ("B:BPFT81", [0x01, 0x17, 0xFF, 0xFF], 0x17),
            ("B:BPMBC1", [0x01, 0x15, 0xFF, 0xFF], 0x15),
        ];
        for (dev, raw, ev) in live {
            let l = EventList::decode(&raw).unwrap_or_else(|e| panic!("{dev}: {e}"));
            assert_eq!(l, EventList(vec![ev]), "{dev}");
            assert_eq!(l.encode(), raw, "{dev} encodes back to what it read");
        }
    }

    #[test]
    fn event_list_rejects_malformed_decode() {
        assert!(
            EventList::decode(&[2, 0xFF, 0xFF, 0xFF]).is_err(),
            "count 2 over filler"
        );
        assert!(
            EventList::decode(&[2, 0x1D, 0xFF, 0xFF]).is_err(),
            "second event is filler"
        );
        assert!(EventList::decode(&[2, 0x1D, 0x17]).is_err(), "truncated");
        assert!(EventList::decode(&[]).is_err());
        assert!(
            EventList::decode(&[1, 0x1D, 0x55, 0x55, 0x55, 0x55]).is_ok(),
            "trailing bytes tolerated"
        );
        assert_eq!(
            EventList::decode(&[1, 0x1D, 0x55, 0x55]).unwrap(),
            EventList(vec![0x1D]),
            "bytes after the counted range are not read"
        );
        assert!(EventList::decode(&[1, 0x1D])
            .unwrap_err()
            .contains("need 4"));
    }

    #[test]
    fn event_list_parse_rejects_ff_and_duplicates() {
        assert!(EventList::parse("1D FF").unwrap_err().contains("FF"));
        assert!(EventList::parse("1D 1d").unwrap_err().contains("duplicate"));
        assert!(EventList::parse("0x1D 0X17").is_ok());
        assert!(EventList::parse("0x0x1D").is_err());
        assert!(EventList::new(vec![1, 1]).is_err());
    }

    #[test]
    fn event_list_rejects_more_than_three() {
        assert!(EventList::parse("1 2 3").is_ok());
        assert!(EventList::parse("1 2 3 4")
            .unwrap_err()
            .contains("at most 3 events"));
        assert!(EventList::new(vec![1, 2, 3, 4]).is_err());
        assert!(EventList::decode(&[4, 1, 2, 3, 4]).is_err(), "count > 3");
        assert!(EventList::decode(&[5, 0xFF, 0xFF, 0xFF]).is_err());
    }

    #[test]
    fn timers_cover_bco_and_ft1_to_ft8() {
        assert_eq!(TIMERS.len(), 9);
        assert_eq!(
            (TIMERS[0].delay, TIMERS[0].events, TIMERS[0].units),
            ("B:BPMBCO", "B:BPMBC1", "s")
        );
        for (n, t) in TIMERS.iter().enumerate().skip(1) {
            assert_eq!(t.delay, format!("B:BPMFT{n}"));
            assert_eq!(t.events, format!("B:BPFT{n}1"));
            assert_eq!(t.units, "µs");
        }
    }
}
