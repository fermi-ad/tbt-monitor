pub mod dring;
pub mod event_arm;

/// Whether the dashboard handled an input event itself.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DashEvent {
    Consumed,
    NotConsumed,
}
