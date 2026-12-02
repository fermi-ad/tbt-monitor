//! The event arm's modes and status words.

use super::{utc_hms_ms, Ns};

/// Off is today's view; Single shows the first matching shot and holds it;
/// Live replaces the display with each matching shot.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Mode {
    #[default]
    Off,
    Single,
    Live,
}

impl Mode {
    /// Off → Single → Live → Off.
    pub fn next(self) -> Self {
        match self {
            Self::Off => Self::Single,
            Self::Single => Self::Live,
            Self::Live => Self::Off,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Off => "Off",
            Self::Single => "Single",
            Self::Live => "Live",
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub enum Status {
    Waiting,
    Shown {
        event: Ns,
        held: bool,
        groups: usize,
        of: usize,
    },
    IncompleteSkipped,
    NoClock,
    MissedUpdates,
}

/// The status words, card units (Booster).
pub fn status_text(code: u8, s: &Status, no_live: &[&str], warn: Option<&str>) -> String {
    status_text_units(code, s, no_live, warn, "cards")
}

/// The status words; `unit` names the groups (`cards`, `nodes`). Picks with
/// no live data and a warning follow, each after ` · `.
pub fn status_text_units(
    code: u8,
    s: &Status,
    no_live: &[&str],
    warn: Option<&str>,
    unit: &str,
) -> String {
    let mut t = match s {
        Status::Waiting => format!("waiting for ${code:02X}"),
        Status::Shown {
            event,
            held,
            groups,
            of,
        } => format!(
            "{}${code:02X} {} UTC \u{b7} {groups}/{of} {unit}",
            if *held { "HELD " } else { "" },
            utc_hms_ms(*event)
        ),
        Status::IncompleteSkipped => "incomplete shot skipped".into(),
        Status::NoClock => "no clock".into(),
        Status::MissedUpdates => "missed updates".into(),
    };
    for b in no_live {
        t.push_str(&format!(" \u{b7} {b}: no live data (legacy crate)"));
    }
    if let Some(w) = warn {
        t.push_str(&format!(" \u{b7} {w}"));
    }
    t
}

#[cfg(test)]
#[path = "event_arm_text_tests.rs"]
mod tests;
