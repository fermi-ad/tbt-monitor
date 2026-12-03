//! Filtered permanent tune history and private refits, through the existing IOC RPCs.
use super::{rpc, FitMode, Plane, Shot, TuneFlag, TurnRange, FULL_TUNE_FIT_COUNT};
use crossbeam_channel::{Receiver, TryRecvError};
use epics_client::{data::PvData, pva::PvaError};
use pv_registry::Handle;
use serde::Deserialize;
use serde_json::{json, Map, Value};
use std::{collections::VecDeque, time::Duration};

const PAGE_SIZE: usize = 25;
const RPC_TIMEOUT: Duration = Duration::from_secs(4);
const RETRY_SECONDS: f64 = 2.0;
const REFIT_SECONDS: f64 = 120.0;
const POSITION_EVIDENCE: &str = "position_only_exploratory";
const POSITION_UNSUPPORTED: &str = "Position only is unavailable on this IOC";

#[derive(Clone, Debug, Deserialize)]
pub struct Entry {
    pub id: String,
    pub source_time_ms: u64,
    revision: String,
    h_accepted: usize,
    v_accepted: usize,
    pub evidence: String,
    pub refit_available: bool,
}

impl Entry {
    fn cursor(&self) -> rpc::Cursor {
        rpc::Cursor {
            source_time_ms: self.source_time_ms,
            id: self.id.clone(),
        }
    }

    fn valid_for(&self, mode: FitMode) -> bool {
        self.source_time_ms != 0
            && !self.id.is_empty()
            && !self.revision.is_empty()
            && self.h_accepted <= FULL_TUNE_FIT_COUNT
            && self.v_accepted <= FULL_TUNE_FIT_COUNT
            && match mode {
                FitMode::BeamVerified => self.evidence != POSITION_EVIDENCE,
                FitMode::PositionOnly => {
                    self.evidence == POSITION_EVIDENCE && !self.refit_available
                }
            }
    }

    fn matches(&self, filter: TuneFlag, minimum: usize) -> bool {
        match filter {
            TuneFlag::Both => [self.h_accepted, self.v_accepted] == [FULL_TUNE_FIT_COUNT; 2],
            TuneFlag::Vertical => self.v_accepted >= minimum,
        }
    }

    fn decode_shot(&self, raw: &str, mode: FitMode) -> Result<Shot, String> {
        let shot: Shot =
            serde_json::from_str(raw).map_err(|e| format!("Invalid tune fits: {e}"))?;
        if shot.id != self.id || shot.source_time_ms != self.source_time_ms {
            return Err("Received fits for a different archive".into());
        }
        let position_evidence = shot.early_tune_evidence.as_deref() == Some(POSITION_EVIDENCE);
        if position_evidence != (mode == FitMode::PositionOnly) {
            return Err("Archived-fit evidence did not match the requested mode".into());
        }
        for plane in [&shot.h, &shot.v] {
            plane.validate_fit_windows()?;
            if mode == FitMode::PositionOnly {
                validate_position_fits(plane)?;
            }
        }
        Ok(shot)
    }
}

fn accepted_count(plane: &Plane) -> usize {
    TurnRange::FIRST_1000
        .fits()
        .filter(|&window| plane.fitted_q(window).is_some())
        .count()
}

fn validate_position_fits(plane: &Plane) -> Result<(), String> {
    let accepted = accepted_count(plane);
    let rejected = plane
        .early_trajectory
        .iter()
        .filter(|point| point.q.is_none() && point.reasons == ["position_fit_rejected"])
        .count();
    if accepted + rejected != FULL_TUNE_FIT_COUNT
        || plane
            .position_quality_reasons
            .values()
            .any(|&count| count > rejected)
        || plane.position_quality_reasons.values().sum::<usize>() < rejected
    {
        return Err("Invalid position fit windows or rejection counts".into());
    }
    Ok(())
}

pub struct Selection {
    pub entry: Entry,
    indexed: Shot,
    private: Option<(f64, Shot)>,
    revision_validated: bool,
}

impl Selection {
    pub fn shot(&self) -> &Shot {
        self.private
            .as_ref()
            .map_or(&self.indexed, |(_, shot)| shot)
    }

    pub fn private_threshold(&self) -> Option<f64> {
        self.private.as_ref().map(|(threshold, _)| *threshold)
    }
}

#[derive(Deserialize)]
pub struct Progress {
    pub indexed: u64,
    pub unavailable: u64,
    pub expected: Option<u64>,
}

#[derive(Deserialize)]
struct Meta {
    status: String,
    #[serde(default)]
    message: String,
    entries: Option<Vec<Entry>>,
    next: Option<rpc::Cursor>,
    progress: Option<Progress>,
    token: Option<String>,
    fit_mode: Option<FitMode>,
    unavailable_reason: Option<String>,
    #[serde(flatten)]
    entry_fields: Map<String, Value>,
}

#[derive(Clone, Debug)]
enum Request {
    List(Option<rpc::Cursor>),
    Get(Entry),
    GetCurrent(rpc::Cursor),
    Refit {
        entry: Entry,
        threshold: f64,
    },
    Poll {
        token: String,
        threshold: f64,
        until: f64,
    },
}

impl Request {
    fn is_paging(&self) -> bool {
        matches!(self, Self::List(_) | Self::Get(_))
    }

    fn is_archive_read(&self) -> bool {
        self.is_paging() || matches!(self, Self::GetCurrent(_))
    }

    fn expired(&self, now: f64) -> bool {
        matches!(self, Self::Poll { until, .. } if now >= *until)
    }
}

type Reply = Receiver<Result<PvData, PvaError>>;

struct Pending {
    request: Request,
    epoch: u64,
    deadline: f64,
    reply: Reply,
}

pub struct ArchivedFits {
    pub mode: FitMode,
    pub filter: TuneFlag,
    pub selection: Option<Selection>,
    pub progress: Option<Progress>,
    pub message: Option<String>,
    minimum: usize,
    legacy_modes: bool,
    anchor: Option<rpc::Cursor>,
    beam_fallback: Option<Selection>,
    rows: VecDeque<Entry>,
    cursor: Option<rpc::Cursor>,
    epoch: u64,
    queued: Option<(f64, Request)>,
    pending: Option<Pending>,
}

impl ArchivedFits {
    pub fn new(minimum: usize) -> Self {
        Self {
            mode: FitMode::BeamVerified,
            filter: TuneFlag::Vertical,
            selection: None,
            progress: None,
            message: Some("Loading newest matching archive…".into()),
            minimum,
            legacy_modes: false,
            anchor: None,
            beam_fallback: None,
            rows: VecDeque::new(),
            cursor: None,
            epoch: 0,
            queued: Some((0.0, Request::List(None))),
            pending: None,
        }
    }

    fn current_request(&self) -> Option<&Request> {
        self.queued
            .as_ref()
            .map(|(_, request)| request)
            .or_else(|| {
                self.pending
                    .as_ref()
                    .filter(|pending| pending.epoch == self.epoch)
                    .map(|pending| &pending.request)
            })
    }

    fn invalidate(&mut self) {
        self.epoch = self.epoch.wrapping_add(1);
        self.queued = None;
    }

    pub fn anchor(&self) -> Option<&rpc::Cursor> {
        self.anchor.as_ref()
    }

    pub fn set_mode(&mut self, mode: FitMode, minimum: usize) {
        if self.mode == mode {
            return;
        }
        if mode == FitMode::PositionOnly && self.legacy_modes {
            self.restore();
            self.message = Some(POSITION_UNSUPPORTED.into());
            return;
        }
        self.invalidate();
        let previous = self.selection.take();
        self.beam_fallback = if mode == FitMode::PositionOnly {
            previous
                .filter(|selection| selection.revision_validated)
                .map(|mut selection| {
                    selection.private = None;
                    selection
                })
        } else {
            None
        };
        self.mode = mode;
        self.minimum = minimum;
        self.rows.clear();
        self.progress = None;
        self.cursor = self.anchor.clone();
        let request = self
            .anchor
            .clone()
            .map_or(Request::List(None), Request::GetCurrent);
        self.queued = Some((0.0, request));
        self.message = Some(format!("Loading {} fits…", mode.label()));
    }

    pub fn advance(&mut self, filter: TuneFlag, minimum: usize) {
        let query_changed =
            self.filter != filter || (filter == TuneFlag::Vertical && self.minimum != minimum);
        if !query_changed && self.current_request().is_some_and(Request::is_paging) {
            return;
        }
        self.invalidate();
        self.beam_fallback = None;
        self.filter = filter;
        self.minimum = minimum;
        if query_changed {
            self.cursor = self.anchor.clone();
            self.rows.clear();
        }
        self.queue_next();
    }

    fn queue_next(&mut self) {
        let (request, message) = if let Some(next) = self.rows.front() {
            (Request::Get(next.clone()), "Loading selected archive…")
        } else {
            (
                Request::List(self.cursor.clone()),
                "Looking for older archived fits…",
            )
        };
        self.queued = Some((0.0, request));
        self.message = Some(message.into());
    }

    pub fn can_refit(&self) -> bool {
        self.mode == FitMode::BeamVerified
            && self.current_request().is_none()
            && self
                .selection
                .as_ref()
                .is_some_and(|selected| selected.entry.refit_available)
    }

    pub fn can_restore(&self) -> bool {
        self.mode == FitMode::BeamVerified
            && (self
                .current_request()
                .is_some_and(|request| !request.is_archive_read())
                || self
                    .selection
                    .as_ref()
                    .is_some_and(|selected| selected.private.is_some()))
    }

    pub fn refit(&mut self, threshold: f64) {
        if !self.can_refit() || !threshold.is_finite() || threshold < 0.0 {
            return;
        }
        let entry = self.selection.as_ref().unwrap().entry.clone();
        self.queued = Some((0.0, Request::Refit { entry, threshold }));
        self.message = Some(format!("Requesting private refit at {threshold} counts…"));
    }

    pub fn restore(&mut self) {
        if self
            .current_request()
            .is_some_and(|request| !request.is_archive_read())
        {
            self.invalidate();
        }
        if let Some(selected) = &mut self.selection {
            selected.private = None;
        }
        if self.current_request().is_none() {
            self.message = None;
        }
    }

    fn wire(&self, request: &Request) -> (&'static str, Value) {
        match request {
            Request::List(before) => {
                let filter = match self.filter {
                    TuneFlag::Both => "both",
                    TuneFlag::Vertical => "vertical",
                };
                let mut args = json!({"kind":"archived_tune", "fit_mode":self.mode, "filter":filter,
                    "vertical_minimum":self.minimum, "limit":PAGE_SIZE});
                if let Some(cursor) = before {
                    args["before"] = json!(cursor);
                }
                (rpc::LIST, args)
            }
            Request::Get(entry) => (
                rpc::GET,
                json!({"kind":"archived_tune", "fit_mode":self.mode, "id":entry.id, "revision":entry.revision}),
            ),
            Request::GetCurrent(anchor) => (
                rpc::GET,
                json!({"kind":"archived_tune", "fit_mode":self.mode, "id":anchor.id}),
            ),
            Request::Refit { entry, threshold } => (
                rpc::REPLAY,
                json!({"kind":"archived_tune", "id":entry.id,
                    "revision":entry.revision, "threshold":threshold}),
            ),
            Request::Poll { token, .. } => (rpc::POLL, json!({"token":token})),
        }
    }

    fn receive_page(&mut self, meta: Meta, before: Option<rpc::Cursor>) -> Result<(), String> {
        let (Some(entries), Some(progress)) = (meta.entries, meta.progress) else {
            return Err("This IOC did not return an archived-fit catalog".into());
        };
        if entries.len() > PAGE_SIZE {
            return Err("Archived-fit catalog exceeded its requested size".into());
        }
        let mut previous = before.clone();
        for entry in &entries {
            let cursor = entry.cursor();
            if !entry.valid_for(self.mode)
                || !entry.matches(self.filter, self.minimum)
                || previous.as_ref().is_some_and(|p| cursor >= *p)
            {
                return Err(
                    "Archived-fit catalog returned an invalid or nonadvancing entry".into(),
                );
            }
            previous = Some(cursor);
        }
        if meta.next.as_ref().is_some_and(|next| {
            next.id.is_empty()
                || next.source_time_ms == 0
                || before.as_ref().is_some_and(|b| next >= b)
                || previous.as_ref().is_some_and(|p| next > p)
        }) {
            return Err("Archived-fit catalog cursor did not advance".into());
        }
        self.legacy_modes = meta.fit_mode.is_none();
        self.progress = Some(progress);
        self.cursor = meta.next.or(previous);
        self.rows = entries.into();
        if self.rows.is_empty() {
            let message = if self.cursor != before {
                "No matches on this page · g/v for older fits"
            } else if self.cursor.is_some() {
                "No older matches in the index"
            } else {
                "No matching archived fits in the index yet"
            };
            self.message = Some(message.into());
        } else {
            self.queue_next();
        }
        Ok(())
    }

    fn receive_get(
        &mut self,
        meta: Meta,
        anchor: &rpc::Cursor,
        exact: Option<&Entry>,
        raw: &str,
    ) -> Result<(), String> {
        let entry: Entry = serde_json::from_value(Value::Object(meta.entry_fields))
            .map_err(|e| format!("Invalid archived-fit metadata: {e}"))?;
        if entry.cursor() != *anchor
            || !entry.valid_for(self.mode)
            || exact.is_some_and(|requested| entry.revision != requested.revision)
        {
            return Err("Archived fits changed while loading the selection".into());
        }
        let shot = entry.decode_shot(raw, self.mode)?;
        let counts = [entry.h_accepted, entry.v_accepted];
        if [accepted_count(&shot.h), accepted_count(&shot.v)] != counts
            || exact.is_some_and(|requested| [requested.h_accepted, requested.v_accepted] != counts)
        {
            return Err("Archived fit counts did not match the index".into());
        }
        self.legacy_modes = meta.fit_mode.is_none();
        self.anchor = Some(anchor.clone());
        self.selection = Some(Selection {
            entry,
            indexed: shot,
            private: None,
            revision_validated: exact.is_some(),
        });
        if exact.is_some() {
            self.rows.pop_front();
        }
        self.beam_fallback = None;
        self.message = None;
        Ok(())
    }

    fn receive(&mut self, request: Request, value: &PvData, now: f64) -> Result<(), String> {
        let (meta, raw): (Meta, &str) = rpc::typed_reply(value)?;
        if meta.status == "busy" && !matches!(request, Request::Refit { .. }) {
            self.retry(request, &meta.message, now);
            return Ok(());
        }
        if request.is_archive_read() {
            match meta.fit_mode {
                Some(mode) if mode == self.mode => {}
                None if self.mode == FitMode::BeamVerified && request.is_paging() => {}
                None if self.mode == FitMode::PositionOnly => {
                    self.legacy_modes = true;
                    if let (Request::GetCurrent(anchor), Some(fallback)) =
                        (&request, self.beam_fallback.take())
                    {
                        if fallback.entry.cursor() == *anchor {
                            self.mode = FitMode::BeamVerified;
                            self.selection = Some(fallback);
                        }
                    }
                    self.message = Some(POSITION_UNSUPPORTED.into());
                    return Ok(());
                }
                _ => return Err("IOC did not confirm the requested fit mode".into()),
            }
        }
        match (request, meta.status.as_str()) {
            (Request::List(before), "ok") => self.receive_page(meta, before),
            (Request::Get(requested), "ok") => {
                self.receive_get(meta, &requested.cursor(), Some(&requested), raw)
            }
            (Request::GetCurrent(anchor), "ok") => self.receive_get(meta, &anchor, None, raw),
            (Request::GetCurrent(_), "unavailable" | "expired") => {
                self.beam_fallback = None;
                let reason = meta.unavailable_reason.map_or_else(
                    || "g/v for older fits".into(),
                    |reason| reason.replace('_', " "),
                );
                self.message = Some(format!(
                    "{} fits unavailable for this archive · {reason}",
                    self.mode.label()
                ));
                Ok(())
            }
            (Request::Get(_), "expired") => {
                self.rows.pop_front();
                Err("Indexed result expired · g/v for older fits".into())
            }
            (Request::Refit { threshold, .. }, "pending") => {
                let token = meta
                    .token
                    .filter(|token| !token.is_empty())
                    .ok_or_else(|| "Private refit did not return a token".to_owned())?;
                self.queue_poll(token, threshold, now + REFIT_SECONDS, now);
                Ok(())
            }
            (
                Request::Poll {
                    token,
                    threshold,
                    until,
                },
                "pending",
            ) if meta.token.as_deref() == Some(token.as_str()) => {
                self.queue_poll(token, threshold, until, now);
                Ok(())
            }
            (
                Request::Poll {
                    token, threshold, ..
                },
                "ok",
            ) if meta.token.as_deref() == Some(token.as_str()) => {
                let selected = self
                    .selection
                    .as_mut()
                    .ok_or_else(|| "No indexed selection to refit".to_owned())?;
                let shot = selected.entry.decode_shot(raw, FitMode::BeamVerified)?;
                selected.private = Some((threshold, shot));
                self.message = None;
                Ok(())
            }
            (Request::Poll { .. }, "ok" | "pending") => {
                Err("Private refit token did not match".into())
            }
            (_, _) if !meta.message.is_empty() => Err(meta.message),
            (_, status) => Err(format!("IOC returned {status}")),
        }
    }

    fn queue_poll(&mut self, token: String, threshold: f64, until: f64, now: f64) {
        self.queued = Some((
            now + 1.0,
            Request::Poll {
                token,
                threshold,
                until,
            },
        ));
        self.message = Some(format!("Fitting privately at {threshold} counts…"));
    }

    fn retry(&mut self, request: Request, reason: &str, now: f64) {
        self.message = Some(format!("Archived fits unavailable · retrying · {reason}"));
        self.queued = Some((now + RETRY_SECONDS, request));
    }

    fn fail(&mut self, request: &Request, reason: &str) {
        let service = if request.is_archive_read() {
            self.mode.label()
        } else {
            "Private refit"
        };
        self.message = Some(format!("{service} unavailable · {reason}"));
    }

    pub fn tick(&mut self, registry: &Handle, now: f64) -> bool {
        self.drive(now, |channel, args| {
            registry.try_rpc(channel.into(), rpc::args(args), RPC_TIMEOUT)
        })
    }

    fn drive(&mut self, now: f64, send: impl FnOnce(&'static str, Value) -> Option<Reply>) -> bool {
        let mut changed = false;
        if let Some(pending) = self.pending.take() {
            let result = match pending.reply.try_recv() {
                Ok(result) => result.map_err(|e| e.to_string()),
                Err(TryRecvError::Disconnected) => Err("connection closed".into()),
                Err(TryRecvError::Empty) if now >= pending.deadline => {
                    Err("request timed out".into())
                }
                Err(TryRecvError::Empty) => {
                    self.pending = Some(pending);
                    return false;
                }
            };
            let request = pending.request;
            if pending.epoch == self.epoch {
                changed = true;
                if request.expired(now) {
                    self.fail(&request, "request timed out");
                } else {
                    match result {
                        Ok(value) => {
                            if let Err(error) = self.receive(request.clone(), &value, now) {
                                self.fail(&request, &error);
                            }
                        }
                        Err(error) if matches!(request, Request::Refit { .. }) => {
                            self.fail(&request, &error)
                        }
                        Err(error) => self.retry(request, &error, now),
                    }
                }
            }
        }
        if self.queued.as_ref().is_some_and(|(at, _)| now >= *at) {
            let (_, request) = self.queued.take().unwrap();
            let (channel, args) = self.wire(&request);
            if request.expired(now) {
                self.fail(&request, "request timed out");
                changed = true;
            } else if let Some(reply) = send(channel, args) {
                self.pending = Some(Pending {
                    request,
                    epoch: self.epoch,
                    deadline: now + RPC_TIMEOUT.as_secs_f64() + 1.0,
                    reply,
                });
            } else {
                self.retry(request, "request queue busy", now);
                changed = true;
            }
        }
        changed
    }
}

#[cfg(test)]
mod tests;
