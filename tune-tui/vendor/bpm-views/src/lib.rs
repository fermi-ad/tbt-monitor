mod delivery_ring;
pub mod export;
pub mod injection_receipts;
mod machine_help;
pub mod term_out;
#[cfg(test)]
pub(crate) mod test_env;
pub mod theme;
pub mod views;
pub mod widgets;

pub use delivery_ring::{DeliveryRingScreen, StartPage};
pub use views::dring::tune::recent::RecentReplay;

static BIN_VERSION: std::sync::OnceLock<&'static str> = std::sync::OnceLock::new();

/// Set the version shown in the dashboard header.
pub fn set_version(version: &'static str) {
    let _ = BIN_VERSION.set(version);
}

pub fn version() -> &'static str {
    option_env!("TUNE_TUI_VERSION")
        .or_else(|| BIN_VERSION.get().copied())
        .unwrap_or(env!("CARGO_PKG_VERSION"))
}
