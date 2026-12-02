//! System/BPM health classification — pure, no EPICS types.

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Health {
    Ok,
    Warn,
    Error,
    Unknown,
}

impl Health {
    /// Pinned truecolor RGB for terminal-independent rendering.
    pub fn color_rgb(&self) -> (u8, u8, u8) {
        // btop "Default" theme tokens.
        match self {
            Health::Ok => (80, 240, 149),    // cpu_start  #50f095 green
            Health::Warn => (242, 226, 102), // cpu_mid    #f2e266 yellow
            Health::Error => (250, 30, 30),  // cpu_end    #fa1e1e red
            Health::Unknown => (96, 96, 96), // graph_text #606060 gray
        }
    }
}

/// IOTA per-BPM orbit staleness flag (`PBORBITSTAT[i]`): 0 = fresh, >0 = stale.
pub fn staleness_from_stat(code: i32) -> Health {
    match code {
        0 => Health::Ok,
        1 => Health::Warn,
        _ => Health::Error,
    }
}

/// Map an EPICS alarm severity code (0=NoAlarm,1=Minor,2=Major,3=Invalid) to Health.
pub fn health_from_severity(sevr: i32) -> Health {
    match sevr {
        0 => Health::Ok,
        1 => Health::Warn,
        2 => Health::Error,
        _ => Health::Unknown,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn staleness_mapping() {
        assert_eq!(staleness_from_stat(0), Health::Ok);
        assert_eq!(staleness_from_stat(1), Health::Warn);
        assert_eq!(staleness_from_stat(5), Health::Error);
    }

    #[test]
    fn severity_mapping() {
        assert_eq!(health_from_severity(0), Health::Ok);
        assert_eq!(health_from_severity(1), Health::Warn);
        assert_eq!(health_from_severity(2), Health::Error);
        assert_eq!(health_from_severity(9), Health::Unknown);
    }

    #[test]
    fn ok_is_green() {
        assert_eq!(Health::Ok.color_rgb(), (80, 240, 149));
    }
}
