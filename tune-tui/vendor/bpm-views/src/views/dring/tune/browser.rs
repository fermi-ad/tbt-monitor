//! Capture selection is independent of the live service and its monitors.
use super::{
    captures::{Capture, Recent},
    editor::Editor,
    rpc::{Cursor, Entry},
};
use bpm_registry::dring::tune_result::TuneResult;
use crossbeam_channel::Receiver;
use epics_client::{data::PvData, pva::PvaError};
use serde_json::Value;
use std::sync::Arc;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum Pane {
    #[default]
    Recent,
    Saved,
    Archive,
    Private,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum Origin {
    #[default]
    Live,
    Saved,
    Replay,
}
#[derive(Clone, Debug)]
pub enum Request {
    List {
        kind: Pane,
        more: bool,
        bootstrap: bool,
    },
    Get {
        entry: Entry,
        epoch: u64,
        bootstrap: bool,
        replay: bool,
    },
    Replay {
        kind: String,
        entry: Entry,
        spec: Option<Value>,
        epoch: u64,
    },
    Poll {
        token: String,
        epoch: u64,
    },
}
pub struct Pending {
    pub request: Request,
    pub reply: Receiver<Result<PvData, PvaError>>,
    pub deadline: f64,
}
pub struct Browser {
    pub recent: Recent,
    pub selected: Option<Arc<Capture>>,
    pub original: Option<Arc<Capture>>,
    pub following: bool,
    pub origin: Origin,
    pub live_result: Option<Arc<TuneResult>>,
    pub live_error: Option<String>,
    pub last_raw: Option<Arc<str>>,
    pub open: bool,
    pub pane: Pane,
    pub cursor: usize,
    pub saved: Vec<Entry>,
    pub archives: Vec<Entry>,
    pub saved_next: Option<Cursor>,
    pub archive_next: Option<Cursor>,
    pub saved_loaded: bool,
    pub before_ms: Option<u64>,
    pub before_edit: Option<super::editor::TextEdit>,
    pub nav_after_page: Option<(isize, u64)>,
    pub draft_base_waiting: bool,
    pub message: Option<String>,
    pub archive_id: Option<String>,
    pub replay_context: Option<Value>,
    pub draft: Editor,
    pub replay_entry: Option<(String, Entry)>,
    pub queued: Option<Request>,
    pub pending: Option<Pending>,
    pub retry: Option<(f64, Request)>,
    pub initialized: bool,
    pub epoch: u64,
    pub new_ids: u64,
    pub newest_seen: Option<(u64, String)>,
    pub export_pin: Option<Arc<Capture>>,
}
impl Default for Browser {
    fn default() -> Self {
        Self {
            recent: Recent::default(),
            selected: None,
            original: None,
            following: true,
            origin: Origin::Live,
            live_result: None,
            live_error: None,
            last_raw: None,
            open: false,
            pane: Pane::Recent,
            cursor: 0,
            saved: Vec::new(),
            archives: Vec::new(),
            saved_next: None,
            archive_next: None,
            saved_loaded: false,
            before_ms: None,
            before_edit: None,
            nav_after_page: None,
            draft_base_waiting: false,
            message: None,
            archive_id: None,
            replay_context: None,
            draft: Editor::default(),
            replay_entry: None,
            queued: None,
            pending: None,
            retry: None,
            initialized: false,
            epoch: 0,
            new_ids: 0,
            newest_seen: None,
            export_pin: None,
        }
    }
}
impl Browser {
    /// Metadata is merged by acquisition ID; raw captures retain their own bounds.
    pub fn ordered_captures(&self) -> Vec<Entry> {
        let mut entries: std::collections::BTreeMap<String, Entry> = self
            .saved
            .iter()
            .map(|e| (e.id.clone(), e.clone()))
            .collect();
        let latest = self.recent.latest();
        for c in self.recent.entries().iter().chain(latest.iter()) {
            let e = Entry {
                id: c.result.acquisition_id.clone(),
                source_time_ms: c.result.source_time_ms,
                generation: Some(c.result.generation),
                configuration_revision: Some(c.result.configuration_revision),
                accepted_h: Some(accepted_plane(&c.result, "H")),
                accepted_v: Some(accepted_plane(&c.result, "V")),
                capture_status: Some("recent".into()),
            };
            if entries
                .get(&e.id)
                .map_or(true, |old| e.generation >= old.generation)
            {
                entries.insert(e.id.clone(), e);
            }
        }
        let mut entries: Vec<_> = entries.into_values().collect();
        entries.sort_by(|a, b| (a.source_time_ms, &a.id).cmp(&(b.source_time_ms, &b.id)));
        entries
    }
    pub fn rows(&self) -> Vec<Entry> {
        match self.pane {
            Pane::Recent => self.ordered_captures().into_iter().rev().collect(),
            Pane::Saved => self.saved.clone(),
            Pane::Archive => self.archives.clone(),
            Pane::Private => Vec::new(),
        }
    }
    pub fn open(&mut self, pane: Pane) {
        self.open = true;
        self.pane = pane;
        self.cursor = 0;
        self.message = None;
        self.before_edit = None;
        if pane != Pane::Recent {
            self.queued = Some(Request::List {
                kind: pane,
                more: false,
                bootstrap: false,
            });
        }
    }
    pub fn edit_before(&mut self) {
        self.before_edit = Some(super::editor::TextEdit {
            path: String::new(),
            text: String::new(),
            cursor: 0,
        });
    }
    pub fn queue_more(&mut self) {
        if matches!(self.pane, Pane::Saved | Pane::Archive) {
            self.queued = Some(Request::List {
                kind: self.pane,
                more: true,
                bootstrap: false,
            });
        }
    }
}

fn accepted_plane(result: &TuneResult, plane: &str) -> bool {
    result
        .effective_spec
        .pointer(&format!("/planes/{plane}/enabled"))
        .and_then(Value::as_bool)
        != Some(false)
        && result.planes.get(plane).is_some_and(|p| {
            matches!(p.state.as_str(), "valid" | "ok") && p.q.is_some_and(f64::is_finite)
        })
}
