//! Standalone Recent injections screen backed by a local processor state directory.
use super::{Control, Recent, TurnRange, View};
use crate::views::dring::{
    state::now_secs,
    tune::{render::render_recent, TuneAction, TuneState},
    Ui,
};
use crossbeam_channel::{bounded, Receiver, TryRecvError};
use crossterm::event::{Event, KeyEventKind};
use pv_registry::Handle;
use ratatui::{layout::Rect, Frame};
use serde::Deserialize;
use std::{path::PathBuf, process::Command, thread};
use tui_core::ScreenLike;

#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Eq)]
pub(super) struct ReplayQuery {
    limit: usize,
    start_turn: u16,
    end_turn: u16,
}

impl ReplayQuery {
    pub(super) fn from_recent(recent: &Recent) -> Self {
        Self {
            limit: recent.query_limit(),
            start_turn: recent.range.start,
            end_turn: recent.range.end,
        }
    }
}

#[derive(Clone)]
struct Source {
    state_dir: PathBuf,
    processor: PathBuf,
}

impl Source {
    fn read(&self, query: ReplayQuery) -> Result<String, String> {
        let output = Command::new(&self.processor)
            .arg("recent-query")
            .arg("--state-dir")
            .arg(&self.state_dir)
            .arg("--limit")
            .arg(query.limit.to_string())
            .arg("--start-turn")
            .arg(query.start_turn.to_string())
            .arg("--end-turn")
            .arg(query.end_turn.to_string())
            .output()
            .map_err(|e| format!("Could not start {}: {e}", self.processor.display()))?;
        if !output.status.success() {
            return Err(format!(
                "recent-query {}: {}",
                output.status,
                String::from_utf8_lossy(&output.stderr).trim()
            ));
        }
        String::from_utf8(output.stdout).map_err(|e| format!("Invalid local history output: {e}"))
    }
}

pub struct RecentReplay {
    source: Source,
    tune: TuneState,
    ui: Ui,
    requested_epoch: u64,
    pending: Option<Receiver<Result<String, String>>>,
}

fn initial_tune(
    tune_1000: bool,
    read: impl FnOnce(ReplayQuery) -> Result<String, String>,
) -> Result<TuneState, String> {
    let mut tune = TuneState::default();
    tune.recent.local_replay = true;
    tune.recent.enter();
    if tune_1000 {
        tune.recent.control(Control::View(View::Trajectory));
        tune.recent.control(Control::Range(TurnRange::FIRST_1000));
    }
    let page = read(ReplayQuery::from_recent(&tune.recent))?;
    tune.recent.receive_page(&page)?;
    Ok(tune)
}

impl RecentReplay {
    /// Validate the path, processor and initial page before taking over the terminal.
    pub fn open(state_dir: PathBuf, processor: PathBuf, tune_1000: bool) -> Result<Self, String> {
        let source = Source {
            state_dir,
            processor,
        };
        let tune = initial_tune(tune_1000, |query| source.read(query))?;
        Ok(Self {
            requested_epoch: tune.recent.settings_epoch,
            source,
            tune,
            ui: Ui::default(),
            pending: None,
        })
    }

    pub fn with_vertical_minimum(mut self, minimum: usize) -> Self {
        self.tune.recent.set_vertical_minimum(minimum);
        self
    }
}

impl ScreenLike for RecentReplay {
    fn handle_event(&mut self, event: Event, _registry: &Handle) {
        let editing = self.tune.recent.edit.is_some();
        match event {
            Event::Key(key) if key.kind == KeyEventKind::Press => self.tune.recent_key(&key),
            Event::Mouse(mouse) => match self.tune.recent_mouse_action(&mouse, &self.ui) {
                Some(TuneAction::RecentControl(control)) => self.tune.recent.control(control),
                Some(TuneAction::Plane(plane)) => self.tune.set_planes(plane),
                _ => {}
            },
            Event::Paste(text) => {
                if let Some(edit) = &mut self.tune.recent.edit {
                    edit.insert(text.trim());
                }
            }
            _ => {}
        }
        if editing != self.tune.recent.edit.is_some() {
            self.ui.hits.clear();
        }
    }

    fn tick(&mut self, _registry: &Handle) -> bool {
        let recent = &mut self.tune.recent;
        if !recent.open {
            return false;
        }
        // At most one child. A later edit supersedes its answer and starts one
        // fresh query for the final selection as soon as the child finishes.
        let mut changed = false;
        if let Some(reply) = &self.pending {
            let result = match reply.try_recv() {
                Ok(result) => result,
                Err(TryRecvError::Empty) => return false,
                Err(TryRecvError::Disconnected) => Err("Local query worker stopped".into()),
            };
            self.pending = None;
            if self.requested_epoch == recent.settings_epoch {
                if let Err(error) = result.and_then(|raw| recent.receive_page(&raw)) {
                    recent.message = Some(error);
                }
                changed = true;
            }
        }
        if self.requested_epoch != recent.settings_epoch {
            self.requested_epoch = recent.settings_epoch;
            let query = ReplayQuery::from_recent(recent);
            let source = self.source.clone();
            let (tx, rx) = bounded(1);
            thread::spawn(move || {
                let _ = tx.send(source.read(query));
            });
            self.pending = Some(rx);
            recent.message = Some("Reading local injection history…".into());
            changed = true;
        }
        changed
    }

    fn render(&mut self, frame: &mut Frame, area: Rect) {
        self.ui.hits.clear();
        render_recent(&mut self.tune, &mut self.ui, frame, area, now_secs());
    }

    fn wants_quit(&self) -> bool {
        !self.tune.recent.open
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn replay_starts_with_the_requested_view_and_queries_its_range_once() {
        for (tune_1000, view, range) in [
            (false, View::ByShot, TurnRange::STANDARD),
            (true, View::Trajectory, TurnRange::FIRST_1000),
        ] {
            let tune = initial_tune(tune_1000, |query| {
                assert_eq!(
                    (query.limit, query.start_turn, query.end_turn),
                    (20, range.start, range.end)
                );
                Ok(json!({
                    "query": {"limit":20,"start_turn":range.start,"end_turn":range.end},
                    "revision":"saved","bpms":{"H":[],"V":[]},"shots":[]
                })
                .to_string())
            })
            .unwrap();
            assert_eq!(tune.recent.view, view);
            assert_eq!(tune.recent.range, range);
            assert!(!tune.recent.full_spill);
            assert_eq!(tune.recent.visible().unwrap().revision, "saved");
        }
    }
}
