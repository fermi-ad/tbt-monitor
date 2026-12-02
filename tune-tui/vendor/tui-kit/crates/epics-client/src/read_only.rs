//! The process-wide read-only switch: when on, every PVA put and field put
//! is refused here, before anything reaches the network, whatever the
//! screen asked for. tui-web turns it on for the write-capable TUIs it runs
//! in the browser (`TUI_READ_ONLY=1`), where nobody signs in. Reads,
//! monitors and RPC calls (the gateway directory, orbit queries) go on.
use std::sync::atomic::{AtomicU8, Ordering};

/// The environment setting that turns it on.
pub const ENV: &str = "TUI_READ_ONLY";

const UNREAD: u8 = 0;
const OFF: u8 = 1;
const ON: u8 = 2;

static STATE: AtomicU8 = AtomicU8::new(UNREAD);

/// Turn it on or off for the whole process (a binary's `--read-only`);
/// wins over [`ENV`].
pub fn set(on: bool) {
    STATE.store(if on { ON } else { OFF }, Ordering::SeqCst);
}

/// Whether writes are refused: [`set`], else [`ENV`] read once.
pub fn on() -> bool {
    match STATE.load(Ordering::SeqCst) {
        UNREAD => {
            let v = from_env(std::env::var(ENV).ok().as_deref());
            let _ = STATE.compare_exchange(
                UNREAD,
                if v { ON } else { OFF },
                Ordering::SeqCst,
                Ordering::SeqCst,
            );
            STATE.load(Ordering::SeqCst) == ON
        }
        s => s == ON,
    }
}

/// [`ENV`]'s value: `1`, `true`, `yes` or `on` (any case) turn it on.
pub fn from_env(v: Option<&str>) -> bool {
    matches!(
        v.map(|s| s.trim().to_ascii_lowercase()).as_deref(),
        Some("1" | "true" | "yes" | "on")
    )
}

/// The refusal a put gets.
pub(crate) fn refusal(name: &str) -> String {
    format!("{name}: read only ({ENV}): nothing is written from here")
}

#[cfg(test)]
mod tests {
    use super::from_env;

    #[test]
    fn the_environment_turns_it_on_only_when_asked() {
        for v in ["1", "true", "TRUE", "yes", "on", " 1 "] {
            assert!(from_env(Some(v)), "{v:?}");
        }
        for v in [
            None,
            Some(""),
            Some("0"),
            Some("false"),
            Some("no"),
            Some("off"),
            Some("2"),
        ] {
            assert!(!from_env(v), "{v:?}");
        }
    }
}
