//! Shared settings writes: compare-and-set plus receipt/readback confirmation.
use super::*;
use crossbeam_channel::TryRecvError;
use pv_registry::PvKey;
use std::time::{SystemTime, UNIX_EPOCH};

pub(super) const READ_ONLY: &str = "Read-only session. Shared settings can be inspected.";

impl TuneState {
    pub(super) fn poll_pending(&mut self, now: f64) -> bool {
        let Some(p) = &mut self.pending else {
            return false;
        };
        let ack_error = match p.ack.as_ref().map(Receiver::try_recv) {
            Some(Ok(Err(e))) => Some(format!("SPEC transport error: {e}")),
            Some(Err(TryRecvError::Disconnected)) => {
                Some("SPEC transport ended without an acknowledgement".into())
            }
            Some(Ok(Ok(()))) => {
                p.ack = None;
                None
            }
            _ => None,
        };
        let outcome = if let Some(e) = ack_error {
            Some((false, e))
        } else if let Some(receipt) = &p.receipt {
            if !receipt.accepted {
                Some((false, format!("Rejected at revision {}: {}. Edits retained; Reload accepted before retrying.", receipt.revision, receipt.message)))
            } else if let Some(accepted) = self
                .accepted
                .as_ref()
                .filter(|a| a.revision == receipt.revision && a.spec == p.request.spec)
            {
                Some((
                    true,
                    format!("Applied and read back revision {}", accepted.revision),
                ))
            } else if now - p.sent_at > 10.0 {
                Some((
                    false,
                    "UNCONFIRMED: accepted receipt but no matching SPEC readback".into(),
                ))
            } else {
                None
            }
        } else if now - p.sent_at > 10.0 {
            Some((
                false,
                "UNCONFIRMED: no matching SPEC_STATUS receipt; read back before retrying".into(),
            ))
        } else {
            None
        };
        if let Some((ok, message)) = outcome {
            self.message = Some(message);
            self.pending = None;
            if ok {
                self.reload();
            }
            true
        } else {
            false
        }
    }

    pub fn reload(&mut self) {
        if let Some(a) = &self.accepted {
            self.editor.load(a.revision, &a.spec);
        }
        self.confirming = false;
    }
    pub fn open_settings(&mut self) {
        self.editor.open = true;
        if self.editor.staged.is_none() {
            self.reload();
        }
    }
    pub fn reset_defaults(&mut self) {
        if epics_client::read_only::on() || self.conflict() || self.pending.is_some() {
            return;
        }
        if let (Some(d), Some(a)) = (&self.defaults, &self.accepted) {
            self.editor.load(a.revision, &a.spec);
            self.editor.staged = Some(d.clone());
            self.message =
                Some("Defaults staged. Review and Apply to change the shared measurement.".into());
        }
    }
    pub fn conflict(&self) -> bool {
        self.accepted
            .as_ref()
            .is_some_and(|a| self.editor.conflicts(a))
    }
    pub fn overrides(&self) -> bool {
        matches!((&self.accepted, &self.defaults), (Some(a), Some(d)) if a.spec != *d)
    }
    pub fn can_apply(&self, feed: &Feed) -> Result<(), String> {
        if epics_client::read_only::on() {
            return Err(READ_ONLY.into());
        }
        if !self.editor.open {
            return Err("Open the shared settings editor before applying".into());
        }
        if self.pending.is_some() {
            return Err("A settings request is awaiting receipt/readback".into());
        }
        if self.editor.editing.is_some() {
            return Err("Finish the current field edit first".into());
        }
        if self.conflict() {
            return Err("Revision conflict: Reload accepted settings before applying".into());
        }
        for leaf in ["SPEC", "SPEC_STATUS"] {
            if feed.text(&pv(leaf)).is_none() {
                return Err(format!("Waiting for connected {leaf}"));
            }
        }
        let accepted = self.accepted.as_ref().ok_or("Waiting for accepted SPEC")?;
        if self.last_spec_seq != feed.seq(&pv("SPEC")) {
            return Err("Waiting for the latest accepted SPEC readback".into());
        }
        if self.editor.base_revision != Some(accepted.revision) {
            return Err("Reload accepted settings first".into());
        }
        let staged = self.editor.staged.as_ref().ok_or("No staged settings")?;
        if staged == &accepted.spec {
            return Err("No settings changes staged".into());
        }
        if !staged.is_object() {
            return Err("The specification must be a JSON object".into());
        }
        Ok(())
    }
    pub fn prepare_apply(&mut self, feed: &Feed) {
        match self.can_apply(feed) {
            Ok(()) => {
                self.confirming = true;
                self.confirm_scroll = 0;
                self.message = None;
            }
            Err(e) => self.message = Some(e),
        }
    }
    /// Only the drawn Apply shared settings button calls this method. CAS is
    /// checked again after the review dialog because another client may edit.
    pub fn send(&mut self, registry: &Handle, feed: &Feed, now: f64) {
        if !self.confirming {
            return;
        }
        self.confirming = false;
        if let Err(e) = self.can_apply(feed) {
            self.message = Some(e);
            return;
        }
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_nanos();
        let request = SpecRequest {
            request_id: format!("tune-{}-{nanos}", std::process::id()),
            expected_revision: self.editor.base_revision.unwrap(),
            spec: self.editor.staged.clone().unwrap(),
        };
        let text = serde_json::to_string(&request).expect("JSON value is serializable");
        let Some(ack) = registry.try_put(PvKey::new(pv("SPEC")), PvValue::String(text)) else {
            self.message = Some("SPEC request queue is full; review and apply again".into());
            return;
        };
        self.pending = Some(Pending {
            request,
            sent_at: now,
            receipt: None,
            ack: Some(ack),
        });
        self.message = Some("Waiting for matching receipt and accepted SPEC readback".into());
    }
}
