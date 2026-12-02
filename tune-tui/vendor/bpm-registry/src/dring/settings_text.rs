//! What a setting acts on, in words an operator knows, for the settings rows and
//! the write dialog (delivery-ring-bpms `docs/PV-HANDOFF.md`, "Writing").

pub fn setting_effect(name: &str) -> &'static str {
    match name {
        "BPM_DIGITAL_STATUS" => "bit 0x10 fires every board, on every write, even a repeat of 16",
        "DMA_READOUT_SIZE" => {
            "the orbit server pushes a new read count to every node within 5 s, in 32-bit \
             words (turns x 8); above 524288 is refused, yet the PV reads it back"
        }
        "DMA_SIZE" => {
            "each node turns DMA off, sets the size and turns it on again, losing 1-2 \
             acquisitions (never run on a board), in 512-bit words; above 32768 is refused, \
             yet the PV reads it back"
        }
        "ORBIT_EVENT"
        | "FLASH_ORBIT_START_TURN"
        | "DISPLAY_ORBIT_START_TURN"
        | "DISPLAY_ORBIT_SIZE" => "used by the orbit paths: it changes their orbits",
        "CLOSED_ORBIT_START_TURN" | "CLOSED_ORBIT_SIZE" => {
            "echoed only: the orbit windows do not use it (CLOSED is fixed 0/2000)"
        }
        _ => "echoed only: nothing acts on it; may be unset (reads 0)",
    }
}

pub fn node_setting_effect(name: &str) -> String {
    match name {
        "GAIN" => "the node's ADC channel gains: they scale every BPM's plates".into(),
        "DELAY" => "the node's ADC channel delays".into(),
        "GATE_MARKER_DELAY" => "the node's gate marker delay".into(),
        other => other.into(),
    }
}

/// The write dialog's plain lines for a commit labelled `NAME = value`.
pub fn write_plain(label: &str, targets: usize, place: Option<&str>) -> Vec<String> {
    let name = label.split(" = ").next().unwrap_or(label);
    let effect = if name == "GATE_MARKER_DELAY" {
        node_setting_effect(name)
    } else {
        setting_effect(name).to_string()
    };
    let first = if targets == 1 {
        match place {
            Some(w) => format!("Sets {label} on {w}."),
            None => format!("Sets {label}."),
        }
    } else {
        format!("Sets {label} on {targets} nodes.")
    };
    vec![first, format!("What it does: {effect}.")]
}
