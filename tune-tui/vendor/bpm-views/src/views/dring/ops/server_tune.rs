//! The waterfall's Server source: `DR:BPM:TUNE:RESULT`, the tune the server
//! measured, one row per window it fitted. Read only: the page watches
//! `RESULT`, `HEARTBEAT`, `SOURCE_AGE_MS` and `STATE` while the waterfall is
//! on (`tune_result::WATCHED`) and never writes any TUNE PV.
//!
//! Drawn as the server reports it: the real tune (H near 0.65), on the
//! spectrum's own grid, auto range its trajectory band (else the grid), so
//! nothing it measured is folded away. The picture is `server_paint.rs`. A
//! window the server did not call good is grey (`NO_BEAM`), never red. Taken
//! in only while Live: paused, the last RESULT stays.

use super::super::feed::Feed;
use super::fall::PLANES;
use bpm_registry::dring::tune_result::{self, PlaneResult, TuneResult};

/// A click on Server while its RESULT is not there.
pub const UNAVAILABLE: &str =
    "server tune: DR:BPM:TUNE:RESULT not connected \u{b7} Local computes it from the picked BPMs";

/// Colours span three decades below the held maximum power.
const DECADES: f64 = 1000.0;

/// One window as drawn.
#[derive(Debug, Clone)]
pub struct ServerRow {
    pub center_turn: usize,
    pub ok: bool,
    /// The window's tune as reported; only for a good window.
    pub q: Option<f64>,
    /// Colour 0..1 per `spectrum_tune` point; NaN where the server sent no
    /// value. Empty: the window carried no spectrum.
    pub norm: Vec<f64>,
}

#[derive(Debug, Clone, Default)]
pub struct ServerPanel {
    /// `spectrum_tune`, increasing (checked by `validate`).
    pub grid: Vec<f64>,
    pub rows: Vec<ServerRow>,
    /// The spec's trajectory band for this plane.
    pub band: Option<[f64; 2]>,
}

#[derive(Default)]
pub struct ServerTune {
    /// The sample taken last: its `seq` and when it changed. A PV dropped and
    /// subscribed again restarts `seq`, so the time tells the samples apart.
    seen: (u64, f64),
    /// The last RESULT taken in, or why it was refused.
    pub result: Option<Result<TuneResult, String>>,
    pub panels: [ServerPanel; 2],
    color_max: [f64; 2],
    said: Option<String>,
}

fn result_pv() -> String {
    tune_result::pv("RESULT")
}

impl ServerTune {
    /// A new RESULT, if one arrived: `(taken, what to say)`. What to say is
    /// why it was refused, or its warnings and reasons, when that differs
    /// from what was said last.
    pub fn take(&mut self, feed: &Feed) -> (bool, Option<String>) {
        let pv = result_pv();
        let changed = feed.seen(&pv).map_or(0.0, |x| x.changed);
        let seq = (feed.seq(&pv), changed);
        if seq == self.seen {
            return (false, None);
        }
        self.seen = seq;
        let Some(text) = feed.text(&pv) else {
            return (false, None);
        };
        self.result = Some(tune_result::parse(text));
        self.rebuild();
        let notes = self.notes();
        let say = notes.clone().filter(|n| Some(n) != self.said.as_ref());
        self.said = notes;
        (true, say)
    }

    fn notes(&self) -> Option<String> {
        let r = match &self.result {
            Some(Ok(r)) => r,
            Some(Err(e)) => return Some(format!("server RESULT invalid: {e}")),
            None => return None,
        };
        let mut v: Vec<String> = r.warnings.clone();
        for (name, p) in &r.planes {
            v.extend(p.reasons.iter().map(|x| format!("{name}: {x}")));
        }
        (!v.is_empty()).then(|| format!("server tune: {}", v.join("; ")))
    }

    pub fn connected(&self, feed: &Feed) -> bool {
        feed.sample(&result_pv()).is_some_and(|x| x.connected())
    }

    /// RESULT is connected and the last one taken in is valid.
    pub fn valid(&self, feed: &Feed) -> bool {
        self.connected(feed) && matches!(self.result, Some(Ok(_)))
    }

    /// RESULT is connected but the last one was refused.
    pub fn invalid(&self, feed: &Feed) -> bool {
        self.connected(feed) && matches!(self.result, Some(Err(_)))
    }

    /// Why Server cannot be chosen, if it cannot.
    pub fn unavailable(&self, feed: &Feed) -> Option<&'static str> {
        (!self.connected(feed)).then_some(UNAVAILABLE)
    }

    pub fn ok_result(&self) -> Option<&TuneResult> {
        self.result.as_ref().and_then(|r| r.as_ref().ok())
    }

    pub fn plane(&self, k: usize) -> Option<&PlaneResult> {
        self.ok_result()?.planes.get(PLANES[k])
    }

    pub fn refit_colours(&mut self) {
        self.color_max = [0.0; 2];
        self.rebuild();
    }

    pub fn color_max(&self) -> [f64; 2] {
        self.color_max
    }

    /// The panels from the RESULT taken in; a refused one keeps the last
    /// good panels, drawn dim, so the picture and its Q axis stay.
    fn rebuild(&mut self) {
        if matches!(self.result, Some(Err(_))) {
            return;
        }
        for (k, name) in PLANES.iter().copied().enumerate() {
            let Some(p) = self.plane(k).cloned() else {
                self.panels[k] = ServerPanel::default();
                continue;
            };
            let band = self.ok_result().and_then(|r| r.trajectory_band(name));
            let power = |w: &tune_result::WindowResult| {
                w.spectrum_power
                    .iter()
                    .flatten()
                    .copied()
                    .filter(|v| v.is_finite())
                    .fold(0.0_f64, f64::max)
            };
            let now = p
                .windows
                .iter()
                .filter(|w| w.ok())
                .map(power)
                .fold(0.0, f64::max);
            self.color_max[k] = self.color_max[k].max(now);
            let top = self.color_max[k];
            let colour = |v: &Option<f64>| match v {
                Some(v) if v.is_finite() && top > 0.0 => {
                    (1.0 + (DECADES - 1.0) * v.max(0.0) / top).ln() / DECADES.ln()
                }
                Some(v) if v.is_finite() => 0.0,
                _ => f64::NAN,
            };
            let rows = p
                .windows
                .iter()
                .map(|w| ServerRow {
                    center_turn: w.center_turn,
                    ok: w.ok(),
                    q: w.q.filter(|_| w.ok()),
                    norm: w.spectrum_power.iter().map(colour).collect(),
                })
                .collect();
            self.panels[k] = ServerPanel {
                grid: p.spectrum_tune.clone(),
                rows,
                band,
            };
        }
    }

    /// The tune range a panel shows on auto: the trajectory band, else the
    /// spectrum's grid, else around the plane's Q.
    pub fn auto_range(&self, k: usize) -> [f64; 2] {
        let p = &self.panels[k];
        if let Some(b) = p.band {
            return b;
        }
        match (p.grid.first(), p.grid.last()) {
            (Some(a), Some(b)) if b > a => [*a, *b],
            (Some(a), _) => [a - 0.01, a + 0.01],
            _ => [0.0, 1.0],
        }
    }

    /// Both auto ranges together: what the Q box opens on.
    pub fn auto_union(&self) -> [f64; 2] {
        let (a, b) = (self.auto_range(0), self.auto_range(1));
        [a[0].min(b[0]), a[1].max(b[1])]
    }

    /// The centre turns both planes span, first to last, so H and V rows
    /// line up.
    pub fn turn_span(&self) -> Option<[usize; 2]> {
        let firsts = self.panels.iter().filter_map(|p| p.rows.first());
        let lo = firsts.map(|r| r.center_turn).min()?;
        let hi = self
            .panels
            .iter()
            .filter_map(|p| p.rows.last())
            .map(|r| r.center_turn)
            .max()?;
        Some([lo, hi])
    }
}
