//! Server-derived operational tune. Plot interaction never changes the shared
//! measurement or requests TBT arrays. Only an explicit settings Apply writes.
pub mod browser;
mod browser_keys;
mod capture_rpc;
mod capture_state;
pub mod captures;
pub mod editor;
mod health;
mod interaction;
mod monitors;
pub mod recent;
mod render;
mod rpc;
mod transactions;
pub use interaction::TuneAction;
#[cfg(test)]
mod tests;
pub mod transport;

use super::feed::Feed;
use crate::widgets::dense_plot::DensePlotState;
use bpm_registry::dring::tune_result::{pv, TuneResult};
use crossbeam_channel::Receiver;
use pv_registry::{Handle, PutError, PvValue};
use serde_json::Value;
pub use transport::Planes;
use transport::{AcceptedSpec, SpecReceipt, SpecRequest};

pub use render::render;

pub struct Pending {
    pub request: SpecRequest,
    pub sent_at: f64,
    pub receipt: Option<SpecReceipt>,
    ack: Option<Receiver<Result<(), PutError>>>,
}

pub struct TuneState {
    pub result: Option<TuneResult>,
    pub browser: browser::Browser,
    pub recent: recent::Recent,
    recent_plots: render::RecentPlots,
    pub accepted: Option<AcceptedSpec>,
    pub defaults: Option<Value>,
    pub schema: Option<Value>,
    planes: Planes,
    /// The ordered union of reported center turns for the visible planes.
    centers: Vec<usize>,
    pub window: usize,
    pub editor: editor::Editor,
    pub details_open: bool,
    pub details_scroll: usize,
    pub confirming: bool,
    pub confirm_scroll: usize,
    pub pending: Option<Pending>,
    pub message: Option<String>,
    pub result_error: Option<String>,
    pub result_updates: u64,
    pub trajectory_plot: DensePlotState,
    pub spectrum_plot: DensePlotState,
    /// A newer accepted SPEC can arrive before its RESULT. Keep that lower
    /// bound when closing the editor, for this continuous RESULT watch only.
    observed_spec: Option<AcceptedSpec>,
    result_held: bool,
    injection: Option<Result<bpm_registry::dring::injection::Publication, String>>,
    last_injection_seq: u64,
    last_result_seq: u64,
    last_spec_seq: u64,
    last_receipt_seq: u64,
    last_defaults_seq: u64,
    last_schema_seq: u64,
}

impl Default for TuneState {
    fn default() -> Self {
        Self {
            result: None,
            browser: browser::Browser::default(),
            recent: recent::Recent::default(),
            recent_plots: render::RecentPlots::default(),
            accepted: None,
            defaults: None,
            schema: None,
            planes: Planes::Both,
            centers: Vec::new(),
            window: 0,
            editor: editor::Editor::default(),
            details_open: false,
            details_scroll: 0,
            confirming: false,
            confirm_scroll: 0,
            pending: None,
            message: None,
            result_error: None,
            result_updates: 0,
            trajectory_plot: DensePlotState::new().with_pixels(true),
            spectrum_plot: DensePlotState::new().with_pixels(true),
            observed_spec: None,
            result_held: false,
            last_injection_seq: 0,
            injection: None,
            last_result_seq: 0,
            last_spec_seq: 0,
            last_receipt_seq: 0,
            last_defaults_seq: 0,
            last_schema_seq: 0,
        }
    }
}

impl TuneState {
    pub(crate) fn planes(&self) -> Planes {
        self.planes
    }

    pub fn set_planes(&mut self, planes: Planes) {
        let center = self.selected_center();
        self.planes = planes;
        self.rebuild_centers(center);
    }

    fn rebuild_centers(&mut self, previous: Option<usize>) {
        self.centers.clear();
        if let Some(r) = &self.result {
            for key in self.planes.keys() {
                if let Some(p) = r.planes.get(*key) {
                    self.centers.extend(p.windows.iter().map(|w| w.center_turn));
                }
            }
        }
        self.centers.sort_unstable();
        self.centers.dedup();
        self.window = 0;
        if let Some(center) = previous {
            self.select_center(center as f64);
        }
    }

    pub fn window_count(&self) -> usize {
        self.centers.len()
    }

    pub fn selected_center(&self) -> Option<usize> {
        self.centers.get(self.window).copied()
    }

    pub fn step_window(&mut self, delta: isize) {
        self.window = self
            .window
            .saturating_add_signed(delta)
            .min(self.centers.len().saturating_sub(1));
    }

    pub fn select_center(&mut self, x: f64) {
        if self.centers.is_empty() || !x.is_finite() {
            return;
        }
        let high = self
            .centers
            .partition_point(|&c| (c as f64) < x)
            .min(self.centers.len() - 1);
        let low = high.saturating_sub(1);
        self.window =
            if (self.centers[low] as f64 - x).abs() <= (self.centers[high] as f64 - x).abs() {
                low
            } else {
                high
            };
    }
}
