//! Admit every publication before the feed coalesces, without moving held selection.
use super::{
    browser::{Origin, Pane, Request},
    captures::Capture,
    rpc::Entry,
    TuneState,
};
use bpm_registry::dring::tune_result;
use std::sync::Arc;

impl TuneState {
    pub fn observe_capture(&mut self, raw: &str) -> bool {
        if self.browser.last_raw.as_deref() == Some(raw) {
            return false;
        }
        self.browser.last_raw = Some(Arc::from(raw));
        let parsed = match tune_result::parse(raw) {
            Ok(r) => r,
            Err(e) => {
                self.browser.live_error = Some(format!("Invalid RESULT: {e}"));
                self.result_error = self.browser.live_error.clone();
                return true;
            }
        };
        self.browser.live_error = None;
        self.result_error = None;
        match Capture::from_result(raw, parsed) {
            Ok(c) => {
                self.browser.live_result = Some(c.result.clone());
                let key = (c.result.source_time_ms, c.result.acquisition_id.clone());
                let newer = self
                    .browser
                    .newest_seen
                    .as_ref()
                    .map_or(true, |old| key > *old);
                if newer {
                    if !self.browser.following && self.browser.newest_seen.is_some() {
                        self.browser.new_ids += 1;
                    }
                    self.browser.newest_seen = Some(key);
                }
                self.browser.recent.insert(c);
                if self.browser.following && self.browser.export_pin.is_none() {
                    if let Some(latest) = self.browser.recent.latest() {
                        self.show_capture(latest, Origin::Live);
                    }
                }
            }
            Err(_) => {
                // Well-formed status/failure envelopes must not erase a completed capture.
                self.browser.live_result = tune_result::parse(raw).ok().map(Arc::new);
            }
        }
        true
    }
    pub fn show_capture(&mut self, c: Arc<Capture>, origin: Origin) {
        if self.browser.export_pin.is_some() {
            self.browser.message =
                Some("Export is finishing; selection stays pinned for this frame".into());
            return;
        }
        let center = self.selected_center();
        if self.result.as_ref().map(|r| r.identity()) != Some(c.result.identity()) {
            self.result_updates += 1;
            self.browser.archive_id = None;
        }
        self.result = Some((*c.result).clone());
        self.browser.selected = Some(c);
        self.browser.origin = origin;
        self.rebuild_centers(center);
    }
    pub fn pause_capture(&mut self) {
        if self.browser.export_pin.is_some() {
            return;
        }
        self.browser.following = false;
        self.browser.epoch += 1;
        self.browser.new_ids = 0;
        self.result_held = true;
    }
    pub fn capture_live(&mut self) {
        if self.browser.export_pin.is_some() {
            return;
        }
        self.browser.following = true;
        self.browser.epoch += 1;
        self.browser.new_ids = 0;
        self.browser.open = false;
        self.result_held = false;
        self.browser.replay_context = None;
        if let Some(c) = self.browser.recent.latest() {
            self.show_capture(c, Origin::Live);
        }
    }
    pub fn capture_step(&mut self, dir: isize) {
        if self.browser.export_pin.is_some() {
            return;
        }
        self.pause_capture();
        let Some(c) = self.browser.selected.as_ref() else {
            self.browser.message = Some("No retained capture yet".into());
            return;
        };
        let key = (c.result.source_time_ms, c.result.acquisition_id.as_str());
        let mut choices: Vec<_> = self
            .browser
            .ordered_captures()
            .into_iter()
            .filter(|x| {
                let other = (x.source_time_ms, x.id.as_str());
                if dir < 0 {
                    other < key
                } else {
                    other > key
                }
            })
            .collect();
        choices.sort_by_key(|x| (x.source_time_ms, x.id.clone()));
        let next = if dir < 0 {
            choices.pop()
        } else {
            choices.into_iter().next()
        };
        if let Some(e) = next {
            self.load_entry(e, false);
        } else if dir < 0 && (!self.browser.saved_loaded || self.browser.saved_next.is_some()) {
            self.browser.nav_after_page = Some((dir, self.browser.epoch));
            self.browser.queued = Some(Request::List {
                kind: Pane::Saved,
                more: self.browser.saved_loaded,
                bootstrap: false,
            });
            self.browser.message =
                Some("Loading older saved captures; current capture stays pinned".into());
        } else {
            self.browser.message =
                Some("No further retained capture; History loads saved captures".into());
        }
    }
    pub fn browser_activate(&mut self, replay: bool) {
        let Some(e) = self.browser.rows().get(self.browser.cursor).cloned() else {
            return;
        };
        if self.browser.pane == Pane::Archive && !replay {
            self.pause_capture();
            self.browser.original = self.browser.selected.clone();
            self.browser.queued = Some(Request::Replay {
                kind: "archive".into(),
                entry: e,
                spec: None,
                epoch: self.browser.epoch,
            });
            self.browser.message =
                Some("Requesting replay with the server's accepted/default settings".into());
            return;
        }
        if replay {
            let kind = if self.browser.pane == Pane::Archive {
                "archive"
            } else {
                "saved"
            };
            if kind == "archive" {
                self.open_replay_draft(kind, e);
            } else {
                self.pause_capture();
                self.load_entry(e, true);
            }
            return;
        }
        self.pause_capture();
        self.browser.open = false;
        self.load_entry(e, false);
    }
    fn load_entry(&mut self, e: Entry, replay: bool) {
        if let Some(c) = self
            .browser
            .recent
            .lookup(&e.id)
            .filter(|c| Some(c.result.generation) == e.generation)
        {
            self.show_capture(c, Origin::Saved);
            if replay {
                self.open_replay_draft("saved", e);
            }
        } else {
            self.browser.queued = Some(Request::Get {
                entry: e,
                epoch: self.browser.epoch,
                bootstrap: false,
                replay,
            });
            self.browser.message =
                Some("Loading exact saved capture; current capture stays pinned".into());
        }
    }
    pub fn open_replay_draft(&mut self, kind: &str, e: Entry) {
        if self.browser.export_pin.is_some() {
            return;
        }
        self.pause_capture();
        if kind == "saved"
            && !self
                .result
                .as_ref()
                .is_some_and(|r| r.acquisition_id == e.id && Some(r.generation) == e.generation)
        {
            self.load_entry(e, true);
            return;
        }
        let matching_replay = kind == "archive"
            && self.browser.origin == Origin::Replay
            && self
                .browser
                .replay_context
                .as_ref()
                .and_then(|a| a.get("id"))
                .and_then(serde_json::Value::as_str)
                == Some(e.id.as_str());
        let base = self
            .result
            .as_ref()
            .filter(|r| {
                matching_replay
                    || (kind == "saved"
                        && r.acquisition_id == e.id
                        && Some(r.generation) == e.generation)
            })
            .map(|r| r.effective_spec.clone())
            .or_else(|| self.accepted.as_ref().map(|a| a.spec.clone()))
            .or_else(|| self.defaults.clone());
        self.browser.draft = super::editor::Editor::default();
        if let Some(base) = base {
            self.browser.draft.load(0, &base);
        } else {
            self.browser.message = Some(
                "Waiting for accepted/default settings before editing a private archive replay"
                    .into(),
            );
        }
        self.browser.draft_base_waiting = kind == "archive" && !matching_replay;
        self.browser.draft.open = true;
        self.browser.replay_entry = Some((kind.into(), e));
        self.browser.pane = Pane::Private;
        self.browser.open = true;
    }
    pub fn request_replay(&mut self) {
        if self.browser.draft.editing.is_some() {
            return;
        }
        let Some((kind, entry)) = self.browser.replay_entry.clone() else {
            return;
        };
        let Some(spec) = self.browser.draft.staged.clone() else {
            self.browser.message=Some("Waiting for accepted/default settings; return to Archive and Enter to use server defaults".into());
            return;
        };
        if spec
            .get("schema_version")
            .and_then(serde_json::Value::as_u64)
            != Some(1)
        {
            self.browser.message = Some("Replay requires a schema-1 specification".into());
            return;
        }
        self.browser.original = self.browser.selected.clone();
        self.browser.epoch += 1;
        self.browser.queued = Some(Request::Replay {
            kind,
            entry,
            spec: Some(spec),
            epoch: self.browser.epoch,
        });
        self.browser.message =
            Some("Requesting private position-only replay; live SPEC is unchanged".into());
    }
    pub fn restore_original(&mut self) {
        if let Some(c) = self.browser.original.clone() {
            self.pause_capture();
            self.show_capture(c, Origin::Saved);
            self.browser.replay_context = None;
        }
    }
    pub fn recorded_q(&self, plane: &str) -> Option<f64> {
        let r = self.result.as_ref()?;
        let p = r.planes.get(plane)?;
        let enabled = r
            .effective_spec
            .pointer(&format!("/planes/{plane}/enabled"))
            .and_then(serde_json::Value::as_bool)
            != Some(false);
        let synthetic = r.synthetic
            && r.effective_spec
                .pointer("/quality/suppress_synthetic")
                .and_then(serde_json::Value::as_bool)
                .unwrap_or(true);
        p.q.filter(|q| {
            enabled && !synthetic && matches!(p.state.as_str(), "valid" | "ok") && q.is_finite()
        })
    }
    pub fn displayed_q(&self, plane: &str, feed: &super::Feed, now: f64) -> Option<f64> {
        self.current_q(plane, feed, now)
            .or_else(|| self.recorded_q(plane))
    }
    pub fn readout_name(&self, feed: &super::Feed, now: f64) -> &'static str {
        if self.browser.origin == Origin::Replay {
            "Replay Q"
        } else if !self.is_live_selection()
            || !matches!(self.freshness(feed, now), "LIVE" | "PROCESSING")
        {
            "Recorded Q"
        } else {
            "Q"
        }
    }
    pub(super) fn is_live_selection(&self) -> bool {
        self.browser.following
            && self.browser.origin == Origin::Live
            && self.result.as_ref().is_some_and(|selected| {
                self.browser
                    .live_result
                    .as_ref()
                    .is_some_and(|live| selected.identity() == live.identity())
            })
    }
    pub fn finish_capture_export(&mut self) {
        self.browser.export_pin = None;
        if self.browser.following {
            if let Some(c) = self.browser.recent.latest() {
                self.show_capture(c, Origin::Live);
            }
        }
    }
}
