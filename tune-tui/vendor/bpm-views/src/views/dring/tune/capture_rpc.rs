//! Asynchronous, versioned PVA reads for saved captures and private replay.
use super::{
    browser::{Origin, Pane, Pending, Request},
    captures::Capture,
    rpc, TuneState,
};
use crossbeam_channel::TryRecvError;
use pv_registry::Handle;
use serde_json::json;
use std::time::Duration;

impl TuneState {
    pub fn tick_capture_rpc(&mut self, registry: &Handle, now: f64) -> bool {
        if !self.browser.initialized {
            self.browser.initialized = true;
            if self.browser.queued.is_none() {
                self.browser.queued = Some(Request::List {
                    kind: Pane::Saved,
                    more: false,
                    bootstrap: true,
                });
            }
        }
        let mut changed = false;
        if let Some(p) = self.browser.pending.take() {
            match p.reply.try_recv() {
                Ok(Ok(value)) => {
                    self.capture_reply(p.request, &value, now);
                    changed = true;
                }
                Ok(Err(e)) => {
                    self.browser.message = Some(format!(
                        "Capture service unavailable: {e}. Retained data is unchanged."
                    ));
                    changed = true;
                }
                Err(TryRecvError::Disconnected) => {
                    self.browser.message = Some(
                        "Capture service ended without a reply; retained data is unchanged".into(),
                    );
                    changed = true;
                }
                Err(TryRecvError::Empty) if now >= p.deadline => {
                    self.browser.message=Some("Capture service timed out; live collection and retained data are unchanged".into());
                    changed = true;
                }
                Err(TryRecvError::Empty) => self.browser.pending = Some(p),
            }
        }
        if self.browser.pending.is_none() {
            if self.browser.queued.is_none()
                && self
                    .browser
                    .retry
                    .as_ref()
                    .is_some_and(|(at, _)| now >= *at)
            {
                self.browser.queued = self.browser.retry.take().map(|(_, r)| r);
            }
            if let Some(request) = self.browser.queued.take() {
                let wire = self.capture_request(&request);
                if let Some((channel, args)) = wire {
                    match registry.try_rpc(channel.into(), rpc::args(args), Duration::from_secs(8))
                    {
                        Some(reply) => {
                            self.browser.pending = Some(Pending {
                                request,
                                reply,
                                deadline: now + 10.0,
                            });
                            changed = true;
                        }
                        None => {
                            self.browser.message =
                                Some("Capture request queue busy; try again".into());
                            changed = true;
                        }
                    }
                } else if matches!(request, Request::Get { .. }) {
                    self.browser.message = Some(
                        "Saved capture has no generation; refresh its catalog before loading"
                            .into(),
                    );
                }
            }
        }
        changed
    }
    pub(super) fn capture_request(
        &self,
        request: &Request,
    ) -> Option<(&'static str, serde_json::Value)> {
        Some(match request {
            Request::List { kind, more, .. } => {
                let mut v =
                    json!({"kind":if *kind==Pane::Archive {"archive"} else {"saved"},"limit":50});
                if *more {
                    let cursor = if *kind == Pane::Archive {
                        &self.browser.archive_next
                    } else {
                        &self.browser.saved_next
                    };
                    v["before"] = serde_json::to_value(cursor.as_ref()?).ok()?;
                } else if let Some(before) = self.browser.before_ms {
                    v["before_ms"] = json!(before);
                }
                (rpc::LIST, v)
            }
            Request::Get { entry, .. } => (
                rpc::GET,
                json!({"id":entry.id,"generation":entry.generation?}),
            ),
            Request::Replay {
                kind, entry, spec, ..
            } => {
                let mut v = json!({"kind":kind,"id":entry.id});
                if let Some(spec) = spec {
                    v["spec"] = spec.clone();
                }
                if let Some(g) = entry.generation {
                    v["generation"] = json!(g);
                }
                (rpc::REPLAY, v)
            }
            Request::Poll { token, .. } => (rpc::POLL, json!({"token":token})),
        })
    }
    pub(super) fn capture_reply(
        &mut self,
        request: Request,
        value: &epics_client::data::PvData,
        now: f64,
    ) {
        let poll_token = match &request {
            Request::Poll { token, .. } => Some(token.clone()),
            _ => None,
        };
        let (mut meta, raw) = match rpc::reply(value) {
            Ok(r) => r,
            Err(e) => {
                self.browser.message = Some(e);
                return;
            }
        };
        match request {
            Request::List {
                kind, bootstrap, ..
            } => {
                if meta.status != "ok" {
                    self.browser.message =
                        Some(format!("History {}: {}", meta.status, meta.message));
                    return;
                }
                meta.entries.truncate(50);
                meta.entries
                    .sort_by(|a, b| (b.source_time_ms, &b.id).cmp(&(a.source_time_ms, &a.id)));
                if bootstrap && self.browser.selected.is_none() && self.browser.following {
                    if let Some(entry) = meta
                        .entries
                        .first()
                        .filter(|e| e.generation.is_some())
                        .cloned()
                    {
                        self.browser.queued = Some(Request::Get {
                            entry,
                            epoch: self.browser.epoch,
                            bootstrap: true,
                            replay: false,
                        });
                    }
                }
                if kind == Pane::Archive {
                    merge_entries(&mut self.browser.archives, meta.entries);
                    self.browser.archive_next = meta.next;
                } else {
                    if self.browser.saved_next.is_some() && self.browser.saved_next == meta.next {
                        self.browser.nav_after_page = None;
                        self.browser.message = Some(
                            "Capture catalog cursor did not advance; selection stays pinned".into(),
                        );
                        meta.next = None;
                    }
                    merge_entries(&mut self.browser.saved, meta.entries);
                    self.browser.saved_next = meta.next;
                    self.browser.saved_loaded = true;
                }
                if self.browser.pane == kind {
                    self.browser.cursor = 0;
                }
                if kind == Pane::Saved {
                    if let Some((dir, epoch)) = self.browser.nav_after_page.take() {
                        if epoch == self.browser.epoch {
                            self.capture_step(dir);
                        }
                    }
                }
            }
            Request::Get {
                entry,
                epoch,
                bootstrap,
                replay,
            } => {
                if epoch != self.browser.epoch {
                    return;
                }
                if meta.status != "ok" {
                    self.browser.archive_id = meta.archive_id;
                    self.browser.message = Some(format!(
                        "Saved capture {}: {}. Previous selection retained.",
                        meta.status, meta.message
                    ));
                    return;
                }
                if raw.trim().is_empty() {
                    self.browser.message =
                        Some("Saved capture reply is blank; previous selection retained".into());
                    return;
                }
                let c = match Capture::parse(raw) {
                    Ok(c) => c,
                    Err(e) => {
                        self.browser.message = Some(e);
                        return;
                    }
                };
                if c.result.acquisition_id != entry.id
                    || entry.generation != Some(c.result.generation)
                {
                    self.browser.message = Some("Saved capture identity changed; previous selection retained. Refresh the catalog.".into());
                    return;
                }
                self.browser.recent.insert(c.clone());
                if epoch == self.browser.epoch
                    && (!bootstrap || (self.browser.selected.is_none() && self.browser.following))
                {
                    if !bootstrap {
                        self.browser.following = false;
                    }
                    self.show_capture(c, Origin::Saved);
                    self.browser.archive_id = meta.archive_id;
                    self.browser.message = Some(
                        if bootstrap {
                            "Loaded saved capture; Recorded Q. Live following is active."
                        } else {
                            "Loaded saved capture; Recorded Q. Live selects the newest capture."
                        }
                        .into(),
                    );
                    if replay {
                        self.open_replay_draft("saved", entry);
                    }
                }
            }
            Request::Replay { epoch, .. } | Request::Poll { epoch, .. } => {
                if epoch != self.browser.epoch {
                    return;
                }
                if meta.status == "pending" {
                    let token = meta.token.or(poll_token);
                    if let Some(token) = token {
                        self.browser.retry = Some((now + 0.5, Request::Poll { token, epoch }));
                        self.browser.message =
                            Some("Private replay pending; original capture retained".into());
                    } else {
                        self.browser.message =
                            Some("Replay returned pending without a token".into());
                    }
                    return;
                }
                if meta.status != "ok" {
                    self.browser.message = Some(format!(
                        "Replay {}: {}. Original capture retained.",
                        meta.status, meta.message
                    ));
                    return;
                }
                if raw.trim().is_empty() {
                    self.browser.message =
                        Some("Replay reply is blank; original capture retained".into());
                    return;
                }
                let c = match Capture::parse(raw) {
                    Ok(c) => c,
                    Err(e) => {
                        self.browser.message = Some(e);
                        return;
                    }
                };
                if c.result.result_kind != "position_only_replay" {
                    self.browser.message = Some(
                        "Replay result has an unexpected kind; original capture retained".into(),
                    );
                    return;
                }
                let raw_value: serde_json::Value = serde_json::from_str(raw).unwrap_or_default();
                self.browser.replay_context =
                    meta.archive.or_else(|| raw_value.get("archive").cloned());
                self.browser.following = false;
                self.browser.open = false;
                self.browser.archive_id = None;
                self.show_capture(c, Origin::Replay);
                self.browser.message=Some("Private position-only Replay Q; beam fraction unavailable. Original restores the capture.".into());
            }
        }
    }
}

fn merge_entries(target: &mut Vec<rpc::Entry>, entries: Vec<rpc::Entry>) {
    for e in entries {
        if let Some(old) = target.iter_mut().find(|old| old.id == e.id) {
            if e.generation >= old.generation {
                *old = e;
            }
        } else {
            target.push(e);
        }
    }
    target.sort_by(|a, b| (b.source_time_ms, &b.id).cmp(&(a.source_time_ms, &a.id)));
}
