//! Consume changed RESULT and editor monitors, including disconnects and
//! fresh subscriptions whose sequence numbers start over.
use super::*;

/// Outer None means no change. Some(None) is a lost text monitor. A
/// reconnection can carry exactly the same value and sequence as before.
fn changed_text<'a>(feed: &'a Feed, leaf: &str, last: &mut u64) -> Option<Option<&'a str>> {
    let sample = feed.sample(&pv(leaf)).filter(|s| s.connected());
    let seq = sample.map_or(0, |s| s.seq);
    if seq == *last {
        return None;
    }
    *last = seq;
    Some(sample.and_then(|s| s.text()))
}

impl TuneState {
    /// Always service an open editor or outstanding request, even when the
    /// plot is held or another view is showing.
    pub fn tick(&mut self, feed: &Feed, now: f64, read_result: bool) -> bool {
        let held = !read_result;
        let mut changed = self.result_held != held;
        self.result_held = held;
        if let Some(update) = changed_text(
            feed,
            bpm_registry::dring::injection::RESULT_LEAF,
            &mut self.last_injection_seq,
        ) {
            self.injection =
                update.map(|text| serde_json::from_str(text).map_err(|e| e.to_string()));
            changed = true;
        }
        changed |= self.take_result(feed);
        if self.editor.open
            || self.confirming
            || self.pending.is_some()
            || (self.browser.open && self.browser.pane == browser::Pane::Private)
        {
            changed |= self.take_settings(feed);
            changed |= self.poll_pending(now);
        }
        changed
    }

    fn take_result(&mut self, feed: &Feed) -> bool {
        let Some(update) = changed_text(feed, "RESULT", &mut self.last_result_seq) else {
            return false;
        };
        let Some(text) = update else {
            self.observed_spec = None;
            return true;
        };
        self.observe_capture(text);
        true
    }

    fn take_settings(&mut self, feed: &Feed) -> bool {
        let mut changed = false;
        if let Some(update) = changed_text(feed, "SPEC", &mut self.last_spec_seq) {
            self.accepted = update.and_then(|text| {
                serde_json::from_str::<AcceptedSpec>(text)
                    .ok()
                    .filter(|a| a.spec.is_object())
            });
            if let Some(a) = &self.accepted {
                // A background Apply can finish while the RESULT monitor
                // is off. Its accepted revision still gates the next RESULT.
                self.observed_spec = match &self.result {
                    Some(r) if a.reached_by(r) => None,
                    _ => Some(a.clone()),
                };
                if !self.editor.has_edits()
                    && self.editor.editing.is_none()
                    && self.pending.is_none()
                {
                    self.editor.load(a.revision, &a.spec);
                }
                self.editor
                    .focus_requested(!epics_client::read_only::on() && self.pending.is_none());
            } else if update.is_some() && self.pending.is_none() {
                self.message = Some("Invalid accepted SPEC; settings cannot be applied".into());
            }
            changed = true;
        }
        for (leaf, last, dest) in [
            (
                "DEFAULT_SPEC",
                &mut self.last_defaults_seq,
                &mut self.defaults,
            ),
            ("SCHEMA", &mut self.last_schema_seq, &mut self.schema),
        ] {
            if let Some(update) = changed_text(feed, leaf, last) {
                *dest = update
                    .and_then(|text| serde_json::from_str::<Value>(text).ok())
                    .filter(Value::is_object);
                changed = true;
            }
        }
        if let Some(Some(text)) = changed_text(feed, "SPEC_STATUS", &mut self.last_receipt_seq) {
            if let Some(p) = &mut self.pending {
                if let Ok(receipt) = serde_json::from_str::<SpecReceipt>(text) {
                    if receipt.request_id == p.request.request_id {
                        p.receipt = Some(receipt);
                        changed = true;
                    }
                }
            }
        }
        if self.browser.draft_base_waiting
            && self.browser.open
            && self.browser.pane == browser::Pane::Private
            && !self.browser.draft.has_edits()
            && self.browser.draft.editing.is_none()
        {
            if let Some(a) = &self.accepted {
                self.browser.draft.load(a.revision, &a.spec);
                self.browser.draft_base_waiting = false;
            } else if let Some(defaults) = &self.defaults {
                self.browser.draft.load(0, defaults);
            }
        }
        changed
    }

    /// Dropping the settings monitors invalidates all their readbacks and
    /// restarts their feed sequences. A dirty draft still owns its CAS base.
    pub fn reset_settings_monitors(&mut self) {
        self.last_spec_seq = 0;
        self.last_receipt_seq = 0;
        self.last_defaults_seq = 0;
        self.last_schema_seq = 0;
        self.accepted = None;
        self.defaults = None;
        self.schema = None;
        self.editor.clear_clean_draft();
        if !self.editor.open {
            self.editor.requested_path = None;
        }
    }

    pub fn reset_injection(&mut self) {
        self.last_injection_seq = 0;
        self.injection = None;
    }

    /// Following a fresh subscription, even sequence 1 must be parsed again.
    pub fn reset_result_monitor(&mut self) {
        self.last_result_seq = 0;
        self.observed_spec = None;
    }
}
