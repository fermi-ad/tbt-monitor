//! Pure domain model for BPM systems — no EPICS dependency.

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Plane {
    Horizontal,
    Vertical,
}

impl Plane {
    pub fn short(&self) -> char {
        match self {
            Plane::Horizontal => 'H',
            Plane::Vertical => 'V',
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SystemId {
    Iota,
    Mi8,
    Pip2,
    Booster,
    /// The 2013 Linac BPM electronics (`L:BPM:`). NOT `Pip2`, which displays
    /// as LIINAC and is the PIP-II superconducting linac.
    Linac,
    /// The Delivery Ring (`DR:BPM:`, drbpm1's IOC): 30 nodes, 120 BPMs.
    Dring,
}

impl SystemId {
    // Appended last so existing `SystemIndex` navigation is unchanged — a
    // system's position on the home grid is a `home.rs` LAYOUT concern and is
    // deliberately independent of this order.
    pub const ALL: [SystemId; 6] = [
        SystemId::Iota,
        SystemId::Mi8,
        SystemId::Pip2,
        SystemId::Booster,
        SystemId::Linac,
        SystemId::Dring,
    ];

    pub fn display_name(&self) -> &'static str {
        match self {
            SystemId::Iota => "IOTA",
            SystemId::Mi8 => "MI-8",
            SystemId::Pip2 => "LIINAC",
            SystemId::Booster => "Booster",
            SystemId::Linac => "Linac",
            SystemId::Dring => "Delivery Ring",
        }
    }

    /// The EPICS PV prefix family for this system.
    pub fn prefix(&self) -> &'static str {
        match self {
            // ACNET device names served by iota-proton-bpm's redis-pvxs-ioc.
            SystemId::Iota => "N:P",
            SystemId::Mi8 => "MI:MI8:BPM:",
            SystemId::Pip2 => "SL:",
            SystemId::Booster => "BOOSTER:BPM:",
            SystemId::Linac => "L:BPM:",
            SystemId::Dring => "DR:BPM:",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Bpm {
    pub name: String,
    pub plane: Plane,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Digitizer {
    pub name: String,
    pub pv_prefix: String,
    pub bpms: Vec<Bpm>,
}

#[derive(Debug, Clone)]
pub struct System {
    pub id: SystemId,
    pub digitizers: Vec<Digitizer>,
}

impl System {
    pub fn display_name(&self) -> &'static str {
        self.id.display_name()
    }

    pub fn bpm_count(&self) -> usize {
        self.digitizers.iter().map(|d| d.bpms.len()).sum()
    }

    pub fn all_bpms(&self) -> impl Iterator<Item = &Bpm> {
        self.digitizers.iter().flat_map(|d| d.bpms.iter())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn system_id_all_is_canonical_order() {
        assert_eq!(SystemId::ALL.len(), 6);
        assert_eq!(SystemId::ALL[0], SystemId::Iota);
        assert_eq!(SystemId::ALL[1], SystemId::Mi8);
        assert_eq!(SystemId::ALL[2], SystemId::Pip2);
        assert_eq!(SystemId::ALL[3], SystemId::Booster);
        assert_eq!(SystemId::ALL[4], SystemId::Linac);
    }

    #[test]
    fn prefixes_match_ioc_namespaces() {
        assert_eq!(SystemId::Iota.prefix(), "N:P");
        assert_eq!(SystemId::Mi8.prefix(), "MI:MI8:BPM:");
        assert_eq!(SystemId::Pip2.prefix(), "SL:");
        assert_eq!(SystemId::Booster.prefix(), "BOOSTER:BPM:");
        // Linac is the 2013 machine; LIINAC (Pip2) is "SL:" above.
        assert_eq!(SystemId::Linac.prefix(), "L:BPM:");
        assert_eq!(SystemId::Linac.display_name(), "Linac");
    }

    #[test]
    fn plane_short_codes() {
        assert_eq!(Plane::Horizontal.short(), 'H');
        assert_eq!(Plane::Vertical.short(), 'V');
    }

    #[test]
    fn system_counts_bpms_across_digitizers() {
        let sys = System {
            id: SystemId::Mi8,
            digitizers: vec![
                Digitizer {
                    name: "A".into(),
                    pv_prefix: "MI:MI8:BPM:A".into(),
                    bpms: vec![Bpm {
                        name: "HP817".into(),
                        plane: Plane::Horizontal,
                    }],
                },
                Digitizer {
                    name: "B".into(),
                    pv_prefix: "MI:MI8:BPM:B".into(),
                    bpms: vec![
                        Bpm {
                            name: "VP818".into(),
                            plane: Plane::Vertical,
                        },
                        Bpm {
                            name: "HP819".into(),
                            plane: Plane::Horizontal,
                        },
                    ],
                },
            ],
        };
        assert_eq!(sys.bpm_count(), 3);
        assert_eq!(sys.all_bpms().count(), 3);
    }
}
